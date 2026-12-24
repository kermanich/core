//! Whether what runs is already what was asked for. A patch is written at once, and the programs follow. Whoever tests
//! right after it must not meet the old program, so `kermanich patch` asks here until nothing is left. Reads only.
//!
//! `Ready` alone does not say it: it can still be the answer about the state before, and one copy of the new version may
//! serve beside an old one.
use crate::{
    builtin::{Context, is_workload, service},
    compile::compile,
    db::{SourceRow, View},
    rollout::{RolloutRow, Run, Stage},
    why,
};
use kermanich_model::{Object, State};
use kermanich_proto::env::NotYet;
use std::collections::BTreeSet;

/// What of these objects, and of the programs that use them, still differs. `labels`: such as `Service/shop`.
pub(crate) fn waits(c: &Context, v: &View, s: &SourceRow, labels: &[String]) -> Vec<NotYet> {
    let own = v.of_target(&s.target).into_iter().filter(|o| o.owner.is_none());
    let (named, others): (Vec<_>, Vec<_>) = own.partition(|o| labels.contains(&o.label()));
    // A new value of a `Config` is a new version of the programs that read it.
    let using: BTreeSet<_> = named.iter().flat_map(|o| v.users(o)).map(|o| o.id).collect();
    let users = others.into_iter().filter(|o| is_workload(&o.kind) && using.contains(&o.id));
    let users: Vec<_> = users.collect();
    let one = |o: &Object| {
        let (why, ended) = differs(c, v, o)?;
        Some(NotYet { namespace: v.path(&o.namespace), object: o.label(), why, ended })
    };
    named.iter().chain(&users).filter_map(one).collect()
}
/// Why, and whether it stays like that until somebody does something.
fn differs(c: &Context, v: &View, o: &Object) -> Option<(String, bool)> {
    let live: Vec<_> = v.copies(&o.id).into_iter().filter(|x| !x.is_over() && x.stop.is_none()).collect();
    if o.state != State::Wanted {
        // Whatever else is deleted answers nobody, and may wait for a signature for days.
        return (is_workload(&o.kind) && !live.is_empty()).then(|| ("its copies stop".into(), false));
    }
    let work = v.work(&o.id);
    if let Some((_, f)) = work.failed.as_ref().filter(|f| f.0 == o.spec_version) {
        return Some((f.text.clone(), true));
    }
    let behind = work.settled != o.spec_version;
    if is_workload(&o.kind) && o.kind != "Job" {
        let wanted = match compile(v, o, &c.installation) {
            Ok(t) => t.template.version,
            Err(b) => return Some((b.text, false)),
        };
        let row = v.row::<RolloutRow>(o.id.as_str()).filter(|_| o.kind == "Service").unwrap_or_default();
        if let Some(r) = row.rejected.iter().find(|r| r.version == wanted) {
            return Some((format!("it went back to the version before: {}", r.why), true));
        }
        // Nothing moves then. Without a word about it, people look for something that is broken.
        let watched = |r: &Run| matches!(r.stage, Stage::Watch | Stage::After) && r.to.version != wanted;
        // A patch ends the watch by itself.
        if row.run.as_ref().is_some_and(watched) && !service::patched(v, o, &row) {
            let all = why::duration(service::watch_ms(o));
            let text = format!(
                "it waits until the version before has been watched to its end, {all} in all. Or {}",
                why::ends_the_watch(o)
            );
            return Some((text, false));
        }
        // Copies that are kept for a quick way back get no traffic.
        let old =
            live.iter().filter(|x| x.version != wanted && row.keep.as_ref() != Some(&x.version)).count();
        let new = live.iter().filter(|x| x.version == wanted && x.serves()).count();
        let want = match o.kind == "Service" {
            true => service::wanted(v, o, c.db.world.now()),
            false => live.len(),
        };
        if old > 0 || new != want {
            let old =
                if old > 0 { format!(", and {old} of the version before still run") } else { String::new() };
            return Some((format!("{new} of {want} copies run as asked{old}"), false));
        }
        // An old copy gets requests until every machine has the new list.
        let last = v.copies(&o.id).iter().map(|x| x.rev).max().unwrap_or(0).max(row.rev);
        if !behind && !c.nodes.confirmed(last).0 {
            return Some(("not every machine sends requests to the new copies yet".into(), false));
        }
    }
    if behind {
        let said = o.condition("Ready").map(|c| c.text.clone()).filter(|t| !t.is_empty() && !o.is_ready());
        return Some((said.unwrap_or_else(|| "it is being changed".into()), false));
    }
    if o.kind == "Route" && !c.nodes.confirmed(work.rev).0 {
        return Some(("not every machine has it yet".into(), false));
    }
    None
}
