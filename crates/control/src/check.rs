//! What can be said about files without an installation. The same code as in `plan`, with an empty picture of
//! what exists, so that both say the same. What only an installation knows is named and not guessed.
use crate::{
    builtin::{KINDS, is_workload},
    cloud,
    db::{View, new_object},
    plan::{Mistakes, Offline, between, check, in_cloud},
};
use kermanich_file::{Desired, FileError, Files, Seen, parse, rule, secret::suspect};
use kermanich_model::{Id, Object, Value, definition::Problem as Said};
use kermanich_types::{parts, pod, policy, workflow};
use std::collections::{BTreeMap, BTreeSet};

/// Words for `Problem::rule`, besides those of `kermanich_file::rule` and `plan::rule`. All of them are warnings.
/// A key that the named object does not have: the program would wait for ever.
const KEY: &str = "key";
/// It is read and means nothing.
const UNREAD: &str = "unread";
/// A secret in a file.
const SECRET: &str = "secret";
const KIN: &str = "kin";
/// A commit that is not in this copy of the repository.
const UNREADABLE: &str = "unreadable";

/// Every rule, with what it is about. For lists such as those of SARIF.
pub const RULES: &[(&str, &str)] = &[
    (rule::SYNTAX, "The file is no YAML, or uses a part of YAML that is not allowed"),
    (rule::FOLDER, "Something is wrong with target.yaml, namespace.yaml, package.yaml or a folder"),
    (rule::OBJECT, "Something is wrong around the spec of an object"),
    (crate::plan::rule::KIND, "There is no such kind"),
    (crate::plan::rule::FIELD, "A field is unknown, missing or of another type"),
    (crate::plan::rule::REFERENCE, "It names something that is not there or lets nobody in"),
    (crate::plan::rule::SENSE, "Values contradict each other or cannot work"),
    (UNREADABLE, "A pinned commit is not in this copy of the repository"),
    (KEY, "The named object has no such key"),
    (UNREAD, "It is accepted and means nothing"),
    (KIN, "It is new, with nearly the name of an object from a package"),
    (SECRET, "It looks like a secret in a file"),
];

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Problem {
    /// From the root of the repository.
    pub file: String,
    /// From 1, or 0 for the whole file.
    pub line: u32,
    /// `plan` refuses it. False: it is accepted, and does not do what one would expect.
    pub error: bool,
    pub rule: &'static str,
    /// Such as `Service/shop`. Empty when it is not about one object.
    pub object: String,
    /// Such as `spec.pod.containers.main.image`.
    pub path: String,
    pub text: String,
    /// What was probably meant.
    pub meant: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Checked {
    /// ID of the target, where it could be read.
    pub target: String,
    pub installation: String,
    pub objects: usize,
    pub problems: Vec<Problem>,
    /// Object, or nothing for the whole target, and what only an installation can say.
    pub only_server: Vec<(String, String)>,
}
impl Checked {
    fn add(&mut self, error: bool, rule: &'static str, e: FileError, object: &str, path: &str) {
        let meant = e
            .what
            .split_once("Did you mean ")
            .and_then(|(_, r)| Some(r.split_once('?')?.0.trim_matches('`')));
        self.problems.push(Problem {
            meant: meant.map(str::to_owned),
            file: e.file,
            line: e.line,
            error,
            rule,
            object: object.into(),
            path: path.into(),
            text: e.what,
        });
    }
    fn warn(&mut self, rule: &'static str, d: &Desired, path: &str, what: &str) {
        let (file, line) = d.source(path);
        let object = format!("{}/{}", d.kind, d.name);
        let field = path.strip_prefix("spec.").unwrap_or(path);
        let what = if field.is_empty() {
            format!("{object}: {what}")
        } else {
            format!("{object}: `{field}` {what}{}", d.set_in(path))
        };
        let e = FileError { file: file.into(), line, what };
        self.add(false, rule, e, &object, path);
    }
}

/// A target as `plan` would see it. `files` as for `kermanich_file::load`.
pub fn target(folder: &str, files: &mut dyn FnMut(Option<&str>) -> Result<Files, String>) -> Checked {
    let seen = kermanich_file::look(folder, files);
    let here = files(None).unwrap_or_default();
    let mut out = heads(folder.trim_matches('/'), &here, &seen);
    if let Some(e) = &seen.unreadable {
        let e = place(e);
        out.add(true, UNREADABLE, e, "", "");
    }
    for e in &seen.idle {
        out.add(false, UNREAD, e.clone(), "", "");
    }
    strangers(folder.trim_matches('/'), &seen, &mut out);
    let retire = seen.target.as_ref().is_some_and(|t| t.retire);
    if !retire {
        objects(&seen, &mut out);
    }
    if let Some(t) = &seen.target {
        (out.target, out.installation) = (t.id.to_string(), t.installation.clone());
        let mut ask = |what: String| out.only_server.push((String::new(), what));
        ask(format!(
            "whether this is the installation `{}`, and whether it trusts this repository",
            t.installation
        ));
        ask("whether names, hosts and namespaces are taken by another target".into());
        ask("limits of the namespaces, and room on the machines".into());
        ask("what changes, what is lost by it, and what waits for a person".into());
        if t.account.is_some() {
            ask("the account of the cloud: what exists there, and which rights are given".into());
        }
    }
    finish(out)
}
/// A package by itself. What it leaves open may come from a target, so nobody misses anything here.
pub fn package(folder: &str, files: &Files) -> Checked {
    let seen = kermanich_file::look_at_package(folder, files);
    let mut out = heads(folder.trim_matches('/'), files, &seen);
    for e in &seen.idle {
        out.add(false, UNREAD, e.clone(), "", "");
    }
    objects(&seen, &mut out);
    out.problems.retain(|p| !p.text.ends_with("is required"));
    finish(out)
}
fn finish(mut c: Checked) -> Checked {
    // By place, mistakes before warnings.
    c.problems.sort_by(|a, b| {
        (&a.file, a.line, !a.error, &a.path, &a.text).cmp(&(&b.file, b.line, !b.error, &b.path, &b.text))
    });
    c.problems.dedup();
    c.only_server.sort();
    c.only_server.dedup();
    c
}
/// `target.yaml:3: text`, as the loader says it.
fn place(text: &str) -> FileError {
    let mut p = text.splitn(3, ':');
    match (p.next(), p.next().and_then(|l| l.parse().ok()), p.next()) {
        (Some(f), Some(line), Some(t)) => FileError { file: f.into(), line, what: t.trim().into() },
        _ => FileError { file: String::new(), line: 0, what: text.into() },
    }
}

/// Mistakes of the loader. It stops at the first one in `target.yaml` and its like, their description does not.
fn heads(folder: &str, here: &Files, seen: &Seen) -> Checked {
    let mut out = Checked { objects: seen.objects.len(), ..Checked::default() };
    let inside = format!("{folder}/");
    for (name, text) in here.iter().filter(|f| f.0.starts_with(&inside)) {
        let part = match name.rsplit('/').next() {
            Some("target.yaml") if name[inside.len()..] == *"target.yaml" => "Target",
            Some("namespace.yaml") => "Namespace",
            Some("package.yaml") if name[inside.len()..] == *"package.yaml" => "Package",
            _ => continue,
        };
        let Ok(docs) = parse(name, text) else { continue };
        if let Some(d) = docs.first() {
            for p in parts()[part].spec.problems(&d.value, "") {
                let path = p.path.trim_start_matches('.');
                let e = FileError {
                    file: name.clone(),
                    line: d.line_of_text(path),
                    what: format!("`{path}` {}", p.what),
                };
                out.add(true, rule::FOLDER, e, "", path);
            }
        }
    }
    for (rule, e) in &seen.errors {
        let said = |p: &Problem| p.file == e.file && p.line == e.line;
        if *rule != rule::FOLDER || !out.problems.iter().any(said) {
            out.add(true, rule, e.clone(), "", "");
        }
    }
    out
}

fn objects(seen: &Seen, out: &mut Checked) {
    let mut bad = Mistakes::default();
    let mut off = Offline { partly: seen.partly, ..Offline::default() };
    let mut spaces: BTreeMap<&str, Id> = BTreeMap::new();
    let mut wanted: Vec<(&Desired, Object)> = vec![];
    for (i, d) in seen.objects.iter().enumerate() {
        let n = spaces.len() as u64;
        let space = spaces.entry(&d.namespace).or_insert_with(|| Id::from_parts(1, n.into())).clone();
        // Types of a cloud come in a file of their own, and that is not on every computer.
        if d.kind.contains("::") && kermanich_types::get(&d.kind).is_none() {
            let label = format!("{}/{}", d.kind, d.name);
            off.asks.borrow_mut().insert((label.clone(), "its type is not known on this computer".into()));
            off.broken.insert(label);
            continue;
        }
        match check(d, &mut bad) {
            Some(spec) => {
                let id = Id::from_parts(2, i as u128);
                wanted.push((d, new_object(id, &d.kind, space, &d.name, spec, 0)));
            }
            None => drop(off.broken.insert(format!("{}/{}", d.kind, d.name))),
        }
    }
    let v = View::empty();
    // Without a readable target.yaml nobody knows the namespace, the account and the packages.
    if let Some(t) = &seen.target {
        between(&v, t, &t.installation, &wanted, &mut bad, Some(&off));
        in_cloud(t, &wanted, &mut bad);
    }
    for (d, o) in &wanted {
        if !KINDS.contains(&d.kind.as_str()) && !cloud::in_cloud(&d.kind) {
            off.ask(o, "the add-on that runs it has checks of its own");
        }
        warnings(d, o, &wanted, &off, out);
    }
    // A value that nobody has set yet cannot be right or wrong.
    let open = |object: &str, path: &str| {
        let d = seen.objects.iter().find(|d| format!("{}/{}", d.kind, d.name) == object);
        !seen.open.is_empty()
            && d.is_some_and(|d| d.given_at(path).iter().any(|g| seen.open.contains(&g.name)))
    };
    out.problems.retain(|p| p.object.is_empty() || !open(&p.object, &p.path));
    for m in bad.0.into_iter().filter(|m| !open(&m.object, &m.path)) {
        out.add(true, m.rule, m.error, &m.object, &m.path);
    }
    out.only_server.extend(off.asks.into_inner());
}

/// An object that only the target has, with nearly the name of one from a package: it was probably meant to
/// change that one, and would run beside it.
fn strangers(folder: &str, seen: &Seen, out: &mut Checked) {
    let inside = format!("{folder}/");
    let (own, brought): (Vec<_>, Vec<_>) = seen.objects.iter().partition(|d| d.file.starts_with(&inside));
    for d in own {
        let mut kin = brought.iter().filter(|b| b.kind == d.kind && b.namespace == d.namespace);
        if let Some(b) = kin.find(|b| kermanich_model::definition::slip(&b.name, &d.name)) {
            let text = format!("is new, and no package brings it. Did you mean {}/{}?", b.kind, b.name);
            out.warn(KIN, d, "", &text);
        }
    }
}

/// Accepted by `plan`, and not what anybody wants.
fn warnings(d: &Desired, o: &Object, wanted: &[(&Desired, Object)], off: &Offline, out: &mut Checked) {
    let unread: Vec<Said> = match d.kind.as_str() {
        "NetworkPolicy" => policy::unread(&d.spec),
        "Workflow" => workflow::unread(&d.spec),
        k if is_workload(k) => pod::unread(&d.spec),
        _ => vec![],
    };
    for p in unread.into_iter().chain(kermanich_types::without_effect(&d.kind, &d.spec)) {
        out.warn(UNREAD, d, &p.path, &p.what);
    }
    if is_workload(&d.kind) {
        for (path, label, key) in keys(&o.spec) {
            let used = wanted.iter().find(|w| w.1.namespace == o.namespace && w.1.label() == label);
            let Some(have) = used.and_then(|w| given(&w.1)) else { continue };
            if off.broken.contains(&label) || have.contains(&key) {
                continue;
            }
            let all: Vec<String> = have.into_iter().collect();
            let more = match kermanich_model::definition::nearest(&key, all.iter()) {
                Some(n) => format!("Did you mean `{n}`?"),
                None if all.is_empty() => "It has none".into(),
                None => format!("It has {}", all.join(", ")),
            };
            out.warn(KEY, d, &path, &format!("names the key `{key}`, which {label} does not have. {more}"));
        }
    }
    let mut found = vec![];
    secrets(&d.spec, "spec", None, &mut found);
    // `KEY: "{apiKey}"` is as clear as `API_KEY: x`.
    for (path, given) in &d.given {
        let text = d.spec.get(path.strip_prefix("spec.").unwrap_or(path)).and_then(Value::as_text);
        let Some(text) = text.filter(|t| !is_label(t) && !found.iter().any(|f| f.0 == *path)) else {
            continue;
        };
        if let Some(what) = given.iter().find_map(|g| suspect(Some(&g.name), text)) {
            found.push((path.clone(), what));
        }
    }
    for (path, what) in found {
        out.warn(SECRET, d, &path, &format!("looks like {what}. Git keeps it for ever: use a Secret"));
    }
}
/// Path, object and key of everything that a pod asks for by its name.
fn keys(spec: &Value) -> Vec<(String, String, String)> {
    let mut out = vec![];
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_text).map(str::to_owned);
    for (c, x) in spec.get("pod.containers").and_then(Value::as_map).into_iter().flatten() {
        for (n, e) in x.get("env").and_then(Value::as_map).into_iter().flatten() {
            if let (Some(from), Some(key)) = (text(e, "from"), text(e, "key")) {
                out.push((format!("spec.pod.containers.{c}.env.{n}.key"), from, key));
            }
        }
    }
    for (i, u) in spec.get("uses").and_then(Value::as_list).unwrap_or_default().iter().enumerate() {
        let only = u.get("only").and_then(Value::as_list).unwrap_or_default();
        for (n, k) in only.iter().enumerate() {
            if let (Some(to), Some(k)) = (text(u, "ref"), k.as_text()) {
                out.push((format!("spec.uses.{i}.only.{n}"), to, k.into()));
            }
        }
    }
    out
}
/// Keys that the files and the definition say. `None`: only the engine knows them.
fn given(o: &Object) -> Option<BTreeSet<String>> {
    let names = |k: &str| o.spec.get(k).and_then(Value::as_map).into_iter().flatten().map(|x| x.0.clone());
    match o.kind.as_str() {
        "Config" => Some(names("values").chain(names("files")).collect()),
        "Secret" => {
            let brought = o.spec.get("source.import.keys").and_then(Value::as_list).unwrap_or_default();
            let brought = brought.iter().filter_map(|k| k.as_text().map(str::to_owned));
            Some(names("source.generate.keys").chain(brought).collect())
        }
        k => kermanich_types::get(k)
            .map(|d| d.gives.iter().cloned().collect::<BTreeSet<_>>())
            .filter(|g| !g.is_empty()),
    }
}
/// `Secret/shop` says where a value is, and is none.
fn is_label(t: &str) -> bool {
    t.split_once('/').is_some_and(|(k, _)| kermanich_types::get(k).is_some())
}
fn secrets(v: &Value, at: &str, name: Option<&str>, out: &mut Vec<(String, &'static str)>) {
    match v {
        Value::Text(t) => out.extend(suspect(name.filter(|_| !is_label(t)), t).map(|w| (at.to_owned(), w))),
        Value::Map(m) => m.iter().for_each(|(k, x)| secrets(x, &format!("{at}.{k}"), Some(k), out)),
        Value::List(l) => {
            l.iter().enumerate().for_each(|(i, x)| secrets(x, &format!("{at}.{i}"), None, out));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const TARGET: &str = "target: 01k9x3m7q2v8r4t6w0y1z5abcd\ninstallation: laptop\nnamespace: /shop\n";
    const IMG: &str = "a.example/b@sha256:3f1c7a5b9d2e4f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8";

    fn repo(f: &[(&str, &str)]) -> Files {
        f.iter().map(|(n, t)| ((*n).to_owned(), t.replace("IMG", IMG).into_bytes())).collect()
    }
    fn look(f: &[(&str, &str)]) -> Checked {
        let f = repo(f);
        target("t", &mut |c| if c.is_none() { Ok(f.clone()) } else { Err("the commit is not here".into()) })
    }
    fn lines(c: &Checked) -> Vec<String> {
        let one = |p: &Problem| {
            format!(
                "{} {}:{} {} {}",
                if p.error { "error" } else { "warning" },
                p.file,
                p.line,
                p.rule,
                p.text
            )
        };
        c.problems.iter().map(one).collect()
    }

    /// Slips of the finger in a target that changes a package. Without a word they would do nothing, or start
    /// something else beside it.
    #[test]
    fn a_field_without_effect_is_said() {
        let secret = |more: &str| {
            let text = format!("kind: Secret\nname: s\nspec:\n  source: {{import: {{keys: [a]}}}}\n{more}");
            lines(&look(&[("t/target.yaml", TARGET), ("t/a.yaml", &text)]))
        };
        // The default stands in many files that a program has written, and accuses nobody.
        assert_eq!(secret("  keepVersions: 5\n"), Vec::<String>::new());
        let l = secret("  keepVersions: 2\n");
        assert_eq!(l.len(), 1, "{l:#?}");
        assert!(
            l[0].starts_with("warning t/a.yaml:5 unread") && l[0].contains("has no effect yet"),
            "{l:#?}"
        );
    }

    #[test]
    fn a_change_that_misses_its_object_is_said() {
        let p = "kind: Config\nname: mail\nspec: {values: {SENDER: a, HOST: b}}\n---\nkind: Config\nname: web-1\nspec: {empty: true}\n";
        let t = "kind: Config\nname: mail\nspec:\n  values:\n    SENDR: null\n    HOST: null\n---\nkind: Config\nname: mial\nspec: {empty: true}\n---\nkind: Config\nname: web-2\nspec: {empty: true}\n";
        let target = format!("{TARGET}packages: [{{from: p}}]\n");
        let c = look(&[("t/target.yaml", &target), ("t/a.yaml", t), ("p/a.yaml", p)]);
        let l = lines(&c);
        assert_eq!(l.len(), 2, "{l:#?}");
        assert!(
            l[0].starts_with("warning t/a.yaml:5 unread") && l[0].ends_with("Did you mean `SENDER`?"),
            "{l:#?}"
        );
        assert!(
            l[1].starts_with("warning t/a.yaml:8 kin")
                && l[1].contains(" Config/mial: is new")
                && l[1].ends_with("Did you mean Config/mail?"),
            "{l:#?}"
        );
    }

    #[test]
    fn parameters_are_judged_with_their_values() {
        let p = "parameters:\n  domain: {type: host}\n  room: {type: text, default: 1Gi}\n  copies: {type: number, default: 2}\n  apiKey: {type: text, default: \"\"}\n";
        let a = "kind: Config\nname: a\nspec: {values: {URL: \"http://{domain}/\", K: \"{apiKey}\", N: \"{copies}\"}}\n---\nkind: Volume\nname: v\nspec: {size: \"{room}\"}\n";
        let set = |x: &str| {
            let t = format!("{TARGET}packages:\n  - from: p\n    parameters: {{{x}}}\n");
            lines(&look(&[("t/target.yaml", &t), ("p/package.yaml", p), ("p/a.yaml", a)]))
        };
        let l = set("domain: a.example.com, copies: many");
        assert!(
            l.iter().any(|l| l.starts_with("error t/target.yaml:6 folder `copies` needs a number")),
            "{l:#?}"
        );
        // The value stands in one file and is used in another. Both are named.
        let l = set("domain: a.example.com, room: big");
        assert!(l.len() == 1 && l[0].starts_with("error p/a.yaml:7 field Volume/v: `size`"), "{l:#?}");
        assert!(l[0].ends_with(", room set in t/target.yaml:6"), "{l:#?}");
        // One that is missing is one mistake, and nobody blames the places that use it.
        let l = set("copies: 3");
        assert!(l.iter().any(|l| l.contains("p needs the parameter `domain` (host)")), "{l:#?}");
        assert!(!l.iter().any(|l| l.contains("Config/a")), "{l:#?}");
        let open = p.replace("room: {type: text, default: 1Gi}", "room: {type: text}");
        let t = format!("{TARGET}packages: [{{from: p, parameters: {{domain: a.example.com}}}}]\n");
        let l = lines(&look(&[("t/target.yaml", &t), ("p/package.yaml", &open), ("p/a.yaml", a)]));
        assert!(l.len() == 1 && l[0].contains("p needs the parameter `room` (text)"), "{l:#?}");
        // The name of the parameter says what it is, when neither the value nor the field does.
        let l = set("domain: a.example.com, apiKey: plainword");
        assert!(l.iter().any(|l| l.contains(" secret Config/a: `values.K` looks like")), "{l:#?}");
        // One that nothing uses is said for a package too.
        let c = package(
            "p",
            &repo(&[("p/package.yaml", p), ("p/a.yaml", "kind: Config\nname: a\nspec: {empty: true}\n")]),
        );
        assert_eq!(lines(&c).iter().filter(|l| l.contains("unread")).count(), 4, "{:#?}", lines(&c));
    }

    /// What `explain` shows as an example is right, all of it in one target.
    #[test]
    fn the_examples_are_right() {
        let t = format!("{TARGET}aws: {{account: \"123456789012\", region: eu-north-1}}\n");
        let c = look(&[("t/target.yaml", &t), ("t/all.yaml", kermanich_types::explain::examples())]);
        assert_eq!(lines(&c), Vec::<String>::new());
        assert!(c.objects > 20 && c.installation == "laptop");
    }

    #[test]
    fn all_mistakes_at_once_with_their_places() {
        let c = look(&[
            ("t/target.yaml", TARGET),
            (
                "t/a.yaml",
                "kind: Service
name: shop
spec:
  copeis: 2
  pod:
    containers:
      main:
        image: nginx
        ports: {http: 8080}
---
kind: Servce
name: x
---
kind: Route
name: shop
spec:
  hosts: [shop.example.com]
  to: Service/shop
",
            ),
            (
                "t/b.yaml",
                "kind: Service
name: api
spec:
  ports: [{name: web, port: 80, to: http}]
  pod:
    containers:
      main:
        image: IMG
        ports: {http: 8080}
        env:
          A: {from: Config/settings, key: colour}
          DB_PASSWORD: hunter2
  uses:
    - {ref: Config/setings, as: S}
    - {ref: Config/shop, as: T}
---
kind: Route
name: api
spec:
  hosts: [api.example.com]
  rules:
    - {to: Service/api, port: wbe}
---
kind: Config
name: settings
spec:
  values: {color: red}
",
            ),
        ]);
        let all = lines(&c);
        for want in [
            "error t/a.yaml:4 field Service/shop: `copeis` is not known. Did you mean `copies`?",
            "error t/a.yaml:8 field Service/shop: `pod.containers.main.image` ",
            "error t/a.yaml:11 kind Servce/x has an unknown kind. Did you mean Service?",
            "warning t/b.yaml:11 key Service/api: `pod.containers.main.env.A.key` names the key `colour`",
            "warning t/b.yaml:12 secret Service/api: `pod.containers.main.env.DB_PASSWORD` looks like",
            "error t/b.yaml:14 reference Service/api: `uses.0.ref` names Config/setings, which does not exist here. Did you mean Config/settings?",
            "error t/b.yaml:15 reference Service/api: `uses.1.ref` names Config/shop",
            "error t/b.yaml:22 reference Route/api: `rules.0.port` is no port of Service/api. Did you mean `web`?",
        ] {
            assert!(all.iter().any(|l| l.starts_with(want)), "{want}\nnot in\n{}", all.join("\n"));
        }
        // The route to a service that is wrong itself is no second mistake.
        assert!(!all.iter().any(|l| l.contains("Route/shop")), "{all:#?}");
        let meant: Vec<_> = c.problems.iter().filter_map(|p| p.meant.as_deref()).collect();
        assert!(meant.contains(&"copies") && meant.contains(&"Config/settings"), "{meant:?}");
    }

    /// Nobody is told a thing that only an installation can know, and everybody is told that it is open.
    #[test]
    fn what_only_a_server_knows_is_no_mistake() {
        let c = look(&[
            ("t/target.yaml", TARGET),
            (
                "t/a.yaml",
                "kind: Postgres
name: orders
spec: {version: \"18\"}
---
kind: Domain
name: orders
spec: {dnsName: orders.internal.example, to: Service/shop}
---
kind: Service
name: shop
spec:
  copies: 2
  requires: {survives: zone}
  ports: [{port: 80, to: http}]
  pod:
    identity: {tokens: [{audience: sts.amazonaws.com, file: aws}]}
    containers:
      main:
        image: IMG
        ports: {http: 8080}
        env: {A: {from: Secret/orders-ca, key: ca.crt}}
",
            ),
        ]);
        assert_eq!(lines(&c).iter().filter(|l| l.starts_with("error")).count(), 0, "{:#?}", lines(&c));
        let open = |o: &str, t: &str| c.only_server.iter().any(|x| x.0 == o && x.1.contains(t));
        assert!(open("Service/shop", "two zones") && open("Service/shop", "signs the tokens"));
        assert!(open("Service/shop", "Secret/orders-ca exists") && open("Domain/orders", "may use the name"));
        assert!(open("Postgres/orders", "checks of its own") && open("", "`laptop`"));
    }

    #[test]
    fn a_broken_file_hides_nothing_and_accuses_nobody() {
        let c = look(&[
            ("t/target.yaml", "target: 01k9x3m7q2v8r4t6w0y1z5abcd\ninstalation: a\nnamespace: shop\n"),
            ("t/a.yaml", "kind: Route\nname: a\nspec: {hosts: [a.example.com], to: Service/b}\n"),
            ("t/b.yaml", "kind: [\n"),
        ]);
        let all = lines(&c);
        assert!(
            all.iter().any(|l| l
                .contains("t/target.yaml:2 folder `instalation` is not known. Did you mean `installation`?")),
            "{all:#?}"
        );
        assert!(
            all.iter().any(|l| l.contains("t/target.yaml:3 folder `namespace` needs a path")),
            "{all:#?}"
        );
        assert!(all.iter().any(|l| l.contains("t/b.yaml") && l.contains("syntax")), "{all:#?}");
        assert!(!all.iter().any(|l| l.contains("Service/b")), "{all:#?}");
        // A pin that is not here is said, and what it would bring is not missed.
        let pin = format!("{TARGET}packages: [{{from: p, commit: \"{}\"}}]\n", "a".repeat(40));
        let c = look(&[
            ("t/target.yaml", &pin),
            ("t/a.yaml", "kind: Route\nname: a\nspec: {hosts: [a.example.com], to: Service/b}\n"),
        ]);
        let all = lines(&c);
        assert!(all.iter().any(|l| l.contains("unreadable the commit is not here")), "{all:#?}");
        assert!(!all.iter().any(|l| l.contains("Service/b")), "{all:#?}");
    }

    #[test]
    fn the_bucket_gives_what_its_definition_says() {
        assert_eq!(kermanich_types::get("Bucket").unwrap().gives, crate::builtin::aws::bucket::KEYS);
    }

    #[test]
    fn a_package_may_leave_something_open() {
        let f = repo(&[(
            "p/a.yaml",
            "kind: Service\nname: a\nspec:\n  pod: {containers: {main: {prots: {http: 80}}}}\n",
        )]);
        let all = lines(&package("p", &f));
        assert!(all.iter().any(|l| l.contains("Did you mean `ports`?")), "{all:#?}");
        assert!(!all.iter().any(|l| l.contains("is required")), "{all:#?}");
    }
}
