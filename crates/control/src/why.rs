//! The command we judge ourselves by: every condition that is not good has a cause and a next step.
use crate::{
    db::{CopyRow, DetachedRow, View},
    driver::BY_ITSELF,
    refs,
};
use kermanich_model::{Answer, Id, Object, State};
use kermanich_proto::client::WhyLine;
use std::collections::{BTreeMap, BTreeSet};

pub fn why(v: &View, o: &Object, now: u64) -> Vec<WhyLine> {
    let mut out = Vec::new();
    explain(v, o, now, &mut out, &mut BTreeSet::new());
    if out.is_empty() {
        out.push(WhyLine {
            what: o.label(),
            cause: "everything is as described".into(),
            next: "nothing to do".into(),
        });
    }
    out
}
fn explain(v: &View, o: &Object, now: u64, out: &mut Vec<WhyLine>, seen: &mut BTreeSet<Id>) {
    if !seen.insert(o.id.clone()) {
        return;
    }
    let mut say = |what: String, cause: String, next: &str| {
        let next = if next.is_empty() { BY_ITSELF } else { next };
        out.push(WhyLine { what, cause, next: next.into() });
    };
    if o.state == State::Detached {
        let d = v.row::<DetachedRow>(o.id.as_str());
        let commit =
            d.map_or_else(String::new, |d| format!(" in commit {}", d.commit.get(..8).unwrap_or(&d.commit)));
        say(
            o.label(),
            format!(
                "it is detached: its folder left the repository{commit}. It keeps running and nothing is deleted"
            ),
            "bring the folder back, or write `retire: true` in its target.yaml",
        );
    }
    let mut good = o.state == State::Wanted;
    for c in &o.conditions {
        let bad = if c.name == "Ready" { c.answer != Answer::Yes } else { c.answer == Answer::Yes };
        if bad && o.state != State::Detached {
            let since = duration(now.saturating_sub(c.since));
            say(o.label(), format!("{} (for {since})", c.text), &c.fix);
            good = false;
        }
    }
    if o.conditions.is_empty() && o.state != State::Detached {
        say(o.label(), "it was just created, and nobody has looked at it yet".into(), "");
        good = false;
    }
    if good {
        return;
    }
    // Copies with the same trouble give one line.
    let mut groups: BTreeMap<(String, String), Vec<CopyRow>> = BTreeMap::new();
    for c in v
        .copies(&o.id)
        .into_iter()
        .filter(|c| c.stop.is_none() && !c.serves() && !(c.reason.is_empty() && c.text.is_empty()))
    {
        groups.entry((c.reason.clone(), c.text.clone())).or_default().push(c);
    }
    for ((reason, text), copies) in groups {
        let first = &copies[0];
        let exit = first.exit_code.map_or_else(String::new, |e| format!(", exit code {e}"));
        let starts: u32 = copies.iter().map(|c| c.restarts).sum();
        let last = first.last_output.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("nothing");
        let cause = format!(
            "{} copies of version {}: {reason} {text}{exit}, {starts} restarts. Last output: {last}",
            copies.len(),
            first.version.get(..8).unwrap_or(&first.version)
        );
        say(
            format!("{} copy {}", o.label(), first.id.short()),
            cause,
            &format!("kermanich logs {}", o.label()),
        );
    }
    // What it waits for explains itself.
    let used = refs::uses(&o.kind, &o.spec).into_iter().filter_map(|(_, r)| v.named(&o.namespace, &r));
    let near: Vec<Object> =
        if o.state == State::Retiring { v.users(o) } else { used.chain(v.children(&o.id)).collect() };
    for u in near.iter().filter(|u| !u.is_ready()) {
        explain(v, u, now, out, seen);
    }
}
pub fn duration(ms: u64) -> String {
    match ms / 1000 {
        s @ 0..120 => format!("{s} s"),
        s @ 120..7200 => format!("{} min", s / 60),
        s @ 7200..172_800 => format!("{} h", s / 3600),
        s => format!("{} days", s / 86_400),
    }
}
