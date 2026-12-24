//! `Environment`: one namespace made from a capture, from its first start to its end.
//!
//! Every turn begins with what the store and the machines say. "Clean" is never remembered, it is read.
use super::{EnvRow, EnvStage, PoolRow, disk};
use crate::{
    builtin::{
        Context, Controller, call, change, is_workload, next, place, refused, retiring, set, wait, write,
    },
    capture::{self, ClosedRow, Kept},
    courier,
    db::{DetachedRow, OpKind, RolloutRow, RunState, SourceRow, Tx, View, VolumeRow, new_object},
    driver, mode,
    nodes::MachineRow,
    patch::PatchRow,
    scale::ScaleRow,
};
use kermanich_model::{Answer, Condition, Id, Loss, Object, State, Value, object::Origin};
use kermanich_proto::{
    BoxFuture, Fault,
    change::Phase,
    disk::BASE,
    engine::{Effect, Next, Outcome, Perform, Reading, Step, Subject},
    node::{VolumeIs, VolumeWant},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// So long may programs need until all of them work, and so long every other step.
const START_MS: u64 = 900_000;
const STEP_MS: u64 = 300_000;
const STOP: &str = "the environment is reset";

pub struct Environments;

#[derive(Debug, Serialize, Deserialize)]
pub struct Seen {
    /// `None`: nothing is known of it any more.
    stage: Option<EnvStage>,
    since: u64,
    based: bool,
    /// Copies that have to end now. The others wait until these are gone.
    stop: Vec<Id>,
    alive: Vec<String>,
    /// Disks that are not as far as this stage wants them, and why.
    open: Vec<String>,
    /// What is not as in the capture, or does not work.
    unclean: Vec<String>,
    /// Copies of disks that nobody uses any more.
    used: Vec<String>,
    /// Objects that are still there.
    left: usize,
    lost: Vec<String>,
    lent_until: Option<u64>,
    kept: bool,
    why: String,
}
/// Disks that are not there any more, or that lie on a machine that is confirmed dead.
pub(super) fn lost(v: &View, e: &EnvRow) -> Vec<String> {
    let gone = |o: &Object| {
        let r = v.row::<VolumeRow>(o.id.as_str());
        let dead = r.as_ref().and_then(|r| v.row::<MachineRow>(r.node.as_str())).is_some_and(|m| m.gone());
        dead || r.as_ref().and_then(disk::answer) == Some(VolumeIs::Missing)
    };
    e.volumes(v).into_iter().filter(|(o, _)| gone(o)).map(|(o, _)| o.label()).collect()
}
fn seen(v: &View, id: &Id, now: u64) -> Seen {
    let mut s = Seen {
        stage: None,
        since: 0,
        based: false,
        stop: vec![],
        alive: vec![],
        open: vec![],
        unclean: vec![],
        used: vec![],
        left: 0,
        lost: vec![],
        lent_until: None,
        kept: false,
        why: String::new(),
    };
    let Some(e) = v.row::<EnvRow>(id.as_str()) else { return s };
    (s.stage, s.since, s.based, s.kept) = (Some(e.stage), e.since, e.based, e.kept);
    s.why = e.why.clone();
    s.lent_until = e.lease.as_ref().map(|l| l.until);
    s.left = e.objects(v).len();
    let spaces = e.namespaces();
    if e.stage == EnvStage::Stopping {
        (s.stop, s.alive) = capture::ending(v, &spaces);
    }
    s.lost = lost(v, &e);
    for (o, d) in e.volumes(v) {
        let r = v.row::<VolumeRow>(o.id.as_str());
        let there = r.as_ref().is_some_and(|r| {
            let number = |n: u64| {
                let mine = disk::mark(v, &e, &o.id, false).map(|m| m.with(n));
                let l = r.copies.as_deref().unwrap_or_default().iter();
                l.clone().filter(move |c| Some(&c.mark) == mine.as_ref()).cloned().collect::<Vec<_>>()
            };
            let ready = disk::answer(r) == Some(VolumeIs::Ready);
            match e.stage {
                EnvStage::Closing => disk::is_closed(r) && ready,
                EnvStage::Basing => {
                    ready
                        && matches!(r.want, VolumeWant::Base { .. })
                        && number(BASE).iter().any(|c| c.origin == kermanich_proto::disk::capture(&d.is))
                }
                // Read back from LVM: this number, made from this base.
                EnvStage::Copying => {
                    ready
                        && matches!(&r.want, VolumeWant::Copy { mark, .. } if mark.number == e.number)
                        && number(e.number)
                            .iter()
                            .any(|c| c.origin == kermanich_proto::disk::base(&o.id) && !c.read_only)
                }
                _ => ready && r.copies.is_some(),
            }
        });
        if !there {
            let text = r.as_ref().map_or("", |r| r.text.as_str());
            s.open.push(if text.is_empty() { o.label() } else { format!("{}: {text}", o.label()) });
        }
        let old = r.iter().flat_map(|r| r.copies.iter().flatten());
        let old = old.filter(|c| c.mark.number != e.number && c.mark.number != BASE);
        s.used.extend(old.map(|c| format!("{} number {}", o.label(), c.mark.number)));
    }
    if matches!(e.stage, EnvStage::Making | EnvStage::Starting) {
        s.unclean = unclean(v, &e, now);
    }
    s
}
/// Everything of section 7 that is said to be "clean", read now. Nothing of it is assumed.
fn unclean(v: &View, e: &EnvRow, now: u64) -> Vec<String> {
    let mut out = vec![];
    let Some(content) = e.content(v) else {
        return vec!["nobody can read what the capture had".into()];
    };
    match v.row::<SourceRow>(e.target().as_str()) {
        None => out.push("its source is gone".into()),
        Some(s) if !s.patches.is_empty() => out.push("patches lie over it".into()),
        Some(_) => {}
    }
    let all = e.objects(v);
    let want: BTreeMap<(Id, String), &Kept> = content
        .iter()
        .filter_map(|k| Some(((e.space(&k.at)?.clone(), format!("{}/{}", k.kind, k.name)), k)))
        .collect();
    for ((ns, label), k) in &want {
        match v.named(ns, label) {
            None => out.push(format!("{label} is missing")),
            Some(o) if o.spec != k.spec => out.push(format!("{label} is not as in the capture")),
            Some(_) => {}
        }
    }
    for o in &all {
        let label = o.label();
        if o.owner.is_none() && !want.contains_key(&(o.namespace.clone(), label.clone())) {
            out.push(format!("{label} is still there"));
        } else if o.state != State::Wanted {
            out.push(format!("{label} is being deleted"));
        } else if !o.is_ready() {
            let why = o.condition("Ready").map_or_else(String::new, |c| format!(": {}", c.text));
            out.push(format!("{label} is not ready{why}"));
        } else if !v.claims(&o.id, now).is_empty() {
            out.push(format!("somebody holds a claim on {label}"));
        } else if v.operations(&o.id).iter().any(|p| p.kind != OpKind::Plain || p.phase == Phase::Running) {
            out.push(format!("something is open for {label}"));
        } else if v.runs(&o.id).iter().any(|r| r.state == RunState::Active) {
            out.push(format!("{label} runs"));
        } else if is_workload(&o.kind)
            && v.copies(&o.id).iter().any(|c| c.created < e.started && !c.is_over() && !c.is_finished())
        {
            out.push(format!("a copy of {label} is from before"));
        } else if o.kind == "Secret"
            && e.secret(o).is_some_and(|s| courier::reference(o) != Some(s.is.clone()))
        {
            out.push(format!("{label} has another value"));
        }
    }
    out
}

fn decide(s: &Subject, seen: &Seen) -> Step {
    let Some(stage) = seen.stage else { return Step::Gone };
    let age = s.now.saturating_sub(seen.since);
    let unfit = |why: String| change("unfit", Value::map([("why", why.into())]));
    if retiring(s) {
        return match stage {
            EnvStage::Leaving if seen.left > 0 => {
                wait(2, format!("{} of its objects are still there", seen.left))
            }
            EnvStage::Leaving => change("forget", Value::Null),
            _ => change("leave", Value::Null),
        };
    }
    if seen.kept {
        return Step::Settled { recheck_seconds: 3600 };
    }
    if !seen.lost.is_empty() && !matches!(stage, EnvStage::Unfit | EnvStage::Leaving) {
        return unfit(format!("these disks are lost: {}", seen.lost.join(", ")));
    }
    let open = seen.open.join(", ");
    let late = |what: &str| unfit(format!("after {} minutes {what}", age / 60_000));
    match stage {
        EnvStage::Making | EnvStage::Starting if !seen.unclean.is_empty() || !seen.open.is_empty() => {
            let what = [seen.unclean.join(", "), open].into_iter().filter(|t| !t.is_empty());
            let what = what.collect::<Vec<_>>().join(", ");
            if age > START_MS { late(&what) } else { wait(1, format!("not yet as in the capture: {what}")) }
        }
        EnvStage::Making => change("stop", Value::Null),
        EnvStage::Starting if !seen.used.is_empty() => {
            // The new ones work. Only now do the used ones go.
            let what = format!("what tests wrote onto {}", seen.used.join(", "));
            call("drop-used", Effect::Delete, Loss::Named(what), Value::Null)
        }
        EnvStage::Starting => change("ready", Value::Null),
        EnvStage::Stopping if seen.alive.is_empty() => change("close", Value::Null),
        EnvStage::Stopping if age > STEP_MS => late(&format!("these did not end: {}", seen.alive.join(", "))),
        EnvStage::Stopping if !seen.stop.is_empty() => {
            let which = seen.stop.iter().map(|i| i.as_str().into()).collect();
            change("end", Value::map([("copies", Value::List(which))]))
        }
        EnvStage::Stopping => wait(1, format!("these are ending: {}", seen.alive.join(", "))),
        EnvStage::Closing | EnvStage::Basing | EnvStage::Copying if !seen.open.is_empty() => {
            if age > STEP_MS { late(&format!("these were not ready: {open}")) } else { wait(1, open) }
        }
        EnvStage::Closing if !seen.based => change("base", Value::Null),
        EnvStage::Closing | EnvStage::Basing => change("copy", Value::Null),
        EnvStage::Copying => change("start", Value::Null),
        EnvStage::Ready => match seen.lent_until {
            Some(t) if t <= s.now => change("over", Value::Null),
            // Nobody tells it when a machine is lost.
            Some(t) => Step::Settled { recheck_seconds: (t - s.now).div_ceil(1000).clamp(1, 30) as u32 },
            None => Step::Settled { recheck_seconds: 30 },
        },
        // Whoever has it may still look at it, as long as they wanted. Then the pool may throw it away.
        EnvStage::Unfit if seen.lent_until.is_some_and(|t| t <= s.now) => change("return", Value::Null),
        EnvStage::Unfit => Step::Failed(
            Fault::new("Unfit", seen.why.clone())
                .fix("nothing: its pool throws it away and makes another one"),
        ),
        EnvStage::Leaving => wait(5, "it is leaving"),
    }
}

impl Controller for Environments {
    const KIND: &'static str = super::KIND;
    type Seen = Seen;
    fn look<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<Seen, Reading>> {
        Box::pin(async move { Ok(seen(&c.db.view(), &s.object.id, s.now)) })
    }
    fn next(&self, s: &Subject, seen: Seen) -> Next {
        let mut n = next(s, decide(s, &seen));
        if let Some(stage) = seen.stage {
            set(&mut n.status, "stage", format!("{stage:?}").as_str().into());
        }
        n
    }
    fn act<'a>(&'a self, c: &'a Context, p: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            let id = &p.subject.object.id;
            let row = |v: &View| {
                v.row::<EnvRow>(id.as_str()).ok_or_else(|| refused("Changed", "the environment is gone"))
            };
            let step = p.call.step.as_str();
            // To end one must work in any case. Everything else belongs to test installations.
            if !matches!(step, "leave" | "forget" | "unfit")
                && let Err(fault) = mode::look(c).await.needed()
            {
                return Outcome::Refused { fault, permanent: false };
            }
            let text = |k: &str| p.call.request.get(k).and_then(Value::as_text).unwrap_or("").to_owned();
            match step {
                "stop" | "over" => {
                    write(c, |v, tx| {
                        let mut e = row(v)?;
                        if step == "over" {
                            // Renewed in the last moment.
                            if e.lease.as_ref().is_none_or(|l| l.until > tx.now) {
                                return Ok(());
                            }
                            tx.audit(v.object(id).as_ref(), "lease ended", Value::Null);
                            e.lease = None;
                        }
                        reset(tx, e);
                        Ok(())
                    })
                    .await
                }
                "end" => {
                    let which = crate::builtin::ids(p.call.request.get("copies"));
                    write(c, |v, tx| {
                        place::stop(v, tx, &which, STOP);
                        Ok(())
                    })
                    .await
                }
                "close" => write(c, |v, tx| close(v, tx, row(v)?)).await,
                "base" => write(c, |v, tx| base(v, tx, row(v)?)).await,
                "copy" => write(c, |v, tx| copy(v, tx, row(v)?)).await,
                "start" => write(c, |v, tx| start(c, v, tx, row(v)?)).await,
                "drop-used" => {
                    write(c, |v, tx| {
                        let e = row(v)?;
                        for (o, _) in e.volumes(v) {
                            let Some(mut r) = v.row::<VolumeRow>(o.id.as_str()) else { continue };
                            if let VolumeWant::Copy { mark, gone_below, .. } = &mut r.want
                                && mark.number == e.number
                                && *gone_below < e.number
                            {
                                *gone_below = e.number;
                                r.order += 1;
                                tx.put(r);
                            }
                        }
                        Ok(())
                    })
                    .await
                }
                "ready" => {
                    write(c, |v, tx| {
                        let e = row(v)?;
                        // Between the look and this somebody may have changed something.
                        if e.stage != EnvStage::Starting {
                            return Ok(());
                        }
                        if let Some(why) = unclean(v, &e, tx.now).first() {
                            return Err(refused("Changed", why.clone()));
                        }
                        if let Some(p) = v.row::<PoolRow>(e.pool.as_str()).filter(|p| p.failures > 0) {
                            tx.put(PoolRow { failures: 0, ..p });
                        }
                        to(tx, e, EnvStage::Ready);
                        Ok(())
                    })
                    .await
                }
                "unfit" => {
                    let why = text("why");
                    write(c, |v, tx| {
                        let e = row(v)?;
                        if matches!(e.stage, EnvStage::Unfit | EnvStage::Leaving) {
                            return Ok(());
                        }
                        let detail = Value::map([("why", why.as_str().into())]);
                        tx.audit(v.object(id).as_ref(), "unfit", detail);
                        if let Some(p) = v.row::<PoolRow>(e.pool.as_str()).filter(|_| !e.was_ready) {
                            tx.put(PoolRow { failures: p.failures + 1, last: why.clone(), ..p });
                        }
                        to(tx, EnvRow { why: why.clone(), ..e }, EnvStage::Unfit);
                        Ok(())
                    })
                    .await
                }
                "return" => {
                    write(c, |v, tx| {
                        if let Some(e) = v.row::<EnvRow>(id.as_str())
                            && e.stage == EnvStage::Unfit
                            && e.lease.as_ref().is_some_and(|l| l.until <= p.subject.now)
                        {
                            tx.put(EnvRow { lease: None, ..e });
                        }
                        Ok(())
                    })
                    .await
                }
                "leave" => write(c, |v, tx| leave(v, tx, row(v)?, &v.work(id).plan)).await,
                "forget" => {
                    write(c, |v, tx| {
                        let Some(e) = v.row::<EnvRow>(id.as_str()) else { return Ok(()) };
                        if !e.objects(v).is_empty() {
                            return Err(refused("Changed", "something is still there"));
                        }
                        for n in e.namespaces().iter().filter_map(|n| v.namespace(n)) {
                            tx.drop_row(n);
                        }
                        if let Some(s) = v.row::<SourceRow>(e.target().as_str()) {
                            tx.drop_row(s);
                        }
                        if let Some(p) = v.row::<PatchRow>(e.target().as_str()) {
                            tx.drop_row(p);
                        }
                        tx.drop_row(e);
                        Ok(())
                    })
                    .await
                }
                s => refused("Bug", format!("unknown step {s}")),
            }
        })
    }
}
fn to(tx: &mut Tx, e: EnvRow, stage: EnvStage) {
    let was_ready = e.was_ready || stage == EnvStage::Ready;
    tx.put(EnvRow { stage, since: tx.now, was_ready, ..e });
}
/// Everything ends, and nothing begins, until the new disks are there. The lease stays as it is.
pub(super) fn reset(tx: &mut Tx, e: EnvRow) {
    tx.put(ClosedRow {
        rev: 0,
        by: e.id.clone(),
        why: format!("{} is being reset, and everything waits until that is done", e.path),
        namespaces: e.namespaces(),
    });
    to(tx, e, EnvStage::Stopping);
}
fn close(v: &View, tx: &mut Tx, e: EnvRow) -> Result<(), Outcome> {
    if e.stage != EnvStage::Stopping {
        return Ok(());
    }
    if let Some(o) = capture::ending(v, &e.namespaces()).1.first() {
        return Err(refused("Changed", format!("{o} still runs")));
    }
    let disks = e.volumes(v);
    if disks.len() != e.disks.len() {
        return Err(refused("Changed", "a volume of the capture is not there"));
    }
    for (o, _) in disks {
        let r = v.row::<VolumeRow>(o.id.as_str());
        let r = r.ok_or_else(|| refused("Changed", format!("{} has no disk", o.label())))?;
        tx.put(VolumeRow { closed_for: Some(e.id.clone()), closed: None, order: r.order + 1, ..r });
    }
    to(tx, e, EnvStage::Closing);
    Ok(())
}
/// Still closed, for exactly this environment.
fn still_closed(v: &View, e: &EnvRow, o: &Object) -> Result<VolumeRow, Outcome> {
    let r = v.row::<VolumeRow>(o.id.as_str());
    let r = r.filter(|r| disk::is_closed(r) && r.closed_for.as_ref() == Some(&e.id));
    r.ok_or_else(|| refused("NotClosed", format!("{} is not closed", o.label())))
}
/// The first copy has everything as a fresh environment has it, and it works. It becomes what all others begin with.
fn base(v: &View, tx: &mut Tx, e: EnvRow) -> Result<(), Outcome> {
    if e.stage != EnvStage::Closing || e.based {
        return Ok(());
    }
    for (o, d) in e.volumes(v) {
        let r = still_closed(v, &e, &o)?;
        let mark = disk::mark(v, &e, &o.id, false).ok_or_else(|| refused("Changed", "no identity"))?;
        let want = VolumeWant::Base { mark: mark.with(BASE), key: r.key.clone(), from: disk::source(d) };
        tx.put(VolumeRow { want, order: r.order + 1, ..r });
    }
    to(tx, e, EnvStage::Basing);
    Ok(())
}
/// New copies of the base with the next number. The used ones stay until the new ones work.
fn copy(v: &View, tx: &mut Tx, e: EnvRow) -> Result<(), Outcome> {
    if !(e.stage == EnvStage::Basing || e.stage == EnvStage::Closing && e.based) {
        return Ok(());
    }
    let e = EnvRow { number: e.number + 1, based: true, ..e };
    for (o, d) in e.volumes(v) {
        let r = still_closed(v, &e, &o)?;
        let mark = disk::mark(v, &e, &o.id, false).ok_or_else(|| refused("Changed", "no identity"))?;
        let want = VolumeWant::Copy {
            mark,
            bytes: d.bytes,
            filesystem: d.filesystem.clone(),
            first: true,
            key: r.key.clone(),
            from: disk::source(d),
            gone_below: 0,
        };
        tx.put(VolumeRow { want, order: r.order + 1, copies: None, ..r });
    }
    to(tx, e, EnvStage::Copying);
    Ok(())
}
/// Objects as in the capture, no patches, disks open, and everything may begin. All of it in one change.
fn start(c: &Context, v: &View, tx: &mut Tx, e: EnvRow) -> Result<(), Outcome> {
    if e.stage != EnvStage::Copying {
        return Ok(());
    }
    for (o, _) in e.volumes(v) {
        let r = still_closed(v, &e, &o)?;
        if !matches!(&r.want, VolumeWant::Copy { mark, .. } if mark.number == e.number)
            || disk::answer(&r) != Some(VolumeIs::Ready)
        {
            return Err(refused("NotThere", format!("{} has no new copy", o.label())));
        }
        tx.put(VolumeRow { closed_for: None, closed: None, holder: None, order: r.order + 1, ..r });
    }
    restore(c, v, tx, &e)?;
    if let Some(r) = v.row::<ClosedRow>(e.id.as_str()) {
        tx.drop_row(r);
    }
    let e = EnvRow { started: tx.now, ..e };
    to(tx, e, EnvStage::Starting);
    Ok(())
}
/// The objects that files describe, as the capture has them. Their parts follow by themselves.
fn restore(c: &Context, v: &View, tx: &mut Tx, e: &EnvRow) -> Result<(), Outcome> {
    let content = e.content(v).ok_or_else(|| refused("Changed", "nobody can read what the capture had"))?;
    let plan = format!("reset {} {}", e.id, e.number);
    let mut there = vec![];
    for k in &content {
        let space = e.space(&k.at).ok_or_else(|| refused("Changed", "a namespace is gone"))?;
        there.push(place_object(c, v, tx, e, k, space, &plan));
    }
    for o in e.objects(v) {
        // What is remembered of the test before goes too. A rollout that still watched would see that nothing runs during
        // the reset, call the version of the files bad, and go back to the patch of that test.
        if let Some(r) = v.row::<RolloutRow>(o.id.as_str()) {
            tx.drop_row(r);
        }
        if let Some(r) = v.row::<ScaleRow>(o.id.as_str()) {
            tx.drop_row(r);
        }
        if o.owner.is_none() && !there.contains(&o.id) {
            driver::order_delete_alone(tx, v, &o, &plan, false);
        } else if o.owner.is_some() && o.state == State::Wanted {
            let mut new = o.clone();
            not_yet(&mut new, tx.now);
            tx.save(Some(&o), &new);
        }
    }
    if let Some(mut s) = v.row::<SourceRow>(e.target().as_str())
        && !s.patches.is_empty()
    {
        s.patches.clear();
        tx.put(s);
    }
    if let Some(p) = v.row::<PatchRow>(e.target().as_str()) {
        tx.drop_row(p);
    }
    Ok(())
}
/// What was said of it before does not count: its programs have ended since. Whoever takes care of it says it anew.
fn not_yet(o: &mut Object, now: u64) {
    o.set_condition(Condition {
        name: "Ready".into(),
        answer: Answer::Unknown,
        reason: "Reset".into(),
        text: "it has just begun again".into(),
        fix: driver::BY_ITSELF.into(),
        since: now,
    });
}
/// Makes it, brings it back, or leaves it if it is already right.
pub(super) fn place_object(
    c: &Context,
    v: &View,
    tx: &mut Tx,
    e: &EnvRow,
    k: &Kept,
    space: &Id,
    plan: &str,
) -> Id {
    let label = format!("{}/{}", k.kind, k.name);
    let old = v.named(space, &label);
    let mut o = old.clone().unwrap_or_else(|| {
        new_object(c.db.world.id(), &k.kind, space.clone(), &k.name, k.spec.clone(), tx.now)
    });
    let changed = old.is_none() || o.spec != k.spec || o.state != State::Wanted;
    not_yet(&mut o, tx.now);
    if changed {
        o.origin = Origin { target: Some(e.target().clone()), by: String::new(), ..k.origin.clone() };
        (o.spec, o.state) = (k.spec.clone(), State::Wanted);
        if old.is_some() {
            o.spec_version += 1;
        }
        super::born(e, &mut o);
    }
    tx.save(old.as_ref(), &o);
    if changed {
        driver::begin(tx, v, &o.id, plan);
        if let Some(r) = v.row::<DetachedRow>(o.id.as_str()) {
            tx.drop_row(r);
        }
        tx.audit(
            Some(&o),
            if old.is_some() { "changed" } else { "created" },
            Value::map([("plan", plan.into())]),
        );
    }
    o.id
}
/// Everything of it goes. Disks and namespaces last, each past the gate.
fn leave(v: &View, tx: &mut Tx, e: EnvRow, plan: &str) -> Result<(), Outcome> {
    if e.stage == EnvStage::Leaving {
        return Ok(());
    }
    if let Some(r) = v.row::<ClosedRow>(e.id.as_str()) {
        tx.drop_row(r);
    }
    // Whoever deletes them closes them again, each for itself.
    for (o, _) in e.volumes(v) {
        if let Some(r) = v.row::<VolumeRow>(o.id.as_str()).filter(|r| r.closed_for.as_ref() == Some(&e.id)) {
            tx.put(VolumeRow { closed_for: None, closed: None, order: r.order + 1, ..r });
        }
    }
    for o in e.objects(v).into_iter().filter(|o| o.owner.is_none()) {
        driver::order_delete_alone(tx, v, &o, plan, false);
    }
    to(tx, EnvRow { lease: None, ..e }, EnvStage::Leaving);
    Ok(())
}
