//! Carries a guide out: each block of commands on its machine, in the order of the page, and compares what is
//! printed with what the page says.
//!
//! How a machine is reached is a command that takes a script on its input, with `{}` for the machine:
//! `limactl shell --workdir / {} -- sudo bash -s`. An empty one runs the script here.
use crate::page::{Do, Page, Step, blanks};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    thread::{JoinHandle, spawn},
    time::{Duration, Instant},
};

#[derive(Clone)]
pub struct Machines {
    pub via: String,
    /// `m1` on the page, and its real name.
    pub names: BTreeMap<String, String>,
}
#[derive(Debug, Default)]
pub struct Report {
    pub good: usize,
    /// Line, what was to happen, and what did.
    pub bad: Vec<(usize, String)>,
    pub seconds: u64,
}

/// Runs all steps, and stops at the first that goes wrong, because the next ones build on it. `given` fills the
/// blanks that nothing on the page prints, such as `<image>`.
pub fn run(p: &Page, m: &Machines, mut given: BTreeMap<String, String>, say: &mut dyn FnMut(&str)) -> Report {
    let begin = Instant::now();
    let mut r = Report::default();
    let mut folders: BTreeMap<String, String> = BTreeMap::new();
    let mut aside: Aside = BTreeMap::new();
    let heard = Heard::default();
    for s in &p.steps {
        ended(&mut aside, Some(&s.machine), &mut given, &mut r, say);
        if !r.bad.is_empty() {
            break;
        }
        let first = match &s.what {
            Do::Run(c) => c.lines().next().unwrap_or_default(),
            Do::Write { path, .. } => path,
        };
        say(&format!("line {:<4} {:<4} {first}", s.line, s.machine));
        let t = Instant::now();
        listen(s, &aside, &heard, &mut given);
        let folder = folders.entry(s.machine.clone()).or_insert_with(|| "/root".into());
        if s.meanwhile {
            let at = s.machine.clone();
            let (s, m, given, mut folder) = (s.clone(), m.clone(), given.clone(), folder.clone());
            let (line, heard) = (s.line, heard.clone());
            let go = move || step(&s, &m, &given, &mut folder, &|l| hear(&s, l, &heard));
            aside.insert(at, (line, spawn(go)));
            continue;
        }
        match step(s, m, &given, folder, &|_| {}) {
            Ok(found) => {
                r.good += 1;
                given.extend(found);
            }
            Err(e) => {
                say(&format!("FAILED after {} s: {e}", t.elapsed().as_secs()));
                r.bad.push((s.line, e));
                break;
            }
        }
    }
    ended(&mut aside, None, &mut given, &mut r, say);
    r.seconds = begin.elapsed().as_secs();
    r
}
/// Words that a step has shown which still goes on, such as the code of a machine that waits for a person.
type Heard = Arc<Mutex<BTreeMap<String, String>>>;
fn hear(s: &Step, l: &str, heard: &Heard) {
    let l = plain(l);
    for want in s.out.iter().flat_map(|o| o.lines()).map(plain).filter(|w| !blanks(w).is_empty()) {
        let mut g = BTreeMap::new();
        if line(&want, &l, &mut g) {
            heard.lock().expect("nobody breaks with it").extend(g);
        }
    }
}
/// Waits until the steps beside this one have shown the words that it needs.
fn listen(s: &Step, aside: &Aside, heard: &Heard, given: &mut BTreeMap<String, String>) {
    let text = match &s.what {
        Do::Run(c) => c.clone(),
        Do::Write { path, text } => format!("{path}{text}"),
    };
    let need: Vec<&str> = blanks(&text).into_iter().map(|(a, b)| &text[a + 1..b - 1]).collect();
    let end = Instant::now() + Duration::from_secs(900);
    while need.iter().any(|n| !given.contains_key(*n)) {
        let ended = aside.values().all(|a| a.1.is_finished()) || Instant::now() > end;
        let heard = heard.lock().expect("nobody breaks with it").clone();
        given.extend(heard.into_iter().filter(|(k, _)| need.contains(&k.as_str())));
        if ended {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}
/// What goes on beside the others, by machine, with its line.
type Aside = BTreeMap<String, (usize, JoinHandle<Done>)>;
/// Waits for the steps that go on beside the others: for the one of this machine, or for all.
fn ended(
    aside: &mut Aside,
    of: Option<&str>,
    given: &mut BTreeMap<String, String>,
    r: &mut Report,
    say: &mut dyn FnMut(&str),
) {
    while let Some(m) = aside.keys().find(|m| of.is_none_or(|o| o == *m)).cloned() {
        let (line, t) = aside.remove(&m).expect("just seen");
        let found =
            t.join().unwrap_or_else(|_| Err("the program of the test broke".into())).and_then(|found| {
                // Such as the key of a machine, which has to be the same on two screens.
                match found.iter().find(|(k, v)| given.get(*k).is_some_and(|g| g != *v)) {
                    Some((k, v)) => Err(format!("<{k}> is {v} here, and {} elsewhere", given[k])),
                    None => Ok(found),
                }
            });
        match found {
            Ok(found) => {
                r.good += 1;
                given.extend(found);
            }
            Err(e) => {
                say(&format!("FAILED, line {line} on {m}: {e}"));
                r.bad.push((line, e));
            }
        }
    }
}
/// The words that stood in the blanks of its output.
type Done = Result<BTreeMap<String, String>, String>;
fn step(
    s: &Step,
    m: &Machines,
    given: &BTreeMap<String, String>,
    folder: &mut String,
    hear: &dyn Fn(&str),
) -> Done {
    let run = match &s.what {
        Do::Run(c) => fill(c, given)?,
        Do::Write { path, text } => {
            let (path, text) = (fill(path, given)?, fill(text, given)?);
            format!(
                "mkdir -p \"$(dirname '{path}')\"\ncat > '{path}' <<'END OF THE FILE'\n{text}END OF THE FILE"
            )
        }
    };
    let end = Instant::now() + s.until.unwrap_or_default();
    loop {
        let done = script(m, &s.machine, folder, &run, hear);
        let e = match done.and_then(|(code, out)| check(s, code, &out, given)) {
            Ok(found) => return Ok(found),
            Err(e) => e,
        };
        if Instant::now() >= end {
            return Err(e);
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}
fn check(s: &Step, code: i32, out: &str, given: &BTreeMap<String, String>) -> Done {
    if code != s.code {
        return Err(format!("exit code {code} and not {}\n{out}", s.code));
    }
    let Some(want) = &s.out else { return Ok(BTreeMap::new()) };
    compare(want, out, given)
        .ok_or_else(|| format!("it printed something else.\n--- page\n{want}\n--- machine\n{out}"))
}
/// Exit code, and all that it printed. `folder` is where the block before ended, as in one shell.
fn script(
    m: &Machines,
    machine: &str,
    folder: &mut String,
    run: &str,
    hear: &dyn Fn(&str),
) -> Result<(i32, String), String> {
    const MARK: &str = "end-of-this-step";
    // Read as a whole before it runs, so that no command can take the rest of it as its input.
    let text = format!(
        "cd '{folder}' 2>/dev/null || cd /\ntrap 'printf \"\\n%s %s %s\\n\" {MARK} \"$?\" \"$PWD\"' EXIT\n{{\nset -euo pipefail\n{run}\n}} </dev/null 2>&1\n"
    );
    let name = m.names.get(machine).ok_or_else(|| format!("which machine is `{machine}`?"))?;
    let mut c = Command::new("bash");
    if m.via.is_empty() || name.is_empty() {
        c.arg("-s");
    } else {
        c.args(["-c", &m.via.replace("{}", name)]);
    }
    let mut c = c
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    // It closes the input when it is dropped.
    c.stdin.take().expect("piped").write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    let mut out = String::new();
    for l in BufReader::new(c.stdout.take().expect("piped")).split(b'\n') {
        let l = l.map_err(|e| e.to_string())?;
        let l = String::from_utf8_lossy(&l);
        hear(&l);
        out += &l;
        out.push('\n');
    }
    c.wait().map_err(|e| e.to_string())?;
    let (text, end) = out.rsplit_once(MARK).ok_or_else(|| format!("{machine} does not answer: {out}"))?;
    let mut end = end.trim().splitn(2, ' ');
    let code = end.next().and_then(|c| c.parse().ok()).ok_or("no exit code came back")?;
    *folder = end.next().unwrap_or("/").to_owned();
    Ok((code, text.trim_end().to_owned()))
}

/// Puts values into the blanks. One that nobody knows is a mistake of the page.
pub fn fill(t: &str, given: &BTreeMap<String, String>) -> Result<String, String> {
    let (mut o, mut at) = (String::new(), 0);
    for (a, b) in blanks(t) {
        let name = &t[a + 1..b - 1];
        let v = given.get(name).ok_or_else(|| format!("nothing says what <{name}> is"))?;
        o += &t[at..a];
        o += v;
        at = b;
    }
    Ok(o + &t[at..])
}

/// Whether the output is what the page shows, and the words that stand in its blanks.
///
/// Spaces count as one, `…` in a line is any text, and a line `…` is any number of lines. Everything else has to
/// be there and nothing more.
pub fn compare(want: &str, is: &str, given: &BTreeMap<String, String>) -> Option<BTreeMap<String, String>> {
    let lines = |t: &str| -> Vec<String> { t.lines().map(plain).filter(|l| !l.is_empty()).collect() };
    fn all(w: &[String], is: &[String], g: &BTreeMap<String, String>) -> Option<BTreeMap<String, String>> {
        let Some((first, rest)) = w.split_first() else { return is.is_empty().then(|| g.clone()) };
        if first == "…" {
            return (0..=is.len()).find_map(|n| all(rest, &is[n..], g));
        }
        let mut g = g.clone();
        line(first, is.first()?, &mut g).then(|| all(rest, &is[1..], &g))?
    }
    all(&lines(want), &lines(is), given)
}
fn plain(l: &str) -> String {
    l.split_whitespace().collect::<Vec<_>>().join(" ")
}
fn line(want: &str, is: &str, g: &mut BTreeMap<String, String>) -> bool {
    if let Some(rest) = want.strip_prefix('…') {
        let ends = is.char_indices().map(|(i, _)| i).chain([is.len()]);
        // At last: `a … b` is also `a b`, where the space before was taken already.
        let none = rest.strip_prefix(' ').map(|r| (r, 0));
        return ends.into_iter().map(|i| (rest, i)).chain(none).any(|(rest, i)| {
            let mut try_g = g.clone();
            let ok = line(rest, &is[i..], &mut try_g);
            if ok {
                *g = try_g;
            }
            ok
        });
    }
    if let Some((0, end)) = blanks(want).first().copied() {
        let name = &want[1..end - 1];
        // Only what cannot end a word of a shell, because it stands in a command later.
        let fine = |c: char| c.is_ascii_alphanumeric() || "._:/+=@%,-".contains(c);
        let most = is.find(|c| !fine(c)).unwrap_or(is.len());
        if let Some(v) = g.get(name).cloned() {
            return is.strip_prefix(v.as_str()).is_some_and(|r| line(&want[end..], r, g));
        }
        return (1..=most).rev().any(|n| {
            let mut try_g = g.clone();
            try_g.insert(name.into(), is[..n].into());
            let ok = line(&want[end..], &is[n..], &mut try_g);
            if ok {
                *g = try_g;
            }
            ok
        });
    }
    match (want.chars().next(), is.chars().next()) {
        (None, None) => true,
        (Some(a), Some(b)) if a == b => line(&want[a.len_utf8()..], &is[b.len_utf8()..], g),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fits(want: &str, is: &str) -> Option<BTreeMap<String, String>> {
        compare(want, is, &BTreeMap::new())
    }
    #[test]
    fn compares() {
        assert!(fits("a  b", "a b\n").is_some());
        assert!(fits("a", "a\nb").is_none(), "a line too many");
        assert!(fits("a\nb", "a").is_none(), "a line too few");
        assert!(fits("a\n…\nd", "a\nb\nc\nd").is_some());
        assert!(fits("m1  ready  … ago", "m1 ready 3 min ago").is_some());
        assert!(fits("m1  ready", "m1 lost").is_none());
        assert!(fits("cpu … 1 -> 2 …", "cpu 1 -> 2 exact").is_some(), "nothing to skip");
        assert!(fits("cpu … 1", "cpu 2").is_none());
        assert_eq!(fits("dead: <list>", "dead: m1,m2").unwrap()["list"], "m1,m2");
        let g = fits("NAME\nm1 … <boot> … ago", "NAME\nm1 ready 7f3a 12 s ago").unwrap();
        assert_eq!(g["boot"], "7f3a", "the first word that fits");
        assert_eq!(fits("join <token>", "join kj1.a-b_c=").unwrap()["token"], "kj1.a-b_c=");
        assert!(fits("x <a> <a>", "x 1 2").is_none(), "the same blank, two values");
        assert!(fits("join <token>", "join a;reboot").is_none(), "nothing that a shell would run");
    }
    fn here() -> Machines {
        let names = ["you", "m2"].map(|n| (n.to_owned(), String::new()));
        Machines { via: String::new(), names: names.into() }
    }
    fn page(t: &str) -> Page {
        crate::page::read(&format!("# T\n\nLead.\n\n{t}")).unwrap()
    }
    #[test]
    fn a_guide_runs() {
        let d = std::env::temp_dir().join(format!("kerm-docs-run-{}", std::process::id()));
        let d = d.display();
        let p = page(&format!(
            "```sh you\nmkdir -p {d}/x\ncd {d}/x\necho token abc-1\ncat\n```\n\n```out\ntoken <t>\n```\n\n\
             ```sh you\nprintf '%s\\n' <t> > f\n(sleep 1; echo done > g) >/dev/null 2>&1 &\n```\n\n\
             ```yaml you:{d}/x/new/a.yaml\nkind: Config\nname: <t>\n```\n\n\
             ```sh you until=20s\ncat f new/a.yaml g\n```\n\n```out\nabc-1\n…\nname: abc-1\ndone\n```\n\n\
             ```sh you code=3\nexit 3\n```\n\n<!-- test you\nrm -r {d}\n-->\n"
        ));
        let r = run(&p, &here(), BTreeMap::new(), &mut |_| {});
        assert!(r.bad.is_empty() && r.good == 6, "{r:?}");
    }
    #[test]
    fn two_machines_at_once() {
        let f = std::env::temp_dir().join(format!("kerm-docs-both-{}", std::process::id()));
        let f = f.display();
        // `m2` waits for what the next step does elsewhere, as a machine that joins waits for a person.
        let p = page(&format!(
            "```sh m2 meanwhile\nuntil [ -e {f} ]; do sleep 0.1; done; echo key 7\n```\n\n```out\nkey <k>\n```\n\n\
             ```sh you\ntouch {f}\n```\n\n```sh m2\nrm {f}; echo <k>\n```\n\n```out\n7\n```\n"
        ));
        let r = run(&p, &here(), BTreeMap::new(), &mut |_| {});
        assert!(r.bad.is_empty() && r.good == 3, "{r:?}");
        // It shows a word and goes on only when somebody has used it elsewhere.
        let p = page(&format!(
            "```sh m2 meanwhile\necho code K-7; until grep K-7 {f}; do sleep 0.1; done; rm {f}\n```\n\n```out\ncode <c>\n…\n```\n\n\
             ```sh you\necho <c> > {f}\n```\n"
        ));
        let r = run(&p, &here(), BTreeMap::new(), &mut |_| {});
        assert!(r.bad.is_empty() && r.good == 2, "{r:?}");
        let r = run(&page("```sh m2 meanwhile\nfalse\n```\n"), &here(), BTreeMap::new(), &mut |_| {});
        assert!(r.bad.len() == 1, "its end counts too: {r:?}");
        let p = "```sh m2 meanwhile\nsleep 1; echo key 7\n```\n\n```out\nkey <k>\n```\n\n```sh you\necho 8\n```\n\n```out\n<k>\n```\n";
        let r = run(&page(p), &here(), BTreeMap::new(), &mut |_| {});
        assert!(r.bad.len() == 1 && r.bad[0].1.contains("7 here, and 8 elsewhere"), "{r:?}");
    }
    #[test]
    fn it_notices_what_is_wrong() {
        for (t, why) in [
            ("```sh you\necho a\n```\n\n```out\nb\n```\n", "something else"),
            ("```sh you\nfalse\necho a\n```\n", "exit code 1"),
            ("```sh you\necho <b>\n```\n", "nothing says what <b> is"),
            ("```sh m9\necho a\n```\n", "which machine"),
        ] {
            let r =
                run(&page(&format!("{t}\n```sh you\ntrue\n```\n")), &here(), BTreeMap::new(), &mut |_| {});
            assert!(r.good == 0 && r.bad.len() == 1 && r.bad[0].1.contains(why), "{t}: {r:?}");
        }
    }
}
