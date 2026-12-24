//! `kermanich completion`, and the hidden `__complete` that its scripts ask at every press of the tab key.
//!
//! The scripts only pass on what was typed and show what comes back, one `value<tab>description` in a line.
//! The last line begins with `:` and says how to go on: `end`, `open` (no space behind it), `files` or
//! `folders`. Nothing here may print an error or wait for long: somebody is in the middle of a command.
use crate::{Out, SHORT, ask, book, cluster::cluster, list, remote, show::clean};
use clap::{Arg, Args, Command, ValueEnum, ValueHint};
use kermanich_model::Value;
use kermanich_proto::{
    client::{Reply, Request},
    cluster::{ClusterReply, ClusterRequest},
};
use std::{collections::BTreeSet, time::Duration};

#[derive(Args)]
pub struct Completion {
    /// The shell that will read it.
    #[arg(value_enum)]
    shell: Shell,
}
#[derive(Clone, Copy, ValueEnum)]
pub enum Shell {
    /// source <(kermanich completion bash), in ~/.bashrc. For bash 3.2: eval "$(kermanich completion bash)"
    Bash,
    /// source <(kermanich completion zsh), in ~/.zshrc
    Zsh,
    /// kermanich completion fish > ~/.config/fish/completions/kermanich.fish
    Fish,
    /// kermanich completion powershell | Out-String | Invoke-Expression, in $PROFILE
    Powershell,
}
pub fn script(c: &Completion) -> &'static str {
    match c.shell {
        Shell::Bash => include_str!("complete/kermanich.bash"),
        Shell::Zsh => include_str!("complete/kermanich.zsh"),
        Shell::Fish => include_str!("complete/kermanich.fish"),
        Shell::Powershell => include_str!("complete/kermanich.ps1"),
    }
}

/// What the scripts ask.
#[derive(Args)]
pub struct Typed {
    /// `words`: the words up to the cursor, the last one may be empty. `line`: all of it as one text, for a
    /// shell that loses empty words. Then the characters at which bash cuts words.
    how: String,
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    rest: Vec<String>,
}
pub async fn run(t: Typed) -> Out {
    let (words, cuts) = match t.how.as_str() {
        "line" => {
            let (mut words, open) = split(t.rest.first().map_or("", |s| s));
            if !words.is_empty() {
                words.remove(0);
            }
            // Inside of a quotation mark bash cuts nothing.
            (words, if open { String::new() } else { t.rest.get(1).cloned().unwrap_or_default() })
        }
        _ => (t.rest, String::new()),
    };
    let mut c = book::command();
    c.build();
    let place = Place::find(&c, &words);
    let mut found = place.offline();
    if let Some(names) = place.names() {
        let names = place.ask(names);
        // Silent when nobody answers.
        if let Ok(f) = tokio::time::timeout(Duration::from_millis(1500), names).await {
            found.merge(f);
        }
    }
    let cut = place.typed.rfind(|c| cuts.contains(c)).map_or(0, |n| n + 1);
    let mut o = String::new();
    let mut seen = BTreeSet::new();
    for (v, about) in found.list {
        let v = place.before.clone() + &v;
        if v.starts_with(&place.typed) && !v.contains(char::is_control) && seen.insert(v.clone()) {
            o += &format!("{}\t{}\n", &v[cut..], clean(about.lines().next().unwrap_or("")));
        }
    }
    Ok((o + ":" + found.then + "\n", 0))
}

/// Words as a shell reads them, for as much as is typed. `true`: a quotation mark is still open. There is
/// always a last word, which may be empty.
pub fn split(line: &str) -> (Vec<String>, bool) {
    let (mut words, mut word, mut some) = (vec![], String::new(), false);
    let mut quote = None;
    let mut all = line.chars();
    while let Some(c) = all.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('\''), c) => word.push(c),
            (_, '\\') => word.extend(all.next()),
            (Some(_), c) => word.push(c),
            (None, '\'' | '"') => (quote, some) = (Some(c), true),
            (None, c) if c.is_whitespace() => {
                if some || !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                some = false;
            }
            (None, c) => word.push(c),
        }
    }
    words.push(word);
    (words, quote.is_some())
}

struct Found {
    list: Vec<(String, String)>,
    then: &'static str,
}
impl Found {
    fn merge(&mut self, f: Found) {
        self.list.extend(f.list);
        if f.then != "end" {
            self.then = f.then;
        }
    }
}
/// Names that only an installation knows.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Names {
    /// Only these kinds. None: all.
    Objects(&'static [&'static str]),
    Namespaces,
    Nodes,
    Members,
    Targets,
    Waiting,
}
/// Where the cursor is.
struct Place<'a> {
    /// `node power on`
    path: String,
    command: &'a Command,
    /// The value that is typed, if one is expected here.
    arg: Option<&'a Arg>,
    /// Options are possible, and commands.
    free: bool,
    /// The whole word so far.
    typed: String,
    /// The part of the word that is no value: `--namespace=`.
    before: String,
    /// Values that are complete, by the name of their argument.
    given: Vec<(String, String)>,
}
impl<'a> Place<'a> {
    fn find(root: &'a Command, words: &[String]) -> Place<'a> {
        let none = String::new();
        let (last, done) = words.split_last().unwrap_or((&none, &[]));
        let mut p = Place {
            path: String::new(),
            command: root,
            arg: None,
            free: true,
            typed: last.clone(),
            before: String::new(),
            given: vec![],
        };
        let (mut place, mut pending): (usize, Option<&Arg>) = (0, None);
        for w in done {
            if let Some(a) = pending.take() {
                p.given.push((a.get_id().to_string(), w.clone()));
            } else if !p.free {
                place += 1;
            } else if w == "--" {
                p.free = false;
            } else if let Some(long) = w.strip_prefix("--") {
                let (name, value) = long.split_once('=').map_or((long, None), |(n, v)| (n, Some(v)));
                let Some(a) = p.long(name).filter(|a| a.get_action().takes_values()) else { continue };
                match value {
                    Some(v) => p.given.push((a.get_id().to_string(), v.into())),
                    None => pending = Some(a),
                }
            } else if let Some(short) = w.strip_prefix('-').filter(|s| !s.is_empty()) {
                for (n, c) in short.char_indices() {
                    let a = p.command.get_arguments().find(|a| a.get_short() == Some(c));
                    if let Some(a) = a.filter(|a| a.get_action().takes_values()) {
                        match &short[n + c.len_utf8()..] {
                            "" => pending = Some(a),
                            v => p.given.push((a.get_id().to_string(), v.trim_start_matches('=').into())),
                        }
                        break;
                    }
                }
            } else if let Some(s) = p.command.find_subcommand(w).filter(|_| place == 0) {
                p.path = if p.path.is_empty() { w.clone() } else { format!("{} {w}", p.path) };
                p.command = s;
            } else {
                if let Some(a) = p.positional(place) {
                    p.given.push((a.get_id().to_string(), w.clone()));
                }
                place += 1;
            }
        }
        if pending.is_some() {
            (p.arg, p.free) = (pending, false);
        } else if let Some((name, _)) =
            p.typed.strip_prefix("--").and_then(|t| t.split_once('=')).filter(|_| p.free)
        {
            p.before = format!("--{name}=");
            (p.arg, p.free) = (p.long(name), false);
        } else {
            p.arg = p.positional(place);
        }
        p
    }
    fn long(&self, name: &str) -> Option<&'a Arg> {
        self.command.get_arguments().find(|a| a.get_long() == Some(name))
    }
    fn positional(&self, n: usize) -> Option<&'a Arg> {
        let all: Vec<_> = self.command.get_positionals().collect();
        let many =
            |a: &&&Arg| a.get_num_args().is_some_and(|r| r.max_values() > 1) || a.is_trailing_var_arg_set();
        all.get(n).or(all.last().filter(many)).copied()
    }
    fn given(&self, name: &str) -> Option<&str> {
        self.given.iter().find(|g| g.0 == name).map(|g| g.1.as_str())
    }
    fn value(&self) -> &str {
        &self.typed[self.before.len()..]
    }

    /// Everything that this program knows by itself.
    fn offline(&self) -> Found {
        let mut list = vec![];
        let mut then = "end";
        let shown = |a: &&Arg| !a.is_hide_set() && a.get_long().is_some();
        if self.free && self.typed.starts_with('-') {
            for a in self.command.get_arguments().filter(shown) {
                // Whoever has written it once does not mean it again.
                if self.given(a.get_id().as_str()).is_none()
                    || matches!(a.get_action(), clap::ArgAction::Append)
                {
                    let help = a.get_help().map(|h| h.to_string()).unwrap_or_default();
                    list.push((format!("--{}", a.get_long().unwrap_or_default()), help));
                }
            }
            return Found { list, then };
        }
        if self.free && self.given.is_empty() {
            for s in self.command.get_subcommands().filter(|s| !s.is_hide_set()) {
                list.push((s.get_name().into(), book::about(s)));
            }
        }
        let Some(a) = self.arg else { return Found { list, then } };
        for v in a.get_possible_values().iter().filter(|v| !v.is_hide_set()) {
            list.push((v.get_name().into(), v.get_help().map(|h| h.to_string()).unwrap_or_default()));
        }
        match (self.path.as_str(), a.get_id().as_str()) {
            ("explain", _) => {
                crate::types();
                let word = self.value();
                match word.rsplit_once('.') {
                    None => {
                        let all = kermanich_types::explain::kinds();
                        // All kinds of a cloud would bury ours.
                        let cloud = word.contains("::") || word.to_lowercase().starts_with("aws");
                        list.extend(
                            all.into_iter().filter(|k| cloud || !k.0.contains("::")).map(|k| (k.0, k.2)),
                        );
                    }
                    Some((above, _)) => {
                        let below = kermanich_types::explain::below(above);
                        list.extend(below.into_iter().map(|(n, about)| (format!("{above}.{n}"), about)));
                    }
                }
            }
            ("schema", "print" | "kind") => {
                let all = kermanich_types::explain::kinds().into_iter().filter(|k| !k.0.contains("::"));
                list.extend(all.map(|k| (k.0, k.2)));
            }
            ("operate", "operation") => {
                let kind = self.given("object").and_then(|o| o.split_once('/')).map_or("", |o| o.0);
                if let Some(d) = kermanich_types::all().get(&crate::kind(kind)) {
                    list.extend(d.operations.keys().map(|n| (n.clone(), String::new())));
                }
            }
            ("role grant", "role") => {
                let about = ["looks", "changes what runs", "permits, drains", "roles, exec"];
                let all = ["viewer", "developer", "operator", "owner"];
                list.extend(all.into_iter().zip(about).map(|(r, a)| (r.into(), a.into())));
            }
            ("status" | "doctor" | "import", "cloud") => {
                list.push(("aws".into(), "An account of AWS".into()))
            }
            _ => {}
        }
        let is_folder = matches!(a.get_id().as_str(), "folder" | "folders" | "from" | "to");
        then = match a.get_value_hint() {
            ValueHint::DirPath => "folders",
            ValueHint::AnyPath | ValueHint::FilePath if is_folder && self.path != "check" => "folders",
            ValueHint::AnyPath | ValueHint::FilePath => "files",
            _ => then,
        };
        Found { list, then }
    }

    fn names(&self) -> Option<Names> {
        if self.free && self.typed.starts_with('-') {
            return None;
        }
        let first = self.path.split(' ').next().unwrap_or_default();
        Some(match (self.path.as_str(), self.arg?.get_id().as_str()) {
            ("run", "object") => Names::Objects(&["Job"]),
            ("secret set", "object") | (_, "secret") => Names::Objects(&["Secret"]),
            ("rollout back" | "rollout retry" | "rollout skip", "object") => Names::Objects(&["Service"]),
            ("workflow run" | "workflow runs", "object") => Names::Objects(&["Workflow", "Promotion"]),
            // It is deleted, so nobody lists it.
            ("undelete", _) => return None,
            (_, "object") | ("get", "what") | ("why", "to") => Names::Objects(&[]),
            (_, "namespace" | "namespaces") => Names::Namespaces,
            // These name something new.
            ("node add" | "member add", _) => return None,
            (_, "name") if first == "node" => Names::Nodes,
            ("member retire", "names") => Names::Members,
            ("sync" | "source accept", "target") => Names::Targets,
            ("cancel" | "operations", "id") | ("approve", "operations") | ("answer", "question") => {
                Names::Waiting
            }
            _ => return None,
        })
    }
    async fn ask(&self, names: Names) -> Found {
        let mut f = Found { list: vec![], then: "end" };
        if remote::open().await.is_err() {
            return f;
        }
        let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_text).unwrap_or("").to_owned();
        match names {
            Names::Objects(kinds) => {
                let namespace = self.given("namespace").map(str::to_owned);
                let namespace = namespace.or_else(|| std::env::var("KERMANICH_NAMESPACE").ok());
                let one = match kinds {
                    [k] => Some((*k).to_owned()),
                    _ => self.value().split_once('/').map(|(k, _)| crate::kind(k)),
                };
                if let Ok((_, all)) = list(one, namespace.map(|n| crate::path(&n))).await {
                    let all = all
                        .into_iter()
                        .filter(|l| kinds.is_empty() || kinds.contains(&l.object.kind.as_str()))
                        .map(|l| (l.object.kind, l.object.name, l.namespace))
                        .collect();
                    f = objects(self.value(), all, self.path == "get");
                }
            }
            Names::Namespaces => {
                if let Ok((_, all)) = list(None, None).await {
                    let all: BTreeSet<String> = all.into_iter().map(|l| l.namespace).collect();
                    f.list.extend(all.into_iter().map(|n| (n, String::new())));
                }
            }
            Names::Nodes => {
                if let Ok(ClusterReply::Nodes(all)) = cluster(ClusterRequest::Nodes).await {
                    f.list.extend(all.into_iter().map(|n| (n.name, n.state)));
                }
            }
            Names::Members => {
                if let Ok(ClusterReply::Members(all)) = cluster(ClusterRequest::Members).await {
                    f.list.extend(all.into_iter().map(|m| (m.name, String::new())));
                }
            }
            Names::Targets | Names::Waiting => {
                if let Ok(Reply::Status(v)) = ask(Request::Status, SHORT).await {
                    let of = |k: &str| v.get(k).and_then(Value::as_list).unwrap_or(&[]).to_vec();
                    f.list.extend(match names {
                        Names::Targets => of("sources")
                            .iter()
                            .map(|s| (text(s, "folder"), text(s, "state")))
                            .collect::<Vec<_>>(),
                        _ => of("waits")
                            .iter()
                            .map(|w| (text(w, "id"), format!("{} {}", text(w, "step"), text(w, "object"))))
                            .collect(),
                    });
                }
            }
        }
        f
    }
}
/// Many objects are offered by kind first, as `Service/`.
const MANY: usize = 40;
fn objects(typed: &str, all: Vec<(String, String, String)>, kinds_too: bool) -> Found {
    let mut f = Found { list: vec![], then: "end" };
    let lower = typed.to_lowercase();
    // `service/sh` is understood, so it is also completed, and stays as it was written.
    let write = |kind: &str| match typed.split_once('/') {
        Some((k, _)) if k.eq_ignore_ascii_case(kind) => k.to_owned(),
        _ => kind.to_owned(),
    };
    let fits: Vec<_> =
        all.into_iter().filter(|(k, n, _)| format!("{k}/{n}").to_lowercase().starts_with(&lower)).collect();
    if !typed.contains('/') && (fits.len() > MANY || kinds_too) {
        let kinds: BTreeSet<&String> = fits.iter().map(|o| &o.0).collect();
        if fits.len() > MANY {
            f.list.extend(kinds.into_iter().map(|k| (format!("{k}/"), String::new())));
            f.then = "open";
            return f;
        }
        f.list.extend(kinds.into_iter().map(|k| (k.clone(), "all of them".into())));
    }
    f.list.extend(fits.iter().map(|(k, n, place)| (format!("{}/{n}", write(k)), place.clone())));
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is offered, without asking anybody. `|` is the cursor.
    fn offer(line: &str) -> (Vec<String>, &'static str, Option<Names>) {
        let mut c = book::command();
        c.build();
        let words = split(line).0;
        let p = Place::find(&c, &words);
        let f = p.offline();
        let fit = f.list.into_iter().map(|v| p.before.clone() + &v.0).filter(|v| v.starts_with(&p.typed));
        (fit.collect(), f.then, p.names())
    }

    #[test]
    fn words_as_a_shell_reads_them() {
        let w = |l: &str| split(l).0;
        assert_eq!(w("get "), ["get", ""]);
        assert_eq!(w("a 'b c' \"d \\\" e\" f\\ g"), ["a", "b c", "d \" e", "f g"]);
        assert_eq!(w(""), [""]);
        assert_eq!(w("a '' b"), ["a", "", "b"]);
        assert_eq!(split("get 'Serv"), (vec!["get".into(), "Serv".into()], true));
    }
    #[test]
    fn commands_options_and_values() {
        assert_eq!(offer("pl").0, ["plan"]);
        assert!(offer("node dr").0 == ["drain"] && offer("node power o").0 == ["on"]);
        assert!(!offer("").0.iter().any(|c| c.starts_with("__") || c == "rotate-audit"));
        assert_eq!(offer("logs --fo").0, ["--follow"]);
        // Of the whole program.
        assert_eq!(offer("get --js").0, ["--json"]);
        assert_eq!(offer("claim fr").0, ["freeze"]);
        assert_eq!(offer("check --format s").0, ["sarif"]);
        assert_eq!(offer("check --format=s").0, ["--format=sarif"]);
        assert_eq!(offer("completion f").0, ["fish"]);
        assert_eq!(offer("operate Postgres/shop ro").0, ["rotate"]);
        // An option that was written is not offered again.
        assert!(!offer("claim pause Service/x --for 2h --").0.contains(&"--for".to_owned()));
        // What runs in the copy is not ours.
        assert!(offer("exec Service/shop -- --").0.is_empty());
        assert!(offer("no-such-command x").0.is_empty());
    }
    #[test]
    fn kinds_and_fields_without_an_installation() {
        assert_eq!(offer("explain Postg").0, ["Postgres"]);
        assert_eq!(offer("explain Service.rollo").0, ["Service.rollout"]);
        assert!(
            offer("explain Service.pod.containers.im").0.contains(&"Service.pod.containers.image".to_owned())
        );
        assert!(offer("explain Nothing.x").0.is_empty());
    }
    #[test]
    fn files_and_names_where_they_belong() {
        assert_eq!(offer("plan ").1, "folders");
        assert_eq!(offer("check ").1, "files");
        assert_eq!(offer("get ").1, "end");
        for (line, names) in [
            ("get Ser", Some(Names::Objects(&[]))),
            ("run ", Some(Names::Objects(&["Job"]))),
            ("logs -n /sh", Some(Names::Namespaces)),
            ("logs --namespace=/sh", Some(Names::Namespaces)),
            ("logs -n /shop ", Some(Names::Objects(&[]))),
            ("node drain ", Some(Names::Nodes)),
            ("node add ", None),
            ("node power check ", Some(Names::Nodes)),
            ("approve op-1 ", Some(Names::Waiting)),
            ("sync ", Some(Names::Targets)),
            ("get --", None),
            ("exec Service/shop -- ", None),
        ] {
            assert_eq!(offer(line).2, names, "{line}");
        }
    }
    #[test]
    fn objects_by_kind_when_there_are_many() {
        let one = |k: &str, n: String| (k.to_owned(), n, "/shop".to_owned());
        let few = vec![one("Service", "shop".into()), one("Secret", "shop".into())];
        let names = |f: Found| f.list.into_iter().map(|l| l.0).collect::<Vec<_>>();
        assert_eq!(names(objects("Se", few.clone(), false)), ["Service/shop", "Secret/shop"]);
        assert_eq!(names(objects("service/", few.clone(), false)), ["service/shop"]);
        assert_eq!(names(objects("Serv", few, true)), ["Service", "Service/shop"]);
        let many: Vec<_> = (0..50).map(|n| one("Service", format!("s{n}"))).collect();
        let f = objects("", many.clone(), false);
        assert_eq!((names(f), objects("", many.clone(), true).then), (vec!["Service/".to_owned()], "open"));
        assert_eq!(names(objects("Service/s4", many, false)).len(), 11);
    }
}
