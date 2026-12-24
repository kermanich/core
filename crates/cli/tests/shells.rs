//! The completion as the shells on this machine run it, and the man pages as a reader of man pages sees them.
//! A shell that is not here is left out, and the test says so. `KERMANICH_TEST_SHELLS="bash zsh"`: these have to be here.
use std::{
    fs,
    path::PathBuf,
    process::{Command, Stdio},
};

const PROGRAM: &str = env!("CARGO_BIN_EXE_kermanich");

fn has(program: &str) -> bool {
    let there =
        Command::new("sh").args(["-c", &format!("command -v {program}")]).stdout(Stdio::null()).status();
    let there = there.is_ok_and(|s| s.success());
    if !there {
        let needed = std::env::var("KERMANICH_TEST_SHELLS").unwrap_or_default();
        assert!(!needed.split_whitespace().any(|n| n == program), "{program} is not here, and has to be");
        eprintln!("{program} is not on this machine: not tested");
    }
    there
}
fn place(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("kerm-shells-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(p.join("targets/dev")).unwrap();
    p
}
/// Runs a script with the program as `kermanich`, and nothing of whoever runs the test.
fn shell(name: &str, args: &[&str], script: &str) -> String {
    let dir = place(name);
    std::os::unix::fs::symlink(PROGRAM, dir.join("kermanich")).unwrap();
    let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
    let mut c = Command::new(args[0]);
    c.args(&args[1..]).arg(script).current_dir(&dir).stdin(Stdio::null());
    c.env("PATH", path).env("HOME", &dir).env("ZDOTDIR", &dir).env("TERM", "dumb");
    for k in ["KERMANICH_RUN", "KERMANICH_REMOTE", "KERMANICH_NAMESPACE", "KERMANICH_TYPES"] {
        c.env_remove(k);
    }
    let o = c.output().unwrap();
    let _ = fs::remove_dir_all(&dir);
    String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr)
}

#[test]
fn bash_completes() {
    if !has("bash") {
        return;
    }
    // What bash itself does before it calls the function.
    let ask = r#"
eval "$(kermanich completion bash)"
complete -p kermanich
tab() { COMP_LINE=$1 COMP_POINT=${#1}; _kermanich kermanich; printf '[%s]' "${COMPREPLY[@]}"; echo; }
tab 'kermanich pl'
tab 'kermanich node dr'
tab 'kermanich check --format=s'
tab 'kermanich explain Service.rollo'
tab 'kermanich explain "Service.rollo'
tab 'kermanich plan '
"#;
    let out = shell("bash", &["bash", "--noprofile", "--norc", "-c"], ask);
    let l: Vec<&str> = out.lines().collect();
    assert!(l[0].contains("-F _kermanich kermanich"), "{out}");
    // Behind `=` bash wants only the rest of the word.
    assert_eq!(
        l[1..6],
        ["[plan ]", "[drain ]", "[sarif ]", "[Service.rollout ]", "[Service.rollout ]"],
        "{out}"
    );
    // Nothing from us: bash offers folders itself.
    assert_eq!(l[6], "[]", "{out}");
}

#[test]
fn zsh_completes() {
    if !has("zsh") {
        return;
    }
    // A terminal of its own, because zsh completes nowhere else.
    let ask = r#"
zmodload zsh/zpty
zpty z zsh -f -i
send() { zpty -w -n z "$1"; }
send $'PS1=; unsetopt beep; autoload -Uz compinit; compinit -u -D\n'
send $'source <(kermanich completion zsh); show() { print -r -- "GOT:$BUFFER:"; zle kill-whole-line }; zle -N show; bindkey "^X" show; print READY$((1+1))\n'
zpty -r -m z out '*READY2*'
for t in 'kermanich pl' 'kermanich node dr' 'kermanich check --format=s' 'kermanich explain Service.rollo' 'kermanich plan targ'; do
    send "$t"$'\t\x18'
    zpty -r -m z out '*GOT:*:*'
    print -r -- "${${out##*GOT:}%%:*}|"
done
zpty -d z
"#;
    let out = shell("zsh", &["zsh", "-f", "-c"], ask);
    let l: Vec<&str> = out.lines().collect();
    let want = [
        "kermanich plan |",
        "kermanich node drain |",
        "kermanich check --format=sarif |",
        "kermanich explain Service.rollout |",
        "kermanich plan targets/|",
    ];
    assert_eq!(l, want, "{out}");
}

#[test]
fn fish_completes() {
    if !has("fish") {
        return;
    }
    let ask = "kermanich completion fish | source; complete -C 'kermanich pl'; complete -C 'kermanich node dr'; complete -C 'kermanich explain Service.rollo'";
    let out = shell("fish", &["fish", "--no-config", "-c"], ask);
    for want in ["plan\t", "drain\t", "Service.rollout"] {
        assert!(out.contains(want), "{out}");
    }
}

#[test]
fn powershell_completes() {
    if !has("pwsh") {
        return;
    }
    let ask = "kermanich completion powershell | Out-String | Invoke-Expression; foreach ($l in 'kermanich pl', 'kermanich node dr', 'kermanich node drain ') { (TabExpansion2 $l $l.Length).CompletionMatches.CompletionText }";
    let out = shell("pwsh", &["pwsh", "-NoProfile", "-Command"], ask);
    assert!(out.contains("plan") && out.contains("drain"), "{out}");
}

#[test]
fn the_same_text_every_time() {
    let run = |args: &[&str]| Command::new(PROGRAM).args(args).output().unwrap();
    for s in ["bash", "zsh", "fish", "powershell"] {
        let (a, b) = (run(&["completion", s]), run(&["completion", s]));
        assert!(a.status.success() && !a.stdout.is_empty() && a.stdout == b.stdout, "{s}");
    }
    let (a, b) = (place("man-a"), place("man-b"));
    for d in [&a, &b] {
        assert!(run(&["man", d.to_str().unwrap()]).status.success());
    }
    let mut pages = 0;
    for e in fs::read_dir(&a).unwrap().map(|e| e.unwrap()).filter(|e| e.file_name() != "targets") {
        let text = fs::read(e.path()).unwrap();
        assert_eq!(text, fs::read(b.join(e.file_name())).unwrap());
        // Nothing of the machine that made them.
        assert!(!String::from_utf8(text).unwrap().contains(a.to_str().unwrap()));
        pages += 1;
        if has("mandoc") {
            let o =
                Command::new("mandoc").args(["-T", "lint", "-W", "warning"]).arg(e.path()).output().unwrap();
            let said = String::from_utf8_lossy(&o.stdout).into_owned();
            // There is no date on purpose: two builds of one release are the same.
            let bad: Vec<&str> = said.lines().filter(|l| !l.contains("missing date")).collect();
            assert!(bad.is_empty(), "{}", bad.join("\n"));
        }
    }
    assert!(pages > 90, "{pages}");
    let _ = (fs::remove_dir_all(a), fs::remove_dir_all(b));
}
