//! The command we judge ourselves by: every condition that is not good has a cause and a next step.
use crate::{
    db::{CopyRow, DetachedRow, OpKind, View},
    driver::BY_ITSELF,
    refs,
};
use kermanich_model::{Answer, Id, Object, State, Value};
use kermanich_proto::client::WhyLine;
use std::collections::{BTreeMap, BTreeSet};

pub fn why(v: &View, o: &Object, now: u64) -> Vec<WhyLine> {
    let mut out = Vec::new();
    explain(v, o, now, &mut out, &mut BTreeSet::new());
    if out.is_empty() {
        out.extend(watched(o, now));
    }
    if out.is_empty() {
        out.push(WhyLine {
            what: o.label(),
            cause: "everything is as described".into(),
            next: "nothing to do".into(),
        });
    }
    out
}
/// Ends the watch of the version that runs, so that the next one begins. Its end makes that version the one to go
/// back to, so whoever repairs a bad one may not hear of `skip` alone.
pub fn ends_the_watch(o: &Object) -> String {
    let o = o.label();
    format!(
        "if it is good, `kermanich rollout skip {o} --reason …` ends the watch now. If it is bad, \
         `kermanich rollout back {o} --reason …`"
    )
}
/// A change that waits because the version before is still watched, and what ends that.
pub fn after_the_watch(o: &Object, now: u64) -> Option<(String, String)> {
    let line = watched(o, now)?;
    o.status.get("rollout")?.get("follows")?;
    Some((line.cause, line.next))
}
/// All copies run the new version, and it can still go back by itself. A newer one waits for the end of that.
fn watched(o: &Object, now: u64) -> Option<WhyLine> {
    let r = o.status.get("rollout")?;
    let text = |k: &str| r.get(k).and_then(Value::as_text);
    let to: String = text("to")?.chars().take(8).collect();
    let since = u64::try_from(r.get("since")?.as_int()?).ok()?;
    let follows = text("follows").map_or(String::new(), |f| {
        format!(". Version {} waits for that and follows afterwards", f.chars().take(8).collect::<String>())
    });
    let (is, all) = (now.saturating_sub(since), crate::builtin::service::watch_ms(o));
    // With few requests, or after a restart of the core, it takes longer.
    let left = match all.saturating_sub(is) {
        0 => "longer than planned".into(),
        ms => format!("about {} left", duration(ms)),
    };
    matches!(text("stage"), Some("Watch" | "After")).then(|| WhyLine {
        what: o.label(),
        cause: format!("version {to} runs everywhere and is watched (for {}, {left}){follows}", duration(is)),
        next: format!("nothing to do. Or {}", ends_the_watch(o)),
    })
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
    let work = v.work(&o.id);
    for op in v.operations(&o.id).into_iter().filter(|op| op.kind == OpKind::Permit { at: None }) {
        if crate::leave::is_delete(&op, &work) {
            say(
                o.label(),
                "it is to be deleted, and somebody has to permit that. Until then it works as before".into(),
                &format!("kermanich approve {0}, or kermanich cancel {0} to keep it", op.id),
            );
        }
    }
    let mut good = o.state == State::Wanted;
    let late = crate::compile::until_the_next_plan(v, o, now);
    for c in o.conditions.iter().chain(&late) {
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
        // It works. A part that it no longer needs can still wait for a person before it goes.
        let asks = |c: &Object| c.condition("Ready").is_some_and(|r| r.reason == "NeedsPerson");
        for c in v.children(&o.id).iter().filter(|c| c.state == State::Retiring && asks(c)) {
            explain(v, c, now, out, seen);
        }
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
/// Room on a disk, for a person.
pub fn room(bytes: u64) -> String {
    match bytes >> 30 {
        0 => format!("{} MiB", bytes >> 20),
        1..=9 => format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64),
        n => format!("{n} GiB"),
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
