//! `kermanich check`: files alone, without an installation. The rules are in `kermanich_control::check`.
use crate::{Out, files, show::clean, usage};
use clap::{Args, ValueEnum};
use kermanich_control::check::{self, Checked, Problem, RULES};
use kermanich_proto::Fault;
use serde_json::{Value as Json, json};
use std::{collections::BTreeMap, fs, path::PathBuf};

/// GitHub shows only so many, and a page of them helps nobody.
const ANNOTATIONS: usize = 50;

#[derive(Args)]
pub struct Check {
    /// A target, a package, one file, or a whole repository.
    #[arg(default_value = ".")]
    folders: Vec<PathBuf>,
    /// Warnings count as mistakes.
    #[arg(long)]
    strict: bool,
    /// Without it: `github` inside of GitHub Actions, otherwise `text`.
    #[arg(long, value_enum)]
    format: Option<Format>,
    /// Write the report there, and the text for people to standard output.
    #[arg(long, value_name = "FILE")]
    output: Option<PathBuf>,
}
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    /// For people.
    Text,
    /// For programs. New fields may come, and those that are there stay.
    Json,
    /// For code scanning, as GitHub and GitLab read it.
    Sarif,
    /// Annotations of GitHub Actions.
    Github,
    /// For CI systems that show results of tests.
    Junit,
}

/// One target or package.
struct Place {
    root: PathBuf,
    /// As Git calls it. Reports for a forge need it like that, and people see it from where they stand.
    folder: String,
    is: Checked,
}
struct Report {
    places: Vec<Place>,
    strict: bool,
}
impl Report {
    fn problems(&self) -> impl Iterator<Item = &Problem> {
        self.placed().map(|p| p.1)
    }
    fn placed(&self) -> impl Iterator<Item = (&Place, &Problem)> {
        // Two targets with the same package say the same about it.
        let mut seen = std::collections::BTreeSet::new();
        let all = self.places.iter().flat_map(|p| p.is.problems.iter().map(move |x| (p, x)));
        all.filter(move |(p, x)| seen.insert((&p.root, *x)))
    }
    fn counts(&self) -> (usize, usize) {
        let errors = self.problems().filter(|p| p.error).count();
        (errors, self.problems().count() - errors)
    }
    fn result(&self) -> &'static str {
        let (errors, warnings) = self.counts();
        if self.problems().any(|p| p.rule == "unreadable") {
            "unreadable"
        } else if errors > 0 || self.strict && warnings > 0 {
            "mistakes"
        } else {
            "good"
        }
    }
}

pub fn run(c: Check, json: bool) -> Out {
    let actions = std::env::var("GITHUB_ACTIONS").is_ok_and(|v| v == "true");
    let format = match c.format {
        Some(f) if json && f != Format::Json => {
            return Err(usage("`--json` is `--format json`. Use one of them"));
        }
        Some(f) => f,
        None if json => Format::Json,
        None if actions => Format::Github,
        None => Format::Text,
    };
    let mut r = Report { places: vec![], strict: c.strict };
    for f in &c.folders {
        look(&files::meant(f)?, &mut r.places);
    }
    same_ids(&mut r.places);
    let text = match format {
        Format::Text => text(&r),
        Format::Json => format!("{:#}\n", as_json(&r)),
        Format::Sarif => format!("{:#}\n", sarif(&r)),
        Format::Github => github(&r),
        Format::Junit => junit(&r),
    };
    let code = u8::from(r.result() != "good");
    match &c.output {
        None => Ok((text, code)),
        Some(p) => {
            fs::write(p, text).map_err(files::at(p))?;
            Ok((self::text(&r), code))
        }
    }
}
fn look(m: &files::Meant, out: &mut Vec<Place>) {
    let mut add = |folder: &str, mut is: Checked| {
        if let Some(f) = &m.only {
            is.problems.retain(|p| p.file == *f);
        }
        if !out.iter().any(|p| p.folder == folder && p.root == m.root) {
            out.push(Place { root: m.root.clone(), folder: folder.into(), is });
        }
    };
    for t in &m.targets {
        add(t, check::target(t, &mut |c| m.files(t, c)));
    }
    for p in &m.packages {
        let mut all = kermanich_file::Files::new();
        let is = match files::add(&m.root, &m.root.join(p), &mut all) {
            Ok(()) => check::package(p, &all),
            Err(f) => failed(f),
        };
        add(p, is);
    }
}
fn failed(f: Fault) -> Checked {
    let p = Problem {
        file: String::new(),
        line: 0,
        error: true,
        rule: "unreadable",
        object: String::new(),
        path: String::new(),
        text: f.text,
        meant: None,
    };
    Checked { problems: vec![p], ..Checked::default() }
}
/// Whoever copies a folder forgets the ID. Then two folders fight for the same objects.
fn same_ids(places: &mut [Place]) {
    let mut first: BTreeMap<String, String> = BTreeMap::new();
    for p in places.iter_mut().filter(|p| !p.is.target.is_empty()) {
        let Some(other) = first.insert(p.is.target.clone(), p.folder.clone()) else { continue };
        p.is.problems.push(Problem {
            file: format!("{}/target.yaml", p.folder),
            line: 1,
            error: true,
            rule: "folder",
            object: String::new(),
            path: "target".into(),
            text: format!("`target` is the ID of {other} already. A copy needs its own: `kermanich id`"),
            meant: None,
        });
    }
}

fn many(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}
fn sum(r: &Report) -> String {
    let (errors, warnings) = r.counts();
    let objects = r.places.iter().map(|p| p.is.objects).sum();
    let found = match (errors, warnings) {
        (0, 0) => "No mistakes".to_owned(),
        (0, w) => format!("No mistakes, {}", many(w, "warning")),
        (e, 0) => many(e, "mistake"),
        (e, w) => format!("{}, {}", many(e, "mistake"), many(w, "warning")),
    };
    format!("{found} in {} of {}.", many(objects, "object"), many(r.places.len(), "folder"))
}
fn place(p: &Problem) -> String {
    match (p.file.as_str(), p.line) {
        ("", _) => String::new(),
        (f, 0) => format!("{f}: "),
        (f, l) => format!("{f}:{l}: "),
    }
}
fn text(r: &Report) -> String {
    let mut out = String::new();
    for (at, p) in r.placed() {
        let grade = if p.error { "error" } else { "warning" };
        let file = if p.file.is_empty() { String::new() } else { files::seen(&at.root, &p.file) };
        let here = place(&Problem { file, ..p.clone() });
        out += &format!("{}{grade}: {}\n", clean(&here), clean(&files::seen_in(&at.root, &p.text)));
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out += &format!("{}\n", sum(r));
    // First the mistakes. What is open matters once there are none.
    if r.result() != "good" {
        return out;
    }
    for p in r.places.iter().filter(|p| !p.is.only_server.is_empty()) {
        out += &format!(
            "\nOnly an installation can say, with `kermanich plan {}`:\n",
            clean(&files::seen(&p.root, &p.folder))
        );
        for (object, what) in &p.is.only_server {
            let who = if object.is_empty() { String::new() } else { format!("{object}: ") };
            out += &format!("  - {}\n", clean(&format!("{who}{what}")));
        }
    }
    out
}
fn as_json(r: &Report) -> Json {
    let problem = |p: &Problem| {
        json!({
            "severity": if p.error { "error" } else { "warning" }, "rule": p.rule, "file": p.file,
            "line": p.line, "object": p.object, "path": p.path, "text": p.text, "meant": p.meant,
        })
    };
    let target =
        |p: &Place| json!({"folder": p.folder, "installation": p.is.installation, "objects": p.is.objects});
    let open: Vec<Json> = r
        .places
        .iter()
        .flat_map(|p| {
            p.is.only_server.iter().map(|(o, t)| json!({"folder": p.folder, "object": o, "text": t}))
        })
        .collect();
    json!({
        "format": 1,
        "version": crate::version(),
        "result": r.result(),
        "targets": r.places.iter().map(target).collect::<Vec<_>>(),
        "problems": r.problems().map(problem).collect::<Vec<_>>(),
        "onlyServer": open,
    })
}
/// SARIF 2.1.0.
fn sarif(r: &Report) -> Json {
    let rules: Vec<Json> =
        RULES.iter().map(|(id, about)| json!({"id": id, "shortDescription": {"text": about}})).collect();
    let result = |p: &Problem| {
        let mut j = json!({
            "ruleId": p.rule,
            "level": if p.error || r.strict { "error" } else { "warning" },
            "message": {"text": p.text},
        });
        if !p.file.is_empty() {
            let mut at = json!({"artifactLocation": {"uri": uri(&p.file), "uriBaseId": "%SRCROOT%"}});
            if p.line > 0 {
                at["region"] = json!({"startLine": p.line});
            }
            j["locations"] = json!([{"physicalLocation": at}]);
        }
        j
    };
    json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": {"driver": {
                "name": "kermanich", "version": crate::version(),
                "informationUri": "https://github.com/kermanich", "rules": rules,
            }},
            "results": r.problems().map(result).collect::<Vec<_>>(),
        }],
    })
}
fn uri(path: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"/._-~".contains(&b);
    path.bytes().map(|b| if plain(b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}
/// Commands of GitHub Actions. Whatever stands in a file must not become a command of its own.
fn github(r: &Report) -> String {
    let data = |s: &str| s.replace('%', "%25").replace('\r', "%0D").replace('\n', "%0A");
    let value = |s: &str| data(s).replace(':', "%3A").replace(',', "%2C");
    let mut out = String::new();
    for p in r.problems().take(ANNOTATIONS) {
        let grade = if p.error || r.strict { "error" } else { "warning" };
        let mut at = vec![];
        if !p.file.is_empty() {
            at.push(format!("file={}", value(&p.file)));
        }
        if p.line > 0 {
            at.push(format!("line={}", p.line));
        }
        at.push(format!("title={}", value(&format!("kermanich: {}", p.rule))));
        out += &format!("::{grade} {}::{}\n", at.join(","), data(&p.text));
    }
    let more = r.problems().count().saturating_sub(ANNOTATIONS);
    if more > 0 {
        out += &format!(
            "::notice title=kermanich::{more} more are not shown here. `kermanich check` lists all\n"
        );
    }
    out + &sum(r) + "\n"
}
fn junit(r: &Report) -> String {
    let x = |s: &str| {
        // XML has no way to write other control characters.
        let s: String = s.chars().filter(|c| !c.is_control() || "\n\t".contains(*c)).collect();
        s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
    };
    let bad = |p: &Problem| p.error || r.strict;
    let (mut suites, mut tests, mut failures) = (String::new(), 0, 0);
    for p in &r.places {
        let mut files: BTreeMap<&str, Vec<&Problem>> = BTreeMap::new();
        for x in &p.is.problems {
            files.entry(&x.file).or_default().push(x);
        }
        // Something that passed, so that nobody takes no result for a good one.
        if files.is_empty() {
            files.insert(&p.folder, vec![]);
        }
        let (mut cases, mut wrong) = (String::new(), 0);
        for (file, all) in &files {
            cases += &format!("    <testcase classname=\"{}\" name=\"{}\">\n", x(&p.folder), x(file));
            let list = |l: &[&Problem]| {
                l.iter().map(|p| format!("{}{}", place(p), p.text)).collect::<Vec<_>>().join("\n")
            };
            let (e, w): (Vec<&Problem>, Vec<&Problem>) = all.iter().copied().partition(|p| bad(p));
            if let Some(first) = e.first() {
                wrong += 1;
                let (first, all) = (x(&first.text), x(&list(&e)));
                cases += &format!("      <failure message=\"{first}\">{all}</failure>\n");
            }
            if !w.is_empty() {
                cases += &format!("      <system-out>{}</system-out>\n", x(&list(&w)));
            }
            cases += "    </testcase>\n";
        }
        suites += &format!(
            "  <testsuite name=\"{}\" tests=\"{}\" failures=\"{wrong}\">\n{cases}  </testsuite>\n",
            x(&p.folder),
            files.len()
        );
        (tests, failures) = (tests + files.len(), failures + wrong);
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites name=\"kermanich check\" tests=\"{tests}\" failures=\"{failures}\">\n{suites}</testsuites>\n"
    )
}
