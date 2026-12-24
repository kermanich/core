//! `Service`: copies, one stable address, and what a rollout decided about versions.
//!
//! `rollout::advance` says which versions run and how many copies each gets. This file makes that
//! true: it starts and stops copies. Compared with Kubernetes 1218fe6f,
//! pkg/controller/deployment/rolling.go: the same two limits for batches and the same care for copies
//! that do not work.
use super::{
    Context, Controller, call, change, ids, job, next, one_role, place,
    place::{Copy, Start},
    refused, retiring, set, wait, write,
};
use crate::{
    compile::{Compiled, compile},
    db::{CopyRow, NodeRow, RunState, View},
    loads::{Full, Need},
    refs,
    rollout::{self, Amount, Copies, Facts, Known, Report, RolloutRow, Rules, STARTS, Say, Stage},
    traffic,
};
use kermanich_model::{Id, Loss, Object, State, Value, units};
use kermanich_proto::{
    BoxFuture, Fault,
    change::ClaimKind,
    engine::{Effect, Next, Outcome, Perform, Reading, Step, Subject},
    health::{Measure, Question},
    node::{Assignment, EnvValue, FileContent},
    wire,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::Ipv4Addr,
};

/// `100.112.0.0/14`
const FIRST_ADDRESS: u32 = 0x6470_0000;
const ADDRESSES: u32 = 1 << 18;
/// Fewer requests say nothing good about a version.
const MIN_REQUESTS: u64 = 100;
/// Fewer requests say nothing bad about it either.
const EARLY_REQUESTS: u64 = 10;
const MAX_AGE_MS: u64 = 20_000;

pub struct Services;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    pub(crate) row: RolloutRow,
    /// Of the row, because it is not part of its content.
    rev: u64,
    pub(crate) facts: Facts,
    /// Nothing can start now, and why: the rest is kept as it is.
    blocked: Option<(String, bool)>,
    copies: Vec<Copy>,
    /// Its disk stays where it is, and so does its copy.
    writes: bool,
    /// Its disks can all go to another machine, and one has room (class `aws`).
    #[serde(default)]
    follows: bool,
    /// Versions that can still be started.
    templates: Vec<String>,
    names: Vec<String>,
    /// A copy that would stand better on another node.
    #[serde(default)]
    crowded: Option<Id>,
    /// Versions of a running rollout of which no other copy fits anywhere.
    #[serde(default)]
    full: BTreeMap<String, Full>,
}

impl Controller for Services {
    const KIND: &'static str = "Service";
    type Seen = Seen;
    fn look<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<Seen, Reading>> {
        Box::pin(async move {
            let v = c.db.view();
            let mut seen = look(c, &v, &s.object, s.now);
            // Asks OpenBao as well, so only when the answer counts.
            seen.facts.patched = patched(&v, &s.object, &seen.row) && crate::mode::look(c).await.is_test();
            Ok(seen)
        })
    }

    fn next(&self, s: &Subject, seen: Seen) -> Next {
        let step = decide(s, &seen);
        let mut n = next(s, step);
        let ready = seen.copies.iter().filter(|c| c.ready).count() as i64;
        let live = seen.copies.iter().filter(|c| c.live()).count() as i64;
        let row = &seen.row;
        let stable = row.stable.as_ref().map(|k| k.version.clone());
        let newest = row.run.as_ref().map(|r| r.to.version.clone());
        let version = stable.clone().or(newest).unwrap_or_default();
        for (k, x) in [("copies", live.into()), ("ready", ready.into()), ("version", version.into())] {
            set(&mut n.status, k, x);
        }
        set(&mut n.status, "names", Value::List(seen.names.iter().map(|x| x.as_str().into()).collect()));
        set(&mut n.status, "rollout", describe_rollout(row, seen.facts.wanted.as_ref().ok()));
        if let (Some(a), true) = (traffic::address(&s.object), stable.is_some()) {
            let mut keys = BTreeMap::from([
                ("host".into(), seen.names[0].as_str().into()),
                ("address".into(), a.to_string().into()),
            ]);
            if let Some(p) = traffic::ports(&s.object).first() {
                keys.insert("port".into(), i64::from(p.1).into());
            }
            n.connection = Some(one_role(keys));
        }
        n
    }

    fn act<'a>(&'a self, c: &'a Context, p: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            let (o, r) = (&p.subject.object, &p.call.request);
            let text = |k: &str| r.get(k).and_then(Value::as_text).unwrap_or_default();
            match p.call.step.as_str() {
                "start" => {
                    let count = r.get("count").and_then(Value::as_int).unwrap_or(0) as usize;
                    let version = text("version");
                    let s = Start { version, count, run: None, env: vec![], deadline_seconds: None };
                    match place::start(c, p, s, |_, _| Ok(())).await {
                        Outcome::Refused { fault, permanent } if fault.code == "NoRoom" => {
                            let rolls =
                                c.db.view().row::<RolloutRow>(o.id.as_str()).is_some_and(|r| r.run.is_some());
                            Outcome::Refused { fault: fault.fix(more_room(o, rolls)), permanent }
                        }
                        Outcome::Refused { mut fault, permanent } if fault.code == "OverLimit" => {
                            let rolls =
                                c.db.view().row::<RolloutRow>(o.id.as_str()).is_some_and(|r| r.run.is_some());
                            if rolls && self::count(o.spec.get("maxDown"), wanted_copies(o), false) == 0 {
                                fault.fix = format!(
                                    "`maxDown: 1` lets an old copy go before the new one starts. Or {}",
                                    fault.fix
                                );
                            }
                            Outcome::Refused { fault, permanent }
                        }
                        x => x,
                    }
                }
                "stop" | "delete" => {
                    let which = ids(r.get("copies"));
                    write(c, |v, tx| {
                        place::stop(v, tx, &which, text("why"));
                        Ok(())
                    })
                    .await
                }
                // From now on it is replaced like a copy whose node is being emptied.
                "move" => {
                    let id = Id::parse(text("copy"));
                    write(c, |v, tx| {
                        if let Some(x) = id.as_ref().and_then(|i| v.copy(i)).filter(|x| x.stop.is_none()) {
                            tx.put(CopyRow { moving: true, ..x });
                        }
                        Ok(())
                    })
                    .await
                }
                "clear" => {
                    write(c, |v, tx| {
                        let row = v.row::<RolloutRow>(o.id.as_str()).unwrap_or_default();
                        place::clear(v, tx, o, &row.versions());
                        Ok(())
                    })
                    .await
                }
                "rollout" => {
                    let new = r.get("row").and_then(|x| x.parse::<RolloutRow>().ok());
                    let Some(new) = new else { return refused("Bug", "the rollout cannot be read") };
                    let was = r.get("rev").and_then(Value::as_int).unwrap_or(0) as u64;
                    write(c, |v, tx| {
                        let rev = v.row::<RolloutRow>(o.id.as_str()).map_or(0, |x| x.rev);
                        if rev != was {
                            return Ok(()); // Decided on an old picture, or written already. Look again.
                        }
                        // The same program with the secrets of today has no template yet.
                        if let Some(t) = new.stable.as_ref().and_then(|s| refresh(v, o, &s.version))
                            && new.versions().contains(&t.version)
                            && v.template(&o.id, &t.version).is_none()
                        {
                            tx.put_template(&o.id, &t.version, &t);
                        }
                        tx.audit(Some(o), "rollout", Value::map([("now", text("say").into())]));
                        tx.put(RolloutRow { rev, ..new.clone() });
                        Ok(())
                    })
                    .await
                }
                "job" => {
                    let id = c.db.world.id();
                    write(c, |v, tx| {
                        let Some(j) = v.named(&o.namespace, text("job")) else {
                            return Err(refused("JobMissing", format!("{} does not exist", text("job"))));
                        };
                        if v.run_of(&j.id, text("cause")).is_some() {
                            return Ok(());
                        }
                        match job::begin(v, tx, &j, &id, text("cause"), vec![]) {
                            // Several services may name the same job. The others go first: that is no fault.
                            Err(Outcome::Refused { fault, .. }) if fault.code == "StillRunning" => {
                                let why = format!("waits for another run of {} to end", text("job"));
                                Err(Outcome::Working { why, after_seconds: 2 })
                            }
                            x => x.map(drop),
                        }
                    })
                    .await
                }
                "address" => give_address(c, &o.id).await,
                other => refused("Bug", format!("unknown step {other}")),
            }
        })
    }
}

/// What helps when another copy fits nowhere.
fn more_room(o: &Object, rolls: bool) -> String {
    let always = "lower `resources`, stop something else or add a machine";
    match count(o.spec.get("maxDown"), wanted_copies(o), false) {
        _ if !rolls => always.into(),
        0 => format!("`maxDown: 1` lets an old copy go before the new one starts. Or {always}"),
        _ => format!("no old copy leaves enough room on its machine, so `maxDown` does not help. {always}"),
    }
}
fn wanted_copies(o: &Object) -> usize {
    o.spec.get("copies").and_then(Value::as_int).unwrap_or(1) as usize
}
/// The same template with today's versions of its secrets, if that makes a difference.
fn refresh(v: &View, o: &Object, version: &str) -> Option<Assignment> {
    let old = v.template(&o.id, version)?;
    let mut new = old.clone();
    each_secret(&mut new, &mut |s| {
        if let Some(x) = v.object(&s.secret).filter(|x| x.state == State::Wanted) {
            s.version = s.version.max(crate::courier::version(&x));
        }
    });
    if new == old {
        return Some(old);
    }
    new.version = Value::text(format!("{}/{}", base(&new), digest(&new))).digest()[..16].to_owned();
    Some(new)
}
fn each_secret(a: &mut Assignment, f: &mut dyn FnMut(&mut kermanich_proto::secrets::VersionRef)) {
    a.secrets.iter_mut().for_each(&mut *f);
    for c in &mut a.containers {
        for (_, e) in &mut c.env {
            if let EnvValue::Secret { what, .. } = e {
                f(what);
            }
        }
        for x in &mut c.files {
            if let FileContent::Secret { what, .. } = &mut x.content {
                f(what);
            }
        }
    }
}
fn digest(a: &Assignment) -> String {
    Value::Bytes(wire::encode(a).expect("a template can always be written")).digest()[..16].to_owned()
}
/// Names a template without the versions of its secrets.
fn base(a: &Assignment) -> String {
    let mut a = a.clone();
    a.version.clear();
    each_secret(&mut a, &mut |s| s.version = 0);
    digest(&a)
}

/// How long a version is watched before it is stable. The next one waits for the end of that.
pub fn watch_ms(o: &Object) -> u64 {
    duration(&o.spec, "rollout.watch", 1_800_000)
}
/// How many copies should run now.
pub fn wanted(v: &View, o: &Object, now: u64) -> usize {
    let claims = v.claims(&o.id, now).into_iter();
    let least = claims.filter(|c| c.0 == ClaimKind::Scale).map(|c| c.1).max().unwrap_or(0);
    number(v, o).max(least.min(most(o))) as usize
}
/// What nobody may go beyond, whatever they claim. Without a `scale` the largest number that a file may have.
pub fn most(o: &Object) -> u32 {
    bounds(o).map_or(10_000, |b| b.1)
}
/// The same without what people claim.
pub fn number(v: &View, o: &Object) -> u32 {
    let fixed = o.spec.get("copies").and_then(Value::as_int).unwrap_or(1) as u32;
    match bounds(o) {
        Some((min, max)) => {
            let n = v.row::<crate::scale::ScaleRow>(o.id.as_str()).map_or(fixed, |r| r.copies);
            n.clamp(min, max)
        }
        None => fixed,
    }
}
/// Least and most copies, when the load decides.
pub fn bounds(o: &Object) -> Option<(u32, u32)> {
    let n = |k| o.spec.get(k).and_then(Value::as_int).map(|i| i as u32);
    Some((n("scale.min")?, n("scale.max")?))
}
/// This version is watched, and a patch lies over its target, or one ended since the watch began.
pub(crate) fn patched(v: &View, o: &Object, row: &RolloutRow) -> bool {
    let Some(target) =
        o.origin.target.as_ref().filter(|_| row.run.as_ref().is_some_and(|r| r.stage == Stage::Watch))
    else {
        return false;
    };
    v.row::<crate::db::SourceRow>(target.as_str()).is_some_and(|s| !s.patches.is_empty())
        || v.row::<crate::patch::PatchRow>(target.as_str()).is_some_and(|p| p.rev > row.rev)
}
/// Everything that a decision about this service needs. Changes nothing.
pub(crate) fn look(c: &Context, v: &View, o: &Object, now: u64) -> Seen {
    let compiled = compile(v, o, &c.installation);
    let writes = compiled.as_ref().is_ok_and(|c| !c.writes.is_empty());
    let wanted_version = compiled
        .as_ref()
        .map(|x| Known { version: x.template.version.clone(), base: base(&x.template) })
        .map_err(|b| b.text.clone());
    let blocked = compiled.as_ref().err().map(|b| (b.text.clone(), b.later));
    let copies = Copy::all(v, &o.id, now);
    let row = v.row::<RolloutRow>(o.id.as_str()).unwrap_or_else(|| begin(o, v, &copies));
    let want = wanted(v, o, now);
    let extra = count(o.spec.get("maxExtra"), want, true).max(1);

    let mut by_version: BTreeMap<String, Copies> = BTreeMap::new();
    for x in copies.iter().filter(|c| c.live()) {
        let e = by_version.entry(x.version.clone()).or_default();
        e.add(x.ready, x.ready_since, x.restarts, x.id.millis());
        if !x.ready && e.trouble.is_empty() {
            e.trouble = x.trouble();
            let row = v.copy(&x.id);
            let last = row.as_ref().and_then(|r| r.last_output.lines().rev().find(|l| !l.trim().is_empty()));
            if let Some(l) = last {
                e.trouble += &format!(". Last output: {l}");
            }
        }
    }
    let back = row.run.as_ref().map_or(0, |r| back_since(v, o, r.started, now));
    let reports = match &row.run {
        Some(r) => {
            let both = [Some(&r.to), r.from.as_ref()].into_iter().flatten();
            let times = (r.started.max(back), r.since);
            both.map(|k| (k.version.clone(), reports(c, v, o, &k.version, times, now))).collect()
        }
        None => BTreeMap::new(),
    };
    let stage_jobs = |list: &str, name: &str| -> Vec<(String, Option<RunState>)> {
        let jobs =
            o.spec.get("rollout").and_then(|r| r.get(list)).and_then(Value::as_list).unwrap_or_default();
        let one = |(i, j): (usize, &Value)| {
            let label = j.get("run").and_then(Value::as_text).unwrap_or_default().to_owned();
            let run = row.run.as_ref().and_then(|r| {
                let job = v.named(&o.namespace, &label)?;
                let id = v.run_of(&job.id, &format!("rollout:{}:{name}:{i}", r.id))?;
                // A run that was cleared away long ago has ended, and we have seen how.
                Some(
                    v.row::<crate::db::RunRow>(&format!("{}/{id}", job.id))
                        .map_or(RunState::Unknown, |r| r.state),
                )
            });
            (label, run)
        };
        jobs.iter().enumerate().map(one).collect()
    };
    let stable = row.stable.as_ref().map(|s| s.version.clone());
    let fresh = stable.as_deref().and_then(|s| refresh(v, o, s));
    let templates = v.templates(&o.id);
    let has = |k: ClaimKind| v.claims(&o.id, now).iter().any(|c| c.0 == k);
    let (confirmed, refused) = c.nodes.confirmed(row.rev);
    let full = full(c, v, o, &row, &copies, compiled.as_ref().ok(), now);
    let no_room = row.run.as_ref().and_then(|r| full.get(&r.to.version)).filter(|f| !f.soon);
    let facts = Facts {
        now,
        up_since: c.up_since.max(back.min(now)),
        spread_ms: spread(v, o, c.up_since, now),
        wanted: wanted_version,
        fresh: fresh.map(|t| Known { version: t.version.clone(), base: base(&t) }),
        previous_there: row.previous.as_ref().is_some_and(|p| templates.contains(&p.version)),
        rules: rules(o, writes),
        want,
        extra,
        down: count(o.spec.get("maxDown"), want, false),
        copies: by_version,
        confirmed,
        refused,
        reports,
        before: stage_jobs("before", "before"),
        after: stage_jobs("after", "after"),
        paused: has(ClaimKind::Pause),
        frozen: has(ClaimKind::Freeze),
        no_room: no_room.map(|f| f.why.clone()),
        patched: false,
    };
    let calm = row.run.is_none() && !facts.frozen && !facts.rules.one_only;
    let follows = writes
        && copies.iter().any(|c| c.away)
        && compiled.as_ref().is_ok_and(|x| x.writes.iter().all(|id| super::volume::can_move(c, v, id, now)));
    Seen {
        crowded: compiled.ok().filter(|_| calm).and_then(|t| crowded(c, o, &copies, &t)),
        full,
        rev: row.rev,
        row,
        facts,
        blocked,
        copies,
        writes,
        follows,
        templates,
        names: traffic::names(v, o, &c.installation),
    }
}
/// So long after a machine has started again, what ran on it is no excuse any more.
const EXCUSED_MS: u64 = 600_000;
/// Callers and proxies notice a little later that something is there again, and numbers come every 5 s.
const SETTLE_MS: u64 = 15_000;
/// From when on failed requests speak against a version. A machine that has a copy of this service, or of
/// something that it uses, may start again in the middle of a rollout. What fails until all of that is back
/// is nobody's fault, and the time to prove itself begins anew. 0: nothing of the kind has happened.
///
/// A database that falls over on a machine that stays up excuses nothing: the version may have caused it.
/// Compared with Flagger 69b129fb, pkg/controller/scheduler.go: it judges only while the old version is
/// ready, and wants several bad looks. Argo Rollouts 0c1c2cd9, analysis/analysis.go, has `initialDelay`
/// and `failureLimit`. Both would let a really bad version serve longer.
fn back_since(v: &View, o: &Object, started: u64, now: u64) -> u64 {
    let (mut open, mut seen, mut back) = (vec![o.clone()], BTreeSet::new(), 0);
    while let Some(x) = open.pop() {
        if !seen.insert(x.id.clone()) {
            continue;
        }
        for c in v.copies(&x.id).iter().filter(|c| c.stop.is_none() && c.run.is_none() && !c.lost) {
            let booted = v.row::<NodeRow>(c.node.as_str()).map_or(0, |n| n.booted);
            // One that was made afterwards was not there to be missed.
            if booted > started && c.created < booted {
                let ready = if c.ready { c.ready_since.max(booted) } else { now };
                back = back.max(ready.min(booted + EXCUSED_MS) + SETTLE_MS);
            }
        }
        open.extend(refs::uses(&x.kind, &x.spec).iter().filter_map(|(_, r)| v.named(&x.namespace, r)));
        // The server of a database is an object of its own.
        open.extend(v.children(&x.id));
    }
    back
}
/// For each version that a rollout splits the copies between: whether no other copy of it fits.
fn full(
    c: &Context,
    v: &View,
    o: &Object,
    row: &RolloutRow,
    copies: &[Copy],
    compiled: Option<&Compiled>,
    now: u64,
) -> BTreeMap<String, Full> {
    if row.run.is_none() {
        return BTreeMap::new();
    }
    let one = |p: &rollout::Part| {
        let stored = || v.template(&o.id, &p.version).map(place::from_template);
        let t = compiled.filter(|c| c.template.version == p.version).cloned().or_else(stored)?;
        let others = copies.iter().filter(|c| c.live() && c.version != p.version);
        let others: Vec<Id> = others.map(|c| c.id.clone()).collect();
        // With a disk it goes where the disk is, and then only one version runs at a time anyway.
        let f = place::full(c, o, &t, None, &others, now).filter(|_| t.template.volumes.is_empty())?;
        Some((p.version.clone(), f))
    };
    row.split.iter().filter_map(one).collect()
}
/// What build 1 left behind: the version that ran with all its copies.
fn begin(o: &Object, v: &View, copies: &[Copy]) -> RolloutRow {
    let good = o.engine_state.get("good").and_then(Value::as_text);
    let known = good.filter(|g| copies.iter().any(|c| c.live() && c.version == **g));
    let known = known.and_then(|g| Some(Known { version: g.into(), base: base(&v.template(&o.id, g)?) }));
    let split =
        known.iter().map(|k| rollout::Part { version: k.version.clone(), weight: None, copies: Amount::All });
    RolloutRow { object: o.id.to_string(), split: split.collect(), stable: known, ..RolloutRow::default() }
}
/// After a restart of the core, at most a tenth of the rollouts go on in one minute.
fn spread(v: &View, o: &Object, up_since: u64, now: u64) -> u64 {
    if now > up_since + 20 * 60_000 {
        return 0;
    }
    let running: Vec<String> =
        v.rows::<RolloutRow>("").into_iter().filter(|r| r.run.is_some()).map(|r| r.object).collect();
    let mine = running.iter().position(|x| x == o.id.as_str()).unwrap_or(0);
    let per_minute = running.len().div_ceil(10).max(10);
    (mine / per_minute) as u64 * 60_000
}
/// Two versions may never run at once, as far as the definition tells.
pub fn one_only(o: &Object) -> bool {
    o.spec.get("oneVersionOnly") == Some(&Value::Bool(true))
}
pub fn rules(o: &Object, writes: bool) -> Rules {
    let steps = o.spec.get("rollout.steps").and_then(Value::as_list).unwrap_or_default();
    let one_only = writes || one_only(o);
    let on_failure = o.spec.get("rollout.onFailure").and_then(Value::as_text);
    Rules {
        steps: steps.iter().filter_map(|s| units::share(s.as_text()?)).map(|p| p as u32).collect(),
        first_ms: duration(&o.spec, "rollout.firstCopyFor", 60_000),
        hold_ms: duration(&o.spec, "rollout.hold", 300_000),
        watch_ms: watch_ms(o),
        deadline_ms: duration(&o.spec, "rollout.deadline", 600_000),
        go_back: on_failure.map_or(!writes, |f| f == "goBack"),
        one_only,
    }
}
/// `1%` or `0.25%` in millionths.
pub fn millionths(t: &str) -> Option<u64> {
    let t = t.strip_suffix('%')?;
    let (whole, part) = t.split_once('.').unwrap_or((t, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || part.len() > 4 || !digits(whole) || !digits(part) {
        return None;
    }
    let part: u64 = format!("{part:0<4}").parse().ok()?;
    whole.parse::<u64>().ok().filter(|w| *w <= 100).map(|w| w * 10_000 + part)
}
/// What is checked, with its limits.
fn limits(o: &Object) -> Vec<(Measure, u64)> {
    if !traffic::ports(o).iter().any(|p| p.3 == "http" || p.3 == "grpc") {
        return vec![];
    }
    let mut out = vec![(Measure::Errors, 10_000)];
    let Some(list) = o.spec.get("rollout.checks").and_then(Value::as_list) else { return out };
    if list.is_empty() {
        return vec![]; // Somebody wrote `checks: []`: only the copies count.
    }
    for c in list {
        if let Some(m) = c.get("errorRate.max").and_then(Value::as_text).and_then(millionths) {
            out[0].1 = m;
        }
        if let Some(t) = c.get("time.max").and_then(Value::as_text).and_then(units::duration) {
            out.push((Measure::Time, t));
        }
    }
    out
}
fn reports(
    c: &Context,
    v: &View,
    o: &Object,
    version: &str,
    (started, since): (u64, u64),
    now: u64,
) -> Vec<Report> {
    let nodes = c.nodes.expected(v);
    let book = c.nodes.health.lock().unwrap();
    let report = |(measure, limit)| {
        let q = |window_ms: u64, min_events| Question {
            object: o.id.clone(),
            version: version.into(),
            reporters: nodes.len() as u32,
            measure,
            window_ms,
            max_age_ms: MAX_AGE_MS,
            min_events,
        };
        // What the version did in an earlier try says nothing about this one.
        let run = now.saturating_sub(started);
        let whole = q(now.saturating_sub(since).clamp(30_000, 900_000).min(run), MIN_REQUESTS);
        let answer = book.ask(&whole, &nodes, now);
        let early = book.ask(&q(run.min(60_000), EARLY_REQUESTS), &nodes, now);
        Report { measure, limit, quiet: answer.is_quiet(&whole), answer, early }
    };
    limits(o).into_iter().map(report).collect()
}

pub async fn give_address(c: &Context, id: &Id) -> Outcome {
    let from = c.db.world.below(u64::from(ADDRESSES)) as u32;
    write(c, |v, tx| {
        let Some(o) = v.object(id) else { return Ok(()) };
        if traffic::address(&o).is_some() {
            return Ok(());
        }
        // Addresses that end in 0 or 255 confuse some programs.
        let all = (0..ADDRESSES).map(|i| Ipv4Addr::from(FIRST_ADDRESS + (from + i) % ADDRESSES));
        let Some(a) = all.filter(|a| !matches!(a.octets()[3], 0 | 255)).find(|a| !v.address_taken(*a)) else {
            return Err(refused("NoAddress", "all service addresses are in use"));
        };
        tx.take_address(a, id);
        let mut new = o.clone();
        set(&mut new.status, "address", a.to_string().into());
        tx.save(Some(&o), &new);
        Ok(())
    })
    .await
}

/// How long a copy stays where it is before it may move for a better spread.
const STAY_MS: u64 = 600_000;
/// The same when the copies are on fewer machines than they could be: then the next machine that breaks
/// takes more of them than it has to. The other machine must have been there for as long, so that one that
/// comes and goes gets nothing.
const STAY_SHORT_MS: u64 = 60_000;
/// The youngest copy on the node that has too many. Only when all is calm: spreading is never worth a
/// second change at the same time.
fn crowded(c: &Context, o: &Object, copies: &[Copy], t: &Compiled) -> Option<Id> {
    let now = c.db.world.now();
    if copies.len() < 2 || !t.writes.is_empty() || !copies.iter().all(|x| x.live() && x.ready && !x.away) {
        return None;
    }
    let need = Need::of(o, &t.template.version, t.cpu_milli, t.memory);
    let loads = c.db.loads();
    let (node, there_since) = loads.crowded(&need, now)?;
    let on: BTreeSet<&Id> = copies.iter().filter_map(|x| x.node.as_ref()).collect();
    let zones: BTreeSet<&str> = copies.iter().map(|x| x.zone.as_str()).filter(|z| !z.is_empty()).collect();
    let few = zones.len() < copies.len().min(loads.open_zones(&need, now));
    let stay = if few { STAY_SHORT_MS } else { stay(on.len(), copies.len(), loads.open(&need, now)) };
    let latest = copies.iter().map(|x| x.ready_since).max().unwrap_or(now).max(there_since);
    if latest + stay > now {
        return None;
    }
    let there = copies.iter().filter(|x| x.node.as_ref() == Some(&node) && x.version == t.template.version);
    there.max_by_key(|x| &x.id).map(|x| x.id.clone())
}
/// `on`: machines that the copies are on. `open`: machines that take copies.
fn stay(on: usize, copies: usize, open: usize) -> u64 {
    if on < copies.min(open) { STAY_SHORT_MS } else { STAY_MS }
}

fn list(c: &[&Copy]) -> Value {
    Value::List(c.iter().map(|c| c.id.as_str().into()).collect())
}
fn stop(c: &[&Copy], why: &str) -> Step {
    change("stop", Value::map([("copies", list(c)), ("why", why.into())]))
}
fn start(version: &str, count: usize) -> Step {
    let r = Value::map([("version", version.into()), ("count", (count as i64).into())]);
    call("start", Effect::Create, Loss::Nothing, r)
}
fn duration(spec: &Value, path: &str, default: u64) -> u64 {
    spec.get(path).and_then(Value::as_text).and_then(units::duration).unwrap_or(default)
}
/// A number or a share of the copies.
pub fn count(v: Option<&Value>, of: usize, up: bool) -> usize {
    match v {
        Some(Value::Int(i)) => *i as usize,
        Some(Value::Text(t)) => match units::share(t) {
            Some(p) if up => (of * p as usize).div_ceil(100),
            Some(p) => of * p as usize / 100,
            None => t.parse().unwrap_or(0),
        },
        _ => 0,
    }
}

/// The whole logic, as a pure function.
fn decide(s: &Subject, seen: &Seen) -> Step {
    let o = &s.object;
    if seen.copies.iter().any(|c| c.over) {
        return change("clear", Value::Null);
    }
    let live: Vec<&Copy> = seen.copies.iter().filter(|c| c.live()).collect();
    let stopping = seen.copies.len() - live.len();
    if retiring(s) {
        return match (live.len(), stopping) {
            (0, 0) => Step::Gone,
            (0, n) => wait(60, format!("waits until {n} copies have stopped")),
            _ => {
                let r = Value::map([("copies", list(&live)), ("why", "the service is being deleted".into())]);
                call("delete", Effect::Delete, Loss::Nothing, r)
            }
        };
    }
    if !traffic::ports(o).is_empty() && traffic::address(o).is_none() {
        return call("address", Effect::Create, Loss::Nothing, Value::Null);
    }
    let (row, say) = rollout::advance(&seen.row, &seen.facts, &o.id);
    if row != seen.row {
        let text = match &say {
            Say::Wait(t) | Say::Trouble(t, _) => t.as_str(),
            _ => "",
        };
        let row = Value::from_typed(&row).expect("plain data");
        let r = [("row", row), ("rev", (seen.rev as i64).into()), ("say", text.into())];
        return change("rollout", Value::map(r));
    }
    let copies = if row.split.len() > 1 {
        several(seen, &live)
    } else {
        row.split.first().and_then(|p| batches(seen, &p.version, &live, stopping))
    };
    if let Some(step) = copies {
        return step;
    }
    if let (None, Some((why, later))) = (&row.run, &seen.blocked) {
        return if *later {
            wait(60, why.clone())
        } else {
            failed("CannotStart", why, "correct the object and commit")
        };
    }
    let (want, ready) = (seen.facts.want, live.iter().filter(|c| c.ready).count());
    let first = || {
        let on_lost = || seen.copies.iter().find(|c| c.lost()).map(|c| format!(": {}", c.trouble()));
        live.iter()
            .find(|c| !c.ready)
            .map(|c| format!(": {}", c.trouble()))
            .or_else(on_lost)
            .unwrap_or_default()
    };
    match say {
        Say::Job(job, cause) => {
            change("job", Value::map([("job", job.as_str().into()), ("cause", cause.as_str().into())]))
        }
        Say::Trouble(text, fix) => failed("RolloutStopped", &text, &fix),
        // All copies run the new version. That it is watched shows in the status.
        Say::Wait(_) if row.run.as_ref().is_some_and(|r| matches!(r.stage, Stage::Watch | Stage::After)) => {
            if ready < want {
                wait(10, format!("{ready} of {want} copies are ready{}", first()))
            } else {
                settled(10)
            }
        }
        Say::Wait(text) => wait(5, text),
        Say::Calm if ready < want => {
            let text = format!("{ready} of {want} copies are ready{}", first());
            match live.iter().find(|c| !c.ready && c.restarts >= STARTS) {
                Some(_) => failed("CopiesFail", &text, "`kermanich logs` shows their output"),
                None => wait(60, text),
            }
        }
        Say::Calm => match &seen.crowded {
            Some(id) => change("move", Value::map([("copy", id.as_str().into())])),
            // Nothing tells us that a machine has come, so whoever waits for one looks more often.
            None => {
                let on: BTreeSet<&Id> = live.iter().filter_map(|c| c.node.as_ref()).collect();
                settled(if on.len() < live.len() { 60 } else { 300 })
            }
        },
    }
}
fn settled(recheck_seconds: u32) -> Step {
    Step::Settled { recheck_seconds }
}
/// Can a copy of this version be started?
fn startable(seen: &Seen, version: &str) -> bool {
    seen.templates.iter().any(|t| t == version)
        || seen.facts.wanted.as_ref().is_ok_and(|w| w.version == version)
}
/// Two versions side by side, each with its number of copies.
fn several(seen: &Seen, live: &[&Copy]) -> Option<Step> {
    let counts = seen.row.counts(seen.facts.want, seen.facts.extra);
    let others: Vec<&Copy> =
        live.iter().copied().filter(|c| !counts.iter().any(|x| x.0 == c.version)).collect();
    if !others.is_empty() {
        return Some(stop(&others, "its version is not part of the rollout any more"));
    }
    let mine = |v: &str| live.iter().copied().filter(|c| c.version == *v).collect::<Vec<&Copy>>();
    for (v, n) in &counts {
        let all = mine(v);
        if all.len() > *n && (all.iter().any(|c| c.away) || seen.writes) {
            if let Moved::Stop(go) = moved(&all, *n) {
                return Some(stop(&go, "another node takes its place"));
            }
        } else if all.len() > *n {
            return Some(stop(&surplus(all, *n), "the other version takes its place"));
        }
    }
    let to = seen.row.run.as_ref().map(|r| r.to.version.as_str());
    let lacks = |(v, n): &&(String, usize)| mine(v).len() < *n && startable(seen, v);
    // The new version first: room that an old copy left is meant for it.
    let mut lacking: Vec<&(String, usize)> = counts.iter().filter(lacks).collect();
    lacking.sort_by_key(|x| Some(x.0.as_str()) != to);
    for (v, n) in lacking {
        match seen.full.get(v) {
            None => return Some(start(v, n - mine(v).len())),
            Some(f) if Some(v.as_str()) == to => {
                let old: Vec<&Copy> = live.iter().copied().filter(|c| c.version != *v).collect();
                return Some(make_room(seen, f, live, &old).unwrap_or_else(|| start(v, n - mine(v).len())));
            }
            // An old copy that went to make room does not come back.
            Some(_) => {}
        }
    }
    let leaving = |v: &str| mine(v).iter().filter(|c| c.away).count();
    let (v, _) = counts
        .iter()
        .find(|(v, n)| leaving(v) > 0 && mine(v).len() == *n && !seen.writes && startable(seen, v))?;
    Some(start(v, leaving(v)))
}
/// Another copy fits nowhere, so an old one goes first, as far as `maxDown` allows. `None`: it does not.
fn make_room(seen: &Seen, f: &Full, live: &[&Copy], old: &[&Copy]) -> Option<Step> {
    if f.soon {
        return Some(wait(5, "there is no room for another copy until those that are ending have gone"));
    }
    if rollout::is_off(rollout::Rule::MakeRoom) {
        return None;
    }
    let least = seen.facts.want.saturating_sub(seen.facts.down);
    let ready = live.iter().filter(|c| c.ready).count();
    let mut can = old.iter().copied().filter(|c| f.instead.contains(&c.id));
    let go = can.clone().find(|c| !c.ready).or_else(|| can.next().filter(|_| ready > least))?;
    Some(stop(&[go], "there is no room for one copy more, and `maxDown` allows one less"))
}
enum Moved<'a> {
    Stop(Vec<&'a Copy>),
    /// Replacements are not ready yet.
    Waits,
}
/// More copies than `keep`, and some of them have to leave their node: each stays until its
/// replacement serves.
fn moved<'a>(all: &[&'a Copy], keep: usize) -> Moved<'a> {
    let go = surplus(all.to_vec(), keep);
    let ready = |l: &[&Copy]| l.iter().filter(|c| c.ready).count();
    match ready(all) - ready(&go) >= keep {
        true => Moved::Stop(go),
        false => Moved::Waits,
    }
}
/// Those to stop: first the ones whose node is being emptied, then those that do not serve. Then from the
/// fullest zone and there from the fullest node, and of those the youngest.
fn surplus(all: Vec<&Copy>, keep: usize) -> Vec<&Copy> {
    let mut go = vec![];
    let mut zones: BTreeMap<&str, usize> = BTreeMap::new();
    let mut nodes: BTreeMap<Option<&Id>, usize> = BTreeMap::new();
    for c in &all {
        *zones.entry(&c.zone).or_default() += 1;
        *nodes.entry(c.node.as_ref()).or_default() += 1;
    }
    let first = |c: &Copy| (!c.away, c.ready);
    type ByNode<'a> = BTreeMap<Option<&'a Id>, Vec<&'a Copy>>;
    let mut kinds: BTreeMap<(bool, bool), ByNode> = BTreeMap::new();
    let left = all.len() - keep;
    for c in all {
        kinds.entry(first(c)).or_default().entry(c.node.as_ref()).or_default().push(c);
    }
    for mut on in kinds.into_values() {
        on.values_mut().for_each(|l| l.sort_by(|a, b| a.id.cmp(&b.id)));
        while go.len() < left {
            let mut fullest = None;
            for (n, l) in &on {
                let Some(c) = l.last() else { continue };
                fullest = fullest.max(Some((zones[c.zone.as_str()], nodes[n], &c.id, *n)));
            }
            let Some((.., node)) = fullest else { break };
            let c = on.get_mut(&node).and_then(Vec::pop).expect("it was just seen");
            *zones.get_mut(c.zone.as_str()).expect("counted") -= 1;
            *nodes.get_mut(&node).expect("counted") -= 1;
            go.push(c);
        }
    }
    go
}
/// All copies get one version, with at most `maxExtra` more and `maxDown` less than wanted.
fn batches(seen: &Seen, target: &str, live: &[&Copy], stopping: usize) -> Option<Step> {
    let (want, extra) = (seen.facts.want, seen.facts.extra);
    let (new, mut old): (Vec<&Copy>, Vec<&Copy>) = live.iter().partition(|c| c.version == target);
    let one_only = seen.facts.rules.one_only;
    let mut kept = 0;
    let full = seen.full.get(target);
    // A quick way back is worth less than getting on.
    let crammed = full.is_some() && new.len() < want;
    if let Some(k) = seen.row.keep.as_ref().filter(|_| !one_only && want > 0 && !crammed) {
        old.retain(|c| {
            let stays = c.version == *k && c.ready && kept < extra;
            kept += usize::from(stays);
            !stays
        });
    }
    if new.len() > want {
        if !new.iter().any(|c| c.away) {
            return Some(stop(&surplus(new.clone(), want), "fewer copies are wanted"));
        }
        if let Moved::Stop(go) = moved(&new, want) {
            return Some(stop(&go, "another node takes its place"));
        }
        // One that does not get ready must not keep the others from going on.
        if old.is_empty() && new.iter().all(|c| !c.away || c.ready) {
            let bad = new.iter().find(|c| !c.ready).map_or_else(String::new, |c| c.trouble());
            return Some(wait(
                30,
                format!("copies move to another node, and their replacements get ready: {bad}"),
            ));
        }
    }
    if want == 0 && !old.is_empty() {
        return Some(stop(&old, "scaled to zero"));
    }
    if !old.is_empty() && one_only {
        return Some(stop(&old, "only one version may run at a time"));
    }
    if let Some(bad) = &seen.row.avoid
        && traffic::enough(live.iter().filter(|c| c.ready && c.version != *bad).count(), want)
    {
        // Nobody sends it anything any more.
        let go: Vec<&Copy> = old.iter().copied().filter(|c| c.version == *bad).collect();
        if !go.is_empty() {
            return Some(stop(&go, "its version was rejected"));
        }
    }
    // A copy on a lost machine may still run there. One of the same version may start all the same: never two
    // versions is what was asked for. It has no disk, or it would not be among those that stop (`loss::leave`).
    let held = seen.copies.iter().any(|c| !c.live() && !(c.lost() && c.version == target));
    let may = startable(seen, target) && !(one_only && held);
    if old.is_empty() {
        if new.len() < want {
            return may.then(|| start(target, want - new.len()));
        }
        let leaving: Vec<&Copy> = new.iter().copied().filter(|c| c.away).collect();
        if seen.follows && !leaving.is_empty() {
            return Some(stop(&leaving, "its node is being emptied, and its disk goes to another one"));
        }
        if leaving.is_empty() || seen.writes || new.len() > want {
            return None;
        }
        if one_only {
            return Some(stop(&leaving, "its node is being emptied, and only one may run at a time"));
        }
        return may.then(|| start(target, leaving.len()));
    }
    let least = want.saturating_sub(seen.facts.down);
    let ready_new = new.iter().filter(|c| c.ready).count();
    let mut ready_old: Vec<&Copy> = old.iter().copied().filter(|c| c.ready).collect();
    if let Some(f) = full {
        ready_old.sort_by_key(|c| !f.instead.contains(&c.id));
    }
    let spare = (ready_new + ready_old.len() + kept).saturating_sub(least);
    // Old copies that do not serve go first: nobody misses them. New ones that are not ready yet
    // count as missing, so that they cannot push out old ones that may come back.
    let unready_new = new.len() - ready_new;
    let room = live.len().saturating_sub(least + unready_new);
    let mut go: Vec<&Copy> = old.iter().copied().filter(|c| !c.ready).take(room).collect();
    go.extend(ready_old.iter().take(spare));
    if !go.is_empty() {
        return Some(stop(&go, "replaced by a new version"));
    }
    let add = want.saturating_sub(new.len()).min((want + extra).saturating_sub(live.len() + stopping));
    if add > 0 && full.is_some_and(|f| f.soon) {
        return Some(wait(5, "there is no room for another copy until those that are ending have gone"));
    }
    (add > 0 && may).then(|| start(target, add))
}
fn failed(code: &str, text: &str, fix: &str) -> Step {
    Step::Failed(Fault::new(code, text).fix(fix))
}
/// `wanted`: what the files ask for now.
fn describe_rollout(r: &RolloutRow, wanted: Option<&rollout::Known>) -> Value {
    let text = |s: &str| Value::text(s);
    let mut m = vec![("last", text(&r.last))];
    if let Some(x) = &r.run {
        let from = x.from.as_ref().map_or(Value::Null, |f| text(&f.version));
        m.extend([
            ("id", text(&x.id)),
            ("to", text(&x.to.version)),
            ("from", from),
            ("stage", text(&format!("{:?}", x.stage))),
            ("step", (x.step as i64).into()),
            ("since", (x.since as i64).into()),
        ]);
        let next = wanted.filter(|w| w.version != x.to.version && r.rejected.iter().all(|b| !b.hits(w)));
        m.extend(next.map(|w| ("follows", text(&w.version))));
    }
    let split = r.split.iter().map(|p| {
        let w = p.weight.map_or(Value::Null, |w| i64::from(w).into());
        Value::map([("version", text(&p.version)), ("weight", w)])
    });
    m.push(("split", Value::List(split.collect())));
    let rejected = r.rejected.iter().map(|x| {
        Value::map([("version", text(&x.version)), ("why", text(&x.why)), ("at", (x.at as i64).into())])
    });
    m.push(("rejected", Value::List(rejected.collect())));
    Value::map(m)
}

/// Keeps only what `Copies` shows to people.
pub fn describe(c: &CopyRow, node: &str) -> Value {
    let state = match (&c.stop, c.phase) {
        (Some(_), _) => "Stopping".into(),
        (None, None) => "Assigned".into(),
        (None, Some(p)) => format!("{p:?}"),
    };
    Value::map([
        ("id", c.id.as_str().into()),
        ("version", c.version.as_str().into()),
        ("node", node.into()),
        ("state", state.into()),
        ("ready", c.serves().into()),
        ("address", c.address.map_or(Value::Null, |a| a.to_string().into())),
        ("restarts", i64::from(c.restarts).into()),
        ("exitCode", c.exit_code.map_or(Value::Null, |e| i64::from(e).into())),
        ("reason", c.reason.as_str().into()),
        ("text", c.text.as_str().into()),
        ("lastOutput", c.last_output.as_str().into()),
        ("created", (c.created as i64).into()),
    ])
}

#[cfg(test)]
#[path = "../tests/rollouts.rs"]
mod tests;
