//! What has to be true of the text without any machine. Whether the commands exist is looked at by a test of the
//! command line, which knows them.
use crate::{
    page::{Do, Page, blanks},
    site::Site,
};
use kermanich_model::Value;
use std::collections::{BTreeMap, BTreeSet};

/// All mistakes, each with its page and line.
pub fn all(s: &Site) -> Vec<String> {
    let mut bad = vec![];
    for (f, p) in &s.pages {
        let mut say = |l: usize, what: String| bad.push(format!("{f}:{l}: {what}"));
        links(s, f, p, &mut say);
        for y in &p.yaml {
            for e in yaml(&y.text) {
                say(y.line, e);
            }
        }
        blanks_are_filled(p, &mut say);
        for (l, t) in p.commands.iter().map(|(l, t)| (*l, t)).chain(p.yaml.iter().map(|y| (y.line, &y.text)))
        {
            for a in t.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.')).filter(|a| !for_examples(a))
            {
                say(
                    l,
                    format!("{a} may belong to somebody. Take 192.0.2.0/24, 2001:db8::/32 or example.com"),
                );
            }
        }
    }
    bad
}

fn links(s: &Site, f: &str, p: &Page, say: &mut dyn FnMut(usize, String)) {
    for (a, l) in p.links.iter().filter(|(a, _)| !a.contains("://")) {
        let (to, id) = a.split_once('#').unwrap_or((a, ""));
        let mut at: Vec<&str> = f.split('/').collect();
        if !to.is_empty() {
            at.pop();
            for x in to.split('/') {
                if x == ".." { _ = at.pop() } else { at.push(x) }
            }
        }
        match s.pages.get(&at.join("/")) {
            None => say(*l, format!("the link {a} leads nowhere")),
            Some(p) if !id.is_empty() && !p.headings.iter().any(|h| h.id == id) => {
                say(*l, format!("the link {a}: that page has no heading `{id}`"));
            }
            _ => {}
        }
    }
}
/// A blank in a command is printed by an earlier one, or stands in `given`.
fn blanks_are_filled(p: &Page, say: &mut dyn FnMut(usize, String)) {
    let names =
        |t: &str| -> Vec<String> { blanks(t).iter().map(|(a, b)| t[a + 1..b - 1].to_owned()).collect() };
    let mut known: BTreeSet<String> = p.given.iter().cloned().collect();
    for s in &p.steps {
        let used = match &s.what {
            Do::Run(c) => names(c),
            Do::Write { path, text } => names(&format!("{path} {text}")),
        };
        for n in used.iter().filter(|n| !known.contains(*n)) {
            say(
                s.line,
                format!("where does <{n}> come from? Show it in an `out` before, or name it in `given`"),
            );
        }
        known.extend(s.out.iter().flat_map(|o| names(o)));
    }
}
/// An address of the internet that is not kept free for examples is not allowed in commands and files.
fn for_examples(a: &str) -> bool {
    let Ok(a) = a.parse::<std::net::Ipv4Addr>() else { return true };
    let [x, y, ..] = a.octets();
    a.is_documentation()
        || a.is_loopback()
        || a.is_unspecified()
        || a.is_multicast()
        || (x == 100 && (96..128).contains(&y))
}

/// What is wrong with the objects in an example. Files of machines and of targets are only read.
pub fn yaml(text: &str) -> Vec<String> {
    let digest = format!("sha256:{}", "a".repeat(64));
    let text =
        text.replace("sha256:…", &digest).replace("<image>", &format!("registry.example.com/shop@{digest}"));
    let docs = match kermanich_file::parse("example", text.as_bytes()) {
        Ok(d) => d,
        Err(e) => return vec![e.to_string()],
    };
    let mut bad = vec![];
    for v in docs.iter().map(|d| &d.value) {
        let Some(kind) = v.get("kind").and_then(Value::as_text) else { continue };
        // Kinds of a cloud come with a package that is not here.
        let Some(d) = kermanich_types::get(kind).filter(|_| !kind.contains("::")) else {
            if !kind.contains("::") {
                bad.push(format!("there is no kind {kind}"));
            }
            continue;
        };
        if let Err(l) = d.check(v.get("spec").unwrap_or(&Value::Map(BTreeMap::new()))) {
            bad.extend(l.into_iter().map(|p| format!("{kind}: {}: {}", p.path, p.what)));
        }
        if let Some(spec) = v.get("spec").filter(|_| kind == "Workflow") {
            let l = kermanich_types::workflow::check(spec);
            bad.extend(l.into_iter().map(|p| format!("{kind}: {}: {}", p.path, p.what)));
        }
        let Some(spec) = v.get("spec").filter(|s| s.get("pod").is_some()) else { continue };
        if let Err(l) = kermanich_types::pod::read(spec) {
            bad.extend(l.into_iter().map(|p| format!("{kind}: {}: {}", p.path, p.what)));
        }
    }
    bad
}

/// Contrast of two colours as `#rrggbb`, from 1 to 21 (WCAG 2.1).
pub fn contrast(a: &str, b: &str) -> f64 {
    let light = |c: &str| {
        let part = |i: usize| {
            let v = f64::from(u8::from_str_radix(&c[i..i + 2], 16).expect("two digits")) / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * part(1) + 0.7152 * part(3) + 0.0722 * part(5)
    };
    let (a, b) = (light(a), light(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}
