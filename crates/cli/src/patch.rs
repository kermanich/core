//! `kermanich patch`: other values than Git says, for a while. Only in installations for tests.
use crate::{
    Named, Out, SHORT, ask, local,
    show::{Paint, clean, json_of, json_plan, plan as in_lines, plan_code, short, time},
    unexpected, usage,
};
use kermanich_model::{Action, Value, units};
use kermanich_proto::{
    Fault,
    client::{Plan, Reply, Request},
    env::{ChangeView, EnvReply, EnvRequest, PATCH_MAX_MS, PatchOf, Patched, What},
};
use serde_json::json;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(clap::Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct Patch {
    #[command(subcommand)]
    what: Option<PatchCommand>,
    /// Such as Service/shop.
    #[arg(required_unless_present = "from", conflicts_with = "from")]
    object: Option<String>,
    /// Fields as `kermanich get -o yaml` shows them, such as copies=3. `image`, `command`, `args` and `env` are
    /// those of the main container. Nothing after the `=` takes the field away.
    #[arg(value_name = "PATH=VALUE")]
    set: Vec<String>,
    /// Instead: everything in which the files of this target differ from what runs.
    #[arg(long, value_name = "FOLDER")]
    from: Option<PathBuf>,
    /// Namespace, such as /shop. Not needed when the name is unique. With --from: the environment that gets the
    /// change, and not the target itself.
    #[arg(short, long, env = "KERMANICH_NAMESPACE")]
    namespace: Option<String>,
    /// How long it stays, such as 30m. Default: 2h, at most 7d.
    #[arg(long = "for", value_name = "TIME")]
    time: Option<String>,
    /// How long to wait until the changed programs serve and the old ones are gone. 0: not at all.
    #[arg(long, value_name = "TIME", default_value = "10m")]
    wait: String,
    /// Only show what it would change.
    #[arg(long)]
    plan: bool,
}
#[derive(clap::Subcommand)]
pub enum PatchCommand {
    /// What lies over which target, by whom and until when.
    List {
        #[arg(short, long, env = "KERMANICH_NAMESPACE")]
        namespace: Option<String>,
    },
    /// Take a patch away, or all of a target. What Git says runs again.
    Drop {
        /// From `kermanich patch list`. Without it: all.
        number: Option<u32>,
        /// Not needed as long as only one target has patches.
        #[arg(short, long, env = "KERMANICH_NAMESPACE")]
        namespace: Option<String>,
        /// How long to wait until what the files say serves again. 0: not at all.
        #[arg(long, value_name = "TIME", default_value = "10m")]
        wait: String,
        /// Only show what it would change.
        #[arg(long)]
        plan: bool,
    },
}
impl Patch {
    pub fn changes(&self) -> bool {
        match &self.what {
            None => !self.plan,
            Some(PatchCommand::List { .. }) => false,
            Some(PatchCommand::Drop { plan, .. }) => !plan,
        }
    }
}

pub type Set = Vec<(Vec<String>, Value)>;

/// `env.LOG\.LEVEL`: a dot that belongs to a name has a `\` before it.
pub fn path_of(path: &str) -> Option<Vec<String>> {
    let mut parts = vec![String::new()];
    let mut letters = path.chars();
    while let Some(c) = letters.next() {
        match c {
            '\\' => parts.last_mut().expect("never empty").extend(letters.next()),
            '.' => parts.push(String::new()),
            c => parts.last_mut().expect("never empty").push(c),
        }
    }
    (!parts.iter().any(String::is_empty)).then_some(parts)
}
pub fn field(text: &str) -> Result<(Vec<String>, Value), Fault> {
    let bad = || usage(format!("`{text}`: write a path and a value, such as copies=3"));
    let (path, value) = text.split_once('=').ok_or_else(bad)?;
    let parts = path_of(path).ok_or_else(bad)?;
    let docs = kermanich_file::parse("value", format!("value: {value}\n").as_bytes())
        .map_err(|e| usage(format!("`{text}`: {}", e.what)))?;
    // A line break in the value could bring a second key.
    let v = match &docs[..] {
        [d] => d.value.as_map().filter(|m| m.len() == 1).and_then(|m| m.get("value")).cloned(),
        _ => None,
    };
    let v = v.ok_or_else(bad)?;
    Ok((parts, v))
}

pub async fn run(c: Patch, json: bool, p: &Paint) -> Out {
    match c.what {
        Some(PatchCommand::List { namespace }) => {
            let all = patches(namespace).await?;
            let text = if json { format!("{:#}\n", as_json(&all)) } else { list(&all, p) };
            Ok((text, 0))
        }
        Some(PatchCommand::Drop { number, namespace, wait, plan }) => {
            let wait = waiting(&wait, plan)?;
            let namespace = match namespace {
                Some(n) => n,
                None => match &patches(None).await?[..] {
                    [] => return Err(Fault::new("NotFound", "no patch lies anywhere")),
                    [one] => one.namespace.clone(),
                    _ => {
                        return Err(usage("several targets have patches: say which with --namespace")
                            .fix("kermanich patch list"));
                    }
                },
            };
            send(EnvRequest::DropPatch { namespace, number, plan }, plan, wait, json, p).await
        }
        None => {
            let wait = waiting(&c.wait, c.plan)?;
            let for_ms = match &c.time {
                None => 0,
                Some(t) => units::duration(t)
                    .filter(|t| *t > 0)
                    .ok_or_else(|| usage(format!("--for {t}: write a time such as 2h")))?,
            };
            let what = match (c.from, c.object) {
                (Some(folder), _) => of_files(&folder, c.namespace)?,
                (None, Some(object)) => {
                    let set = c.set.iter().map(|s| field(s)).collect::<Result<Vec<_>, _>>()?;
                    if set.is_empty() {
                        return Err(usage(format!("say what of {object} should change, such as copies=3")));
                    }
                    let (namespace, label) = Named { object, namespace: c.namespace }.find().await?;
                    PatchOf::Fields { namespace, label, set }
                }
                (None, None) => return Err(usage("name an object, or files with --from")),
            };
            let into = matches!(what, PatchOf::Into { .. });
            let sent = send(EnvRequest::Patch { what, for_ms, plan: c.plan }, c.plan, wait, json, p).await;
            sent.map_err(|f| if into && f.code == "NotFound" { no_environment(f) } else { f })
        }
    }
}
/// Another namespace than that of the files can only be an environment that was made of them. The core refuses every other.
fn of_files(folder: &Path, namespace: Option<String>) -> Result<PatchOf, Fault> {
    // Such as a variable of a script that was never set. Nobody meant the target that everybody uses.
    if namespace.as_ref().is_some_and(|n| n.trim().is_empty()) {
        return Err(usage("--namespace, or KERMANICH_NAMESPACE, is empty").fix("kermanich env list"));
    }
    let (target, files) = local::target(folder)?;
    let other = namespace.filter(|n| local::namespace(folder).as_ref() != Some(n));
    Ok(match other {
        Some(environment) => PatchOf::Into { files, target, environment },
        None => PatchOf::Files { files, target },
    })
}
/// Many have the variable in their shell and do not think of it.
fn no_environment(f: Fault) -> Fault {
    let text = format!(
        "{}. It comes from --namespace or from the variable KERMANICH_NAMESPACE. Without both, the patch goes to \
         the target of these files",
        f.text
    );
    Fault::new(&f.code, text).fix("kermanich env list")
}
/// For a program that has an environment: it stays until that is reset or given back.
pub async fn lay(namespace: &str, label: &str, set: Set, wait: Duration) -> Result<(), Fault> {
    let what = PatchOf::Fields { namespace: namespace.into(), label: label.into(), set };
    let q = EnvRequest::Patch { what, for_ms: PATCH_MAX_MS, plan: false };
    let Reply::Plan(x) = ask(Request::Env(q), 120.0).await? else { return Err(unexpected()) };
    if let Some(w) = x.waits_for.first() {
        let text = format!("the change of {label} waits for the signature {}", w.id);
        return Err(Fault::new("WaitsForSignature", text).fix("kermanich approve"));
    }
    served(&x, wait).await
}
fn waiting(t: &str, dry: bool) -> Result<Duration, Fault> {
    let ms = if t == "0" { Some(0) } else { units::duration(t) };
    let ms = ms.ok_or_else(|| usage(format!("--wait {t}: write a time such as 10m, or 0")))?;
    Ok(Duration::from_millis(if dry { 0 } else { ms }))
}
async fn send(q: EnvRequest, dry: bool, wait: Duration, json: bool, p: &Paint) -> Out {
    match ask(Request::Env(q), 120.0).await? {
        Reply::Plan(x) => {
            let text = if json { format!("{:#}\n", json_plan(&x)) } else { in_lines(&x, !dry, p) };
            let code = if dry { plan_code(&x) } else { 3 * u8::from(!x.waits_for.is_empty()) };
            // What waits for a signature may take days.
            if code == 0 && !wait.is_zero() {
                served(&x, wait).await?;
            }
            Ok((text, code))
        }
        Reply::Done(t) => Ok((clean(&t) + "\n", 0)),
        _ => Err(unexpected()),
    }
}
/// Returns when a test meets only what was asked for.
async fn served(x: &Plan, wait: Duration) -> Result<(), Fault> {
    let changed = x.lines.iter().filter(|l| l.action != Action::None).map(|l| l.object.clone());
    let objects: Vec<String> = changed.collect::<BTreeSet<_>>().into_iter().collect();
    if objects.is_empty() {
        return Ok(());
    }
    let (end, mut said) = (Instant::now() + wait, String::new());
    loop {
        let q = EnvRequest::Serves { target: x.target.clone(), objects: objects.clone() };
        // Another member may take the lead meanwhile. The change goes on there.
        let left = match ask(Request::Env(q), SHORT).await {
            Ok(Reply::Env(EnvReply::Serves(l))) => Ok(l),
            Ok(_) => return Err(unexpected()),
            Err(f) => Err(f),
        };
        let now = match &left {
            Ok(l) if l.is_empty() => return Ok(()),
            Ok(l) => match l.iter().find(|n| n.ended).unwrap_or(&l[0]) {
                n if n.ended => {
                    let text = format!("the change is written, and {} does not run it: {}", n.object, n.why);
                    return Err(Fault::new("NotServed", clean(&text)).fix(format!(
                        "kermanich logs {} --namespace {}",
                        clean(&n.object),
                        clean(&n.namespace)
                    )));
                }
                n => clean(&format!("{}: {}", n.object, n.why)),
            },
            Err(f) => clean(&f.text),
        };
        if Instant::now() > end {
            let text = format!("the change is written, but does not serve yet. {now}");
            return Err(Fault::new("NotServedYet", text).fix("it goes on. `kermanich status` shows it"));
        }
        if now != said {
            eprintln!("  {now}");
            said = now;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}
pub async fn patches(namespace: Option<String>) -> Result<Vec<Patched>, Fault> {
    match ask(Request::Env(EnvRequest::Patches { namespace }), SHORT).await? {
        Reply::Env(EnvReply::Patches(l)) => Ok(l),
        _ => Err(unexpected()),
    }
}
fn change(c: &ChangeView) -> String {
    let object = clean(&c.object);
    let path = clean(&c.path);
    match c.what {
        What::Set => format!("{object} {path}: {} instead of {}", short(&c.after), short(&c.before)),
        What::Unset => format!("{object} without {path}, which is {}", short(&c.before)),
        What::Add => format!("{object} is new"),
        What::Remove => format!("{object} is gone"),
    }
}
fn list(all: &[Patched], p: &Paint) -> String {
    if all.is_empty() {
        return "no patches\n".into();
    }
    let mut out = String::new();
    for t in all {
        out += &format!("{} ({})", clean(&t.namespace), clean(&t.folder));
        if !t.unreadable.is_empty() {
            out += &format!(": {}\n", p.bad(&clean(&t.unreadable)));
            out += "  next: kermanich patch drop, which goes back to what the files say\n";
            continue;
        }
        out += &format!(": by {}\n", clean(&t.owner));
        if !t.stuck.is_empty() {
            out +=
                &format!("  {}\n", p.bad(&format!("it should have ended, and cannot: {}", clean(&t.stuck))));
        }
        for x in &t.patches {
            let files = if x.from_files { ", from files" } else { "" };
            out += &format!("  {} until {}{files}\n", x.number, time(x.until));
            for c in &x.changes {
                let covered = if c.covered { ", covered by a later one" } else { "" };
                out += &format!("    {}{covered}\n", change(c));
            }
        }
    }
    out
}
fn as_json(all: &[Patched]) -> serde_json::Value {
    let change = |c: &ChangeView| {
        json!({
            "namespace": c.namespace, "object": c.object, "path": c.path, "covered": c.covered,
            "what": match c.what { What::Set => "set", What::Unset => "unset", What::Add => "add", What::Remove => "remove" },
            "before": json_of(&c.before), "after": json_of(&c.after),
        })
    };
    let one = |t: &Patched| {
        json!({
            "namespace": t.namespace, "folder": t.folder, "repository": t.repository, "by": t.owner,
            "unreadable": t.unreadable, "stuck": t.stuck,
            "patches": t.patches.iter().map(|p| json!({
                "number": p.number, "fromFiles": p.from_files, "at": p.at, "until": p.until,
                "changes": p.changes.iter().map(change).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
    };
    json!({"patched": all.iter().map(one).collect::<Vec<_>>()})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_field_has_a_path_and_a_value_with_a_type() {
        let f = |t: &str| field(t).map(|(p, v)| (p.join("/"), v)).ok();
        assert_eq!(f("copies=3"), Some(("copies".into(), Value::Int(3))));
        assert_eq!(f(r"env.LOG\.LEVEL=a=b"), Some(("env/LOG.LEVEL".into(), "a=b".into())));
        assert_eq!(f("copies="), Some(("copies".into(), Value::Null)));
        let image = "registry.example.com:5000/shop@sha256:00";
        assert_eq!(f(&format!("image={image}")), Some(("image".into(), image.into())));
        assert_eq!(f("args=[a, b]"), Some(("args".into(), Value::List(vec!["a".into(), "b".into()]))));
        for bad in ["copies", "=3", "a..b=1", "a=[", "a=1\nb: 2"] {
            assert_eq!(f(bad), None, "{bad}");
        }
    }
    /// Whoever names an environment never changes the target that everybody uses.
    #[test]
    fn files_go_where_the_namespace_says() {
        let d = std::env::temp_dir().join(format!("kermanich-patch-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let to = |namespace: Option<&str>| of_files(&d, namespace.map(Into::into)).unwrap();
        let into = |p: PatchOf| match p {
            PatchOf::Into { environment, .. } => environment,
            other => panic!("{other:?}"),
        };
        std::fs::write(d.join("target.yaml"), "target: t\nnamespace: /test/shop\n").unwrap();
        assert!(matches!(to(None), PatchOf::Files { .. }));
        assert!(matches!(to(Some("/test/shop")), PatchOf::Files { .. }));
        assert_eq!(into(to(Some("/test/shop/shop-1"))), "/test/shop/shop-1");
        for empty in ["", " "] {
            assert!(of_files(&d, Some(empty.into())).is_err());
        }
        // One that is wrong is asked for as it is, so that the core refuses it.
        for wrong in ["/test/shop/", "/test", "test/shop", "/nowhere"] {
            assert_eq!(into(to(Some(wrong))), wrong);
        }
        let no = no_environment(Fault::new("NotFound", "there is no environment /nowhere"));
        assert!(no.code == "NotFound" && no.text.starts_with("there is no environment /nowhere. "));
        assert!(no.text.contains("KERMANICH_NAMESPACE"));
        // Nobody can say what they are the files of. The core says what is wrong with them.
        std::fs::write(d.join("target.yaml"), "namespace: [\n").unwrap();
        assert_eq!(into(to(Some("/test/shop"))), "/test/shop");
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn the_list_says_who_and_what() {
        let set = |after: &str, covered| ChangeView {
            namespace: "/shop".into(),
            object: "Service/shop".into(),
            what: What::Set,
            path: "copies".into(),
            before: Value::Int(1),
            after: after.into(),
            covered,
        };
        let patch = |number, c| kermanich_proto::env::PatchView {
            number,
            from_files: number == 2,
            at: 0,
            until: 1_800_000_000_000,
            changes: vec![c],
        };
        let mut t = Patched {
            namespace: "/shop".into(),
            folder: "targets/dev".into(),
            repository: String::new(),
            owner: "ann".into(),
            patches: vec![patch(1, set("3", true)), patch(2, set("4", false))],
            unreadable: String::new(),
            stuck: String::new(),
        };
        assert_eq!(
            list(&[t.clone()], &Paint(false)),
            "/shop (targets/dev): by ann\n  1 until 2027-01-15 08:00:00\n    Service/shop copies: 3 instead of 1, covered by a later one\n  2 until 2027-01-15 08:00:00, from files\n    Service/shop copies: 4 instead of 1\n"
        );
        t.unreadable = "damaged".into();
        assert!(list(&[t], &Paint(false)).contains("next: kermanich patch drop"));
        assert_eq!(list(&[], &Paint(false)), "no patches\n");
    }
}
