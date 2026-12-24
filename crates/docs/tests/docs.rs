//! The docs as they lie in `core/docs`. After a change of the code: `KERM_DOCS=write cargo test --workspace docs_`
use kermanich_docs::{check, folder, keep, kinds, site::Site};
use std::{collections::BTreeSet, fmt::Write};

fn site() -> Site {
    Site::load(&folder()).unwrap_or_else(|l| panic!("{}", l.join("\n")))
}
#[test]
fn docs_have_no_mistakes() {
    let bad = check::all(&site());
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
#[test]
fn docs_of_every_kind_are_those_of_the_code() {
    let mut bad = vec![];
    let mut list = String::new();
    for d in kinds::all() {
        let kind = d.kind();
        let example =
            std::fs::read_to_string(folder().join(format!("reference/kinds/examples/{kind}.yaml"))).ok();
        if example.is_none() {
            bad.push(format!("write an example: docs/reference/kinds/examples/{kind}.yaml"));
        }
        bad.extend(keep(&format!("reference/kinds/{kind}.md"), &kinds::page(d, example.as_deref())).err());
        let _ = writeln!(list, "  - [{kind}](reference/kinds/{kind}.md)");
    }
    let summary = std::fs::read_to_string(folder().join("SUMMARY.md")).unwrap();
    bad.extend(list.lines().filter(|l| !summary.contains(l.trim())).map(|l| format!("SUMMARY.md needs {l}")));
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
/// Whoever adds a field says what it is for: `about` in `sdk/crates/types/definitions`.
#[test]
fn docs_say_something_about_every_field() {
    let (mut rows, mut empty) = (0, vec![]);
    for d in kinds::all() {
        for l in kinds::page(d, None).lines().filter(|l| l.starts_with("| `")) {
            rows += 1;
            let last = l.trim_end().trim_end_matches('|').rsplit(" |").next().unwrap_or_default();
            if last.trim().is_empty() {
                let field = l.split('`').nth(1).unwrap_or_default();
                empty.push(format!("{}: {field}", d.kind()));
            }
        }
    }
    assert!(rows > 300, "{rows}");
    assert!(empty.is_empty(), "these fields need an `about` in sdk/crates/types/definitions: {empty:#?}");
}
/// A guide that the machines never run is no guide.
#[test]
fn docs_with_commands_are_run_by_the_end_to_end_test() {
    let run = std::fs::read_to_string(folder().join("../e2e/docs/run.sh")).unwrap().replace("\\\n", "");
    let list = run.lines().find(|l| l.starts_with("ALL=")).expect("the list of pages");
    let with = site().pages.into_iter().filter(|(_, p)| !p.steps.is_empty());
    // These need more than that script has: a class of databases that is not open yet, and a machine outside.
    let others = [("operate/backup-server.md", "postgres/e2e/two-machines/run.sh")];
    let elsewhere = |f: &str| others.iter().any(|o| o.0 == f);
    let bad: Vec<String> =
        with.map(|p| p.0).filter(|f| !list.contains(f.as_str()) && !elsewhere(f)).collect();
    assert!(bad.is_empty(), "e2e/docs/run.sh does not run {bad:?}");
}
/// A line `---` in a hidden step ends its commands, also in the middle of a file that it writes.
/// Whoever types a command has read before whether anybody did it, and where.
#[test]
fn docs_say_at_the_top_whether_somebody_did_it() {
    let s = site();
    let d = std::env::temp_dir().join(format!("kermanich-docs-top-{}", std::process::id()));
    s.write(&d, "next", &["next".into()]).unwrap();
    for (file, p) in
        s.pages.iter().filter(|(_, p)| !p.skipped.is_empty() || p.steps.iter().any(|s| !s.hidden))
    {
        let html = std::fs::read_to_string(d.join("next").join(file.replace(".md", ".html"))).unwrap();
        let top = html.find("class=\"tested").unwrap_or_else(|| panic!("{file} does not say it"));
        assert!(html.find("<pre").is_none_or(|c| top < c), "{file} says it below its first command");
        assert!(!p.lead.is_empty(), "{file}");
    }
    std::fs::remove_dir_all(d).unwrap();
}
#[test]
fn docs_have_commands_that_a_shell_can_read() {
    use kermanich_docs::page::{Do, blanks};
    let mut bad = vec![];
    for (name, p) in site().pages {
        for s in &p.steps {
            let Do::Run(c) = &s.what else { continue };
            let mut c = c.clone();
            for (a, b) in blanks(&c).into_iter().rev() {
                c.replace_range(a..b, "x");
            }
            let o = std::process::Command::new("bash").args(["-n", "-c", &c]).output().unwrap();
            let e = String::from_utf8_lossy(&o.stderr);
            // An open here-document is only a warning.
            if !e.is_empty() || !o.status.success() {
                bad.push(format!("{name}:{}: {}", s.line, e.trim()));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
/// Text on its background, as `style.css` uses them.
#[test]
fn colours_can_be_read() {
    let css = include_str!("../src/style.css");
    let c = |n: &str| {
        let at = css.find(&format!("--{n}:#")).unwrap_or_else(|| panic!("{n}")) + n.len() + 3;
        &css[at..at + 7]
    };
    for (text, on) in [
        ("ink", "white"),
        ("ink", "water"),
        ("ink", "buff"),
        ("ink", "pale"),
        ("mag", "white"),
        ("mag", "water"),
        ("mag", "pale"),
        ("soft", "white"),
        ("soft", "pale"),
        ("light", "ink"),
        ("white", "ink"),
        ("buff", "ink"),
    ] {
        let n = check::contrast(c(text), c(on));
        assert!(n >= 4.5, "{text} on {on}: {n:.1}");
    }
    assert!(check::contrast("#777777", "#ffffff") < 4.5, "the check can see one");
}
#[test]
fn the_checks_see_mistakes() {
    let d = std::env::temp_dir().join(format!("kerm-docs-{}", std::process::id()));
    std::fs::create_dir_all(d.join("a")).unwrap();
    std::fs::write(d.join("SUMMARY.md"), "- [A](a/x.md)\n").unwrap();
    std::fs::write(
        d.join("a/x.md"),
        "# A\n\nLead, [gone](../b.md), [no such](#x).\n\n```sh m1\nping 10.1.2.3 <who>\n```\n\n```yaml\nkind: Service\nname: a\nspec: {copys: 1}\n```\n",
    )
    .unwrap();
    let s = Site::load(&d).unwrap_or_else(|l| panic!("{l:?}"));
    let bad = check::all(&s).join("\n");
    for w in ["leads nowhere", "no heading `x`", "<who>", "10.1.2.3 may belong", "copys", "pod"] {
        assert!(bad.contains(w), "{w}: {bad}");
    }
    s.write(&d.join("out"), "next", &["next".into()]).unwrap();
    let html = std::fs::read_to_string(d.join("out/next/a/x.html")).unwrap();
    assert!(
        html.contains("lang=\"en\"")
            && html.contains("href=\"../style.css\"")
            && html.contains("has not done it yet")
    );
    std::fs::write(d.join("a/lost.md"), "# B\n\nLead.\n").unwrap();
    assert!(Site::load(&d).err().unwrap()[0].contains("nobody finds it"));
    std::fs::remove_dir_all(&d).unwrap();
}

/// Files of the other repositories, which lie beside this one. `None`: they are not here.
fn beside(file: &str) -> Option<String> {
    let t = std::fs::read_to_string(folder().join("../..").join(file)).ok();
    if t.is_none() {
        eprintln!("NOT CHECKED: {file} is not here");
    }
    t
}
#[test]
fn docs_name_what_happens_as_the_disk_for_volumes_fills_up() {
    let Some(code) = beside("sdk/crates/proto/src/disk.rs") else { return };
    let page = std::fs::read_to_string(folder().join("alerts/volumes-full.md")).unwrap();
    for (from, text) in [
        ("CROWDED", "the room of deleted files"),
        ("NEARLY_FULL", "test environments that nobody has"),
        ("FULL", "the test environment that somebody took first"),
        ("CLOSED", "no new volumes"),
    ] {
        let at = code.split(&format!("pub const {from}: u8 = ")).nth(1).and_then(|t| t.split(';').next());
        let line = format!("- from {} %: {text}", at.expect("a number"));
        assert!(page.contains(&line), "alerts/volumes-full.md does not say `{line}`");
    }
}
#[test]
fn docs_name_the_ports_of_the_code() {
    let page = std::fs::read_to_string(folder().join("reference/ports.md")).unwrap();
    for (file, code, text) in [
        ("node/crates/node/src/tunnel.rs", "PORT: u16 = 14600;", "| 14600/udp |"),
        ("sdk/crates/proto/src/join.rs", "CORE_PORT: u16 = 14610;", "| 14610/tcp |"),
        ("sdk/crates/proto/src/join.rs", "MEMBER_PORT: u16 = 14611;", "| 14611/tcp |"),
        ("core/crates/setup/src/member.rs", "{address}:8201", "| 8201/tcp |"),
        ("node/crates/node/src/neighbours.rs", "PORT: u16 = 14620;", "Port 14620/tcp"),
        ("node/crates/node/src/bgp.rs", "BFD: u16 = 3784;", "| 3784/udp |"),
        ("ui/crates/ui/src/config.rs", "[127, 0, 0, 1], 7600", "`127.0.0.1:7600`"),
        (
            "node/crates/node/src/net.rs",
            "COPIES: &str = \"100.64.0.0/11\"",
            "| 100.64.0.0/11 | Copies of programs",
        ),
        ("node/crates/node/src/net.rs", "SERVICES: &str = \"100.112.0.0/14\"", "| 100.112.0.0/14 | Services"),
        (
            "node/crates/node/src/net.rs",
            "LASTING: &str = \"100.104.0.0/13\"",
            "| 100.104.0.0/13 | Copies of a",
        ),
    ] {
        let Some(t) = beside(file) else { continue };
        assert!(
            t.contains(code),
            "{file} does not say `{code}` any more. Correct reference/ports.md and this test"
        );
        assert!(page.contains(text), "reference/ports.md does not say `{text}`");
    }
}
/// The names that the programs know (`kermanich_file::known`), and those that the page has.
#[test]
fn docs_name_all_settings() {
    use kermanich_file::known::{self, MILD, STRICT};
    let page = std::fs::read_to_string(folder().join("reference/settings.md")).unwrap();
    let part = |file: &str| page.split("\n## ").find(|p| p.starts_with(&format!("/etc/kermanich/{file}")));
    for (file, names) in MILD.iter().chain(&STRICT) {
        let part = part(file).unwrap_or_else(|| panic!("reference/settings.md has no {file}"));
        for n in names.iter().filter(|n| **n != "github.testAddress") {
            let word = n.split('.').rfind(|w| *w != "*").unwrap();
            assert!(part.contains(word), "{file}: reference/settings.md does not name `{n}`");
        }
    }
    let part = part("node.yaml").unwrap();
    let named: BTreeSet<&str> =
        part.lines().filter_map(|l| l.strip_prefix("| `")?.split_once('`')).map(|x| x.0).collect();
    let read: BTreeSet<&str> = known::NODE.iter().filter_map(|n| n.split('.').next()).collect();
    assert_eq!(named, read, "left: reference/settings.md, right: the agent");
    let example = kermanich_docs::example("reference/settings.md", "/etc/kermanich/node.yaml");
    for l in example.lines().filter_map(|l| l.split_once(':')) {
        assert!(read.contains(l.0), "the example has `{}`", l.0);
    }
    // A name that is allowed and that nobody reads would be a promise without anything behind it.
    let readers: [(&str, &[&str]); 7] = [
        ("node.yaml", &["node/crates/node/src/settings.rs"]),
        // Its `commits` are read as the entries of sources.yaml are.
        ("ui.yaml", &["ui/crates/ui/src/config.rs", "core/crates/gitsync/src/trust.rs"]),
        ("backup.yaml", &["core/crates/backup/src/lib.rs"]),
        ("sources.yaml", &["core/crates/gitsync/src/trust.rs"]),
        ("state.yaml", &["core/crates/gitsync/src/state.rs", "core/crates/server/src/github.rs"]),
        ("audit.yaml", &["core/crates/control/src/archive.rs"]),
        ("accounts.yaml", &["aws/crates/broker/src/lib.rs"]),
    ];
    for (file, names) in MILD.iter().chain(&STRICT) {
        let from = readers.iter().find(|r| r.0 == *file).unwrap_or_else(|| panic!("who reads {file}?")).1;
        let Some(code) = from.iter().map(|f| beside(f)).collect::<Option<Vec<_>>>() else { continue };
        let code: String = code.iter().map(|c| c.split("#[cfg(test)]\nmod ").next().unwrap()).collect();
        for n in *names {
            let word = n.split('.').rfind(|w| *w != "*").unwrap();
            assert!(code.contains(&format!("\"{word}\"")), "{file}: nobody reads `{n}`");
        }
    }
}
