//! The reference of all commands, made from what `clap` knows, and a look at every command in the docs.
use crate::{Cli, book};
use clap::{Arg, Command, Parser};
use kermanich_docs::{cell, folder, keep, site::Site};
use std::fmt::Write;

fn sentence(t: Option<&clap::builder::StyledStr>) -> String {
    let t = t.map(ToString::to_string).unwrap_or_default();
    let t = t.trim();
    if t.is_empty() || t.ends_with(['.', '?', ':']) { cell(t) } else { cell(t) + "." }
}
fn help(c: &Command) -> String {
    sentence(c.get_long_about().or(c.get_about()))
}
/// `--zone <ZONE>`, `[NAMESPACE]`
fn form(a: &Arg) -> String {
    let takes = a.get_action().takes_values();
    let name = a
        .get_value_names()
        .and_then(|n| n.first())
        .map_or(a.get_id().as_str().to_uppercase(), ToString::to_string);
    let long = a.get_long().map(|l| format!("--{l}"));
    let short = a.get_short().map(|s| format!("-{s}"));
    let flag: Vec<String> = short.into_iter().chain(long).collect();
    match (flag.is_empty(), takes) {
        (true, _) if a.is_required_set() => format!("<{name}>"),
        (true, _) => format!("[{name}]"),
        (_, true) => format!("{} <{name}>", flag.join(", ")),
        _ => flag.join(", "),
    }
}
fn globals(c: &Command) -> Vec<clap::Id> {
    c.get_arguments().filter(|a| a.is_global_set()).map(|a| a.get_id().clone()).collect()
}
/// `above`: options of the commands above, which count for this one too and stand there.
fn page(c: &mut Command, path: &str, above: &[clap::Id], o: &mut String) {
    let own: Vec<&Arg> = c
        .get_arguments()
        .filter(|a| !a.is_hide_set() && !above.contains(a.get_id()) && a.get_id() != "help")
        .collect();
    let usage: Vec<String> =
        own.iter().filter(|a| a.is_required_set() || a.is_positional()).map(|a| form(a)).collect();
    let more = if own.iter().any(|a| !a.is_required_set() && !a.is_positional()) { " [options]" } else { "" };
    if !c.has_subcommands() || !own.is_empty() {
        let _ = write!(
            o,
            "\n```text\n{path}{}{more}\n```\n",
            usage.iter().fold(String::new(), |t, u| t + " " + u)
        );
    }
    if !own.is_empty() {
        o.push_str("\n| Option | Default | Meaning |\n|---|---|---|\n");
        for a in &own {
            let default: Vec<_> =
                a.get_default_values().iter().map(|d| format!("`{}`", d.to_string_lossy())).collect();
            let default = match a.is_required_set() {
                true => "**required**".to_owned(),
                false if !a.get_action().takes_values() => String::new(),
                false => default.join(", "),
            };
            let values =
                match a.get_value_parser().possible_values().filter(|_| a.get_action().takes_values()) {
                    Some(v) => format!(
                        " One of {}.",
                        v.map(|v| format!("`{}`", v.get_name())).collect::<Vec<_>>().join(", ")
                    ),
                    None => String::new(),
                };
            let env =
                a.get_env().map_or(String::new(), |e| format!(" Or the variable `{}`.", e.to_string_lossy()));
            let about = sentence(a.get_long_help().or(a.get_help()));
            let _ = writeln!(o, "| {} | {default} | {about}{values}{env} |", cell(&format!("`{}`", form(a))));
        }
    }
    if let Some(e) = c.get_after_help().map(ToString::to_string) {
        let lines: Vec<&str> = e.lines().skip(1).map(str::trim).collect();
        let _ = write!(o, "\n```text\n{}\n```\n", lines.join("\n"));
    }
    let global = globals(c);
    for s in c.get_subcommands_mut().filter(|s| !s.is_hide_set() && s.get_name() != "help") {
        let path = format!("{path} {}", s.get_name());
        let _ = write!(o, "\n### {path}\n\n{}\n", help(s));
        page(s, &path, &global, o);
    }
}
fn all() -> String {
    let mut o = "# Commands\n\nEvery command of `kermanich`, which is also installed as `kerm`. This page is made from the program \
        itself, and `kermanich help <command>` shows the same.\n\n\
        With `--json` every command prints data instead of text. Errors go to standard error, also as JSON. \
        What the numbers mean with which a command ends: [Exit codes](exit-codes.md).\n\n| Command | What it does |\n|---|---|\n"
        .to_owned();
    let mut c = book::command();
    c.build();
    let (mut below, global) = (String::new(), globals(&c));
    for s in c.get_subcommands_mut().filter(|s| !s.is_hide_set() && s.get_name() != "help") {
        let name = s.get_name().to_owned();
        let _ = writeln!(o, "| [{name}](#kermanich-{name}) | {} |", sentence(s.get_about()));
        let _ = write!(below, "\n## kermanich {name}\n\n{}\n", help(s));
        page(s, &format!("kermanich {name}"), &global, &mut below);
    }
    o + &below
}

/// The words of a shell line, as far as the docs need it. One list for each command.
fn words(t: &str) -> Vec<Vec<String>> {
    let (mut all, mut word, mut quote, mut open) = (vec![vec![]], String::new(), None, false);
    let mut chars = t.replace("\\\n", " ").chars().collect::<Vec<_>>().into_iter().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => word.push(c),
            (None, '\'' | '"') => (quote, open) = (Some(c), true),
            // A blank such as <token> is one word.
            (None, '<') if chars.peek().is_some_and(char::is_ascii_lowercase) => {
                chars.by_ref().take_while(|c| *c != '>').for_each(drop);
                word.push_str("192.0.2.1");
            }
            (None, ' ' | '\n' | '|' | ';' | '&' | '(' | ')' | '<' | '>') => {
                if !word.is_empty() || open {
                    all.last_mut().unwrap().push(std::mem::take(&mut word));
                }
                open = false;
                if c != ' ' {
                    all.push(vec![]);
                }
            }
            (None, c) => word.push(c),
        }
    }
    all.last_mut().unwrap().push(word);
    all.into_iter().map(|w| w.into_iter().filter(|w| !w.is_empty()).collect()).collect()
}
/// What is wrong with the commands of kermanich in these lines.
fn wrong(t: &str, whole: bool) -> Vec<String> {
    use clap::error::ErrorKind::{DisplayHelpOnMissingArgumentOrSubcommand as Bare, MissingRequiredArgument};
    let mut bad = vec![];
    for w in words(t) {
        let ours = |w: &str| ["kermanich", "kerm"].contains(&w.rsplit('/').next().unwrap_or(w));
        // `sudo -u kermanich` names a user, not the program.
        let from = if w.starts_with(&["sudo".into(), "-u".into()]) { 3 } else { 0 };
        let first = w.iter().skip(from).position(|w| ours(w)).map(|at| at + from);
        let Some(at) = first.filter(|at| *at == 0 || w[0] == "sudo") else {
            continue;
        };
        if let Err(e) = Cli::try_parse_from(&w[at..])
            && e.use_stderr()
            && (whole || ![Bare, MissingRequiredArgument].contains(&e.kind()))
        {
            bad.push(format!("`{}`: {}", w.join(" "), e.to_string().lines().next().unwrap_or_default()));
        }
    }
    bad
}

#[test]
fn docs_of_the_commands_are_those_of_the_program() {
    keep("reference/commands.md", &all()).unwrap_or_else(|e| panic!("{e}"));
}
#[test]
fn docs_name_only_commands_that_exist() {
    let s = Site::load(&folder()).unwrap_or_else(|l| panic!("{}", l.join("\n")));
    let mut bad = vec![];
    for (f, p) in &s.pages {
        for (l, t) in &p.commands {
            bad.extend(wrong(t, true).into_iter().map(|e| format!("{f}:{l}: {e}")));
        }
        // In the text a command may stand without the words that it needs, but not with wrong ones.
        for (l, t) in p.inline.iter().filter(|t| t.1 != "kermanich help <command>") {
            bad.extend(wrong(t, false).into_iter().map(|e| format!("{f}:{l}: {e}")));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
#[test]
fn a_wrong_command_is_seen() {
    assert!(
        wrong(
            "kermanich node list | grep x\nsudo kerm status; echo kermanich; sudo -u kermanich kerm status",
            true
        )
        .is_empty()
    );
    assert!(wrong("/root/k/kermanich setup --from /x \\\n  --address <a1>", true).is_empty());
    for t in ["kermanich nodes", "a && kermanich node lst", "sudo kermanich setup --adress <a1>"] {
        assert_eq!(wrong(t, false).len(), 1, "{t}");
    }
}
/// Each example is read by the same function as the real file.
#[test]
fn docs_of_the_setting_files_can_be_read() {
    use kermanich_file::{Read, load::load};
    let of = |h: &str| kermanich_docs::example("reference/settings.md", h).into_bytes();
    let sources =
        kermanich_gitsync::trust::read_sources("sources.yaml", &of("/etc/kermanich/sources.yaml")).unwrap();
    assert_eq!(sources.len(), 2);
    let state =
        kermanich_gitsync::state::read_config("state.yaml", &of("/etc/kermanich/state.yaml")).unwrap();
    assert!(state.state.is_some() && state.commits.len() == 1);
    let object = |name: &str| format!("kind: Volume\nname: {name}\nspec: {{size: 1Gi}}\n").into_bytes();
    let all = std::collections::BTreeMap::from([
        ("t/target.yaml".to_owned(), of("target.yaml")),
        ("t/a.yaml".into(), object("a")),
        ("t/payments/namespace.yaml".into(), of("namespace.yaml")),
        ("t/payments/b.yaml".into(), object("b")),
        ("packages/web/c.yaml".into(), object("c")),
        ("packages/web/package.yaml".into(), of("package.yaml")),
    ]);
    match load("t", &mut |_| Ok(all.clone())) {
        Read::Complete(l) => assert_eq!((l.objects.len(), l.namespaces.len()), (3, 1)),
        Read::Broken(e) => panic!("{e:?}"),
        Read::Unreadable(e) => panic!("{e}"),
    }
}
/// The files of the page about packages, as the core reads them: what a target writes counts.
#[test]
fn docs_of_packages_do_what_they_say() {
    use kermanich_docs::page::Do;
    use kermanich_file::{Read, load::load};
    let s = Site::load(&folder()).unwrap_or_else(|l| panic!("{}", l.join("\n")));
    let page = &s.pages.iter().find(|p| p.0 == "develop/packages.md").unwrap().1;
    let files: std::collections::BTreeMap<_, _> = page
        .steps
        .iter()
        .filter_map(|s| match &s.what {
            Do::Write { path, text } => {
                Some((path.strip_prefix("/root/toys/")?.to_owned(), text.clone().into_bytes()))
            }
            Do::Run(_) => None,
        })
        .collect();
    let of = |target: &str| match load(target, &mut |_| Ok(files.clone())) {
        Read::Complete(l) => l.objects,
        r => panic!("{r:?}"),
    };
    for t in ["targets/test", "targets/live"] {
        let c = kermanich_control::check::target(t, &mut |_| Ok(files.clone()));
        assert!(c.problems.is_empty(), "{t}: {:#?}", c.problems);
    }
    let get = |all: &[kermanich_file::load::Desired], kind: &str, path: &str| {
        let o = all.iter().find(|o| o.kind == kind)?;
        o.spec.get(path).and_then(|v| v.to_json().ok()).map(|v| v.to_string())
    };
    let (test, live) = (of("targets/test"), of("targets/live"));
    assert_eq!((test.len(), live.len()), (3, 2));
    assert_eq!(get(&test, "Route", "hosts").unwrap(), r#"["toys.test.example.com"]"#);
    assert_eq!(get(&test, "Service", "copies").unwrap(), "1");
    assert_eq!(get(&live, "Route", "hosts").unwrap(), r#"["toys.example.com"]"#);
    assert_eq!(get(&live, "Service", "copies").unwrap(), "3");
    let set = r#"{"CURRENCY":"EUR","SHOP_URL":"http://toys.example.com/"}"#;
    assert_eq!(get(&live, "Service", "pod.containers.main.env").unwrap(), set);
}
