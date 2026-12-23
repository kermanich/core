//! `kermanich plan`, also for CI: several folders at once, and in the forms that a forge can show.
use crate::{
    Out, ask, local, remote,
    show::{Paint, clean, json_plan, plan as text, plan_code},
    unexpected, usage,
};
use clap::{Args, ValueEnum};
use kermanich_control::pulls;
use kermanich_github::render::{Show, View, comment};
use kermanich_proto::{
    Fault, client,
    client::{Reply, Request},
    exchange::{PlanFile, PlannedTarget},
};
use std::path::{Path, PathBuf};

#[derive(Args)]
pub struct Plan {
    /// Folders of targets, such as targets/dev.
    #[arg(required = true)]
    folder: Vec<PathBuf>,
    #[arg(long, value_enum, default_value = "text")]
    format: Format,
    /// Write it into this file instead.
    #[arg(long)]
    output: Option<PathBuf>,
    /// With `markdown` and `junit`: only kinds and numbers, no names. For repositories that everybody can read.
    #[arg(long)]
    counts: bool,
    /// With `markdown`: the commit that the files are from.
    #[arg(long, default_value = "")]
    commit: String,
}
#[derive(Clone, Copy, PartialEq, ValueEnum)]
enum Format {
    Text,
    Json,
    /// For a comment on a pull request.
    Markdown,
    /// For reports of tests: one case for each target, which fails if there is no plan.
    Junit,
}
/// A folder, and its plan or the reason why there is none.
type One = (String, Result<client::Plan, Fault>);

pub async fn run(c: Plan, json: bool, p: &Paint) -> Out {
    let format = if json { Format::Json } else { c.format };
    let forge = matches!(format, Format::Markdown | Format::Junit);
    if c.counts && !forge {
        return Err(usage("--counts needs --format markdown or junit"));
    }
    let mut all: Vec<One> = vec![];
    for f in &c.folder {
        let made = async {
            let (target, files) = local::target(f)?;
            match ask(Request::Plan { files, target }, 120.0).await? {
                Reply::Plan(x) => Ok(x),
                _ => Err(unexpected()),
            }
        };
        match made.await {
            // One target alone says it as every other command does.
            Err(e) if c.folder.len() == 1 && !forge => {
                return Err(Fault { text: local::seen(f, &e.text), ..e });
            }
            r => all.push((f.display().to_string(), r)),
        }
    }
    let code = code(&all);
    let out = match format {
        Format::Text => {
            let one = |(f, r): &One| local::seen(Path::new(f), &in_words(f, r, all.len() > 1, p));
            all.iter().map(one).collect()
        }
        Format::Json if all.len() == 1 => {
            all[0].1.as_ref().map(|x| format!("{:#}\n", json_plan(x))).unwrap_or_default()
        }
        Format::Json => {
            let one = |(f, r): &One| match r {
                Ok(x) => serde_json::json!({"folder": f, "plan": json_plan(x)}),
                Err(e) => {
                    serde_json::json!({"folder": f, "error": {"code": e.code, "text": e.text, "fix": e.fix}})
                }
            };
            format!("{:#}\n", serde_json::json!({"plans": all.iter().map(one).collect::<Vec<_>>()}))
        }
        Format::Markdown => markdown(&all, &c.commit, c.counts),
        Format::Junit => junit(&all, c.counts),
    };
    match c.output {
        None => Ok((out, code)),
        Some(f) => {
            std::fs::write(&f, out).map_err(|e| Fault::new("File", format!("{}: {e}", f.display())))?;
            Ok((String::new(), code))
        }
    }
}
/// The worst of all: 1 no plan, 3 a person is needed, 2 changes, 0 nothing.
fn code(all: &[One]) -> u8 {
    let one = |(_, r): &One| r.as_ref().map_or(1, plan_code);
    [1, 3, 2].into_iter().find(|c| all.iter().any(|x| one(x) == *c)).unwrap_or(0)
}
fn in_words(folder: &str, r: &Result<client::Plan, Fault>, head: bool, p: &Paint) -> String {
    let body = match r {
        Ok(x) => text(x, false, p),
        Err(e) if e.fix.is_empty() => format!("error: {}\n", clean(&e.text)),
        Err(e) => format!("error: {}\n  next: {}\n", clean(&e.text), clean(&e.fix)),
    };
    if head { format!("== {} ==\n{body}\n", clean(folder)) } else { body }
}
fn planned((folder, r): &One) -> PlannedTarget {
    match r {
        Ok(x) => pulls::planned(folder, &x.hash, &x.lines),
        Err(e) => pulls::broken(folder, vec![e.text.clone()]),
    }
}
/// The same words as in the comment that the App of an installation writes.
fn markdown(all: &[One], commit: &str, counts: bool) -> String {
    let installation = remote::installation().unwrap_or_else(|| "this installation".into());
    let plans = [PlanFile {
        installation: installation.clone(),
        commit: commit.into(),
        targets: all.iter().map(planned).collect(),
    }];
    let show = if counts { Show::Counts } else { Show::Names };
    comment(&View { commit, expected: &[installation], plans: &plans, show })
}
fn junit(all: &[One], counts: bool) -> String {
    let broken = all.iter().filter(|x| x.1.is_err()).count();
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites>\n  <testsuite name=\"kermanich plan\" tests=\"{}\" failures=\"{broken}\">\n",
        all.len()
    );
    for (n, x) in all.iter().enumerate() {
        let t = planned(x);
        let name = if counts { format!("target {}", n + 1) } else { t.folder.clone() };
        out += &format!("    <testcase classname=\"plan\" name=\"{}\">\n", xml(&name));
        if !t.broken.is_empty() {
            let why = if counts { "there is no plan".into() } else { t.broken.join("\n") };
            out += &format!("      <failure message=\"there is no plan\">{}</failure>\n", xml(&why));
        } else {
            let lines = match counts {
                true => t.counts.iter().map(|(k, n)| format!("{k}: {n}")).collect(),
                false => t.lines,
            };
            let lines = if lines.is_empty() { "nothing changes".into() } else { lines.join("\n") };
            out += &format!("      <system-out>{}</system-out>\n", xml(&lines));
        }
        out += "    </testcase>\n";
    }
    out + "  </testsuite>\n</testsuites>\n"
}
/// XML has no way at all to write most control characters.
pub fn xml(t: &str) -> String {
    let mut out = String::new();
    for c in t.chars() {
        match c {
            '&' => out += "&amp;",
            '<' => out += "&lt;",
            '>' => out += "&gt;",
            '"' => out += "&quot;",
            '\n' | '\t' => out.push(c),
            c if c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}') => out.push('?'),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use kermanich_model::{Action, Certainty, Loss, PlanLine, Value};

    fn line(object: &str, action: Action, loss: Loss) -> PlanLine {
        PlanLine {
            object: object.into(),
            action,
            path: String::new(),
            before: Value::Null,
            after: Value::Null,
            certainty: Certainty::Exact,
            why: String::new(),
            downtime_seconds: 0,
            loss,
        }
    }
    fn plan(lines: Vec<PlanLine>) -> client::Plan {
        client::Plan { hash: "h".into(), target: "t".into(), lines, waits_for: vec![], notes: vec![] }
    }
    fn all() -> Vec<One> {
        let evil = "Secret/<b>@everyone</b>\"]]>\u{7}";
        vec![
            ("targets/a".into(), Ok(plan(vec![line("Service/shop", Action::Create, Loss::Nothing)]))),
            ("targets/b".into(), Ok(plan(vec![line(evil, Action::Delete, Loss::Data)]))),
            ("targets/c".into(), Err(Fault::new("Files", "line 3: `replicass` <script> is unknown"))),
        ]
    }

    #[test]
    fn the_worst_counts() {
        let none = || ("n".to_owned(), Ok(plan(vec![])));
        assert_eq!(code(&[none()]), 0);
        let [a, _, c] = <[One; 3]>::try_from(all()).unwrap();
        assert_eq!(code(&[none(), a]), 2);
        assert_eq!(code(&[none(), c]), 1);
        assert_eq!(code(&all()), 1);
    }
    #[test]
    fn junit_is_xml_whatever_the_files_say() {
        let x = junit(&all(), false);
        assert!(x.contains("tests=\"3\" failures=\"1\""), "{x}");
        assert!(x.contains("create Service/shop"), "{x}");
        assert!(x.contains("&lt;b&gt;@everyone&lt;/b&gt;&quot;]]&gt;?"), "{x}");
        assert!(!x.contains("<script>") && !x.contains("<b>") && !x.contains('\u{7}'), "{x}");
        // Every element that begins also ends.
        for t in ["testsuites", "testsuite", "testcase", "failure", "system-out"] {
            let begins = x.matches(&format!("<{t}>")).count() + x.matches(&format!("<{t} ")).count();
            assert_eq!(begins, x.matches(&format!("</{t}>")).count(), "{t}");
        }
    }
    #[test]
    fn no_names_where_everybody_reads() {
        for t in [junit(&all(), true), markdown(&all(), "abc", true)] {
            for word in ["shop", "everyone", "replicass", "targets/"] {
                assert!(!t.contains(word), "{word}: {t}");
            }
            assert!(t.contains("create Service"), "{t}");
        }
        let t = markdown(&all(), "abc", false);
        assert!(t.contains("`create Service/shop`") && t.contains("Data would be lost"), "{t}");
        assert!(t.contains("1 target cannot be planned"), "{t}");
    }
}
