//! The loop that makes the world match the store, one object at a time.
//!
//! Each turn reads, asks the controller for one step, and does that step. A call passes the gate,
//! its intent is written, then it is performed, then its outcome is written and the intent removed.
//! Whatever happens between two of these writes, the next turn finds enough to go on safely.
use crate::{
    cloud::{self, drift::DriftRow},
    courier::PlacementFile,
    db::{
        ApproverRow, Db, DetachedRow, Intent, Leave, OpKind, OpRow, Row as _, Signed, StrayRow, TimerRow, Tx,
        View, VolumeRow, Work, WriteError, new_object, op_id, stray_plan, target_key, touched,
    },
    engines::{Backend, Engines},
    gate::{Declared, Pass, Permit, Verdict, gate},
    leave::Now,
    mode::TestMode,
    operations::finish,
    refs,
    world::{pause, sleep_ms},
};
use kermanich_model::{
    Answer, Certainty, Condition, Id, Loss, Object, OnChange, PlanLine, State, Value, units,
};
use kermanich_proto::{
    Fault,
    approval::{LONGEST_MS, Lost},
    change::{Asked, AskedFrom, ClaimKind, Phase},
    engine::{Again, Call, Child, Effect, Found, Outcome, Perform, Reading, Step, Subject, TypeInfo},
    node::CoreAt,
};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{Semaphore, mpsc},
    task::JoinSet,
};

/// The longest pause of something that waits for room. To look costs nothing, and a new machine must not stay
/// empty for minutes. Kubernetes 1218fe6f, pkg/scheduler/backend/queue, pauses for at most 10 s and is woken by
/// a new node.
const ROOM_MS: u64 = 30_000;
/// A reading is good for this long if nothing happened since.
const FRESH_MS: u64 = 30_000;
/// After this time a token may have been forgotten on the other side.
const TOKEN_MS: u64 = 12 * 3_600_000;
/// A call that was accepted once and is turned away since gets this many tries.
const TRIES: u32 = 20;
/// Pause between two looks at everything that exists outside.
const SWEEP_MS: u64 = 600_000;
const MAX_CALLS: usize = 64;
/// Turns without a call to anything outside.
const AT_ONCE: usize = 256;
/// Objects in a cloud that are looked at at once. The budget decides how fast that goes.
const LOOKS: usize = 8;
pub const BY_ITSELF: &str = "nothing to do: it goes on by itself";

/// One protection switched off, to prove that the tests notice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protection {
    Intent,
    SameToken,
    SettleTime,
    ConfirmMissing,
    AskForData,
    Sweep,
    AskUnknown,
    Gate,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Pause {
    /// There is more to do at once.
    Now,
    After(u64),
    /// Until something wakes it.
    Idle,
}

/// What is known about an object only in memory. Losing it costs time and nothing else.
#[derive(Default)]
struct Memory {
    /// With the state of the object that it was read for, and the time.
    reading: Option<(u64, u64, Reading)>,
    missing_since: Option<u64>,
    failures: u32,
    /// Calls that worked since it was last settled.
    calls: u32,
}
/// An engine may need this many calls in a row. More look like a mistake that repeats itself, and
/// cost money: from here on each one waits longer.
const MANY_CALLS: u32 = 20;

pub struct Driver {
    pub db: Db,
    pub engines: Arc<Engines>,
    pub installation: String,
    pub placements: Arc<PlacementFile>,
    memory: Mutex<HashMap<Id, Memory>>,
    calls: Semaphore,
    /// Turns that only read and write the store. All of 100,000 at once would hold 100,000 objects in memory,
    /// and the store writes them one after the other anyway.
    few: Semaphore,
    /// Looks at objects in a cloud.
    line: cloud::line::Line,
    #[cfg(test)]
    pub off: Vec<Protection>,
}

/// One object with everything that a turn may change about it.
struct Round {
    v: View,
    old: Object,
    o: Object,
    old_work: Work,
    work: Work,
    timer: Option<TimerRow>,
    /// Answers that the controller has seen in this turn. They go with the next write.
    seen: Vec<OpRow>,
    /// An operation that begins with this turn.
    begins: Option<OpRow>,
    /// Only for objects in a cloud.
    drift: Option<(DriftRow, DriftRow)>,
}
impl Round {
    fn load(v: View, id: &Id) -> Option<Round> {
        let o = v.object(id)?;
        let work = v.work(id);
        let timer = v.row(id.as_str());
        let drift = cloud::in_cloud(&o.kind).then(|| DriftRow::load(&v, id)).map(|d| (d.clone(), d));
        let (old, old_work) = (o.clone(), work.clone());
        Some(Round { old, o, old_work, work, timer, v, seen: vec![], begins: None, drift })
    }
    /// Starts a change with whatever differs from the store. Every change depends on the object.
    fn tx(&self, db: &Db) -> Tx {
        let mut tx = db.tx("core");
        tx.urgent = true;
        tx.expect_object(&self.old);
        if self.o != self.old {
            tx.save(Some(&self.old), &self.o);
        }
        if self.work != self.old_work {
            tx.put(self.work.clone());
        }
        self.seen.iter().for_each(|op| tx.drop_row(op.clone()));
        self.begins.iter().for_each(|op| tx.put(op.clone()));
        if let Some((old, new)) = self.drift.as_ref().filter(|(a, b)| a != b) {
            if new.found != old.found {
                tx.audit(
                    Some(&self.o),
                    if new.found.is_empty() { "drift is over" } else { "drifted" },
                    drifted(&new.found),
                );
            }
            if new.is_empty() { tx.drop_row(new.clone()) } else { tx.put(new.clone()) }
        }
        tx
    }
    /// With every question. Whoever takes the delete back at the same moment drops the questions that they see, and
    /// this one is not among them. So one of the two writes has to fail, also when nothing else about the object changes.
    fn also_the_object(&self, tx: &mut Tx) {
        tx.save(Some(&self.old), &self.o);
    }
    fn ready(&mut self, now: u64, answer: Answer, reason: &str, text: &str, fix: &str) {
        // The step is right, and yet it waits for a person.
        let by_hand = text.split_once(crate::link::UNNEEDED).filter(|_| fix == BY_ITSELF);
        let person = by_hand.map(|(_, how)| format!("if nobody needs it, {how}"));
        let text = by_hand.map_or(text, |(text, _)| text);
        let fix = person.as_deref().unwrap_or(fix);
        self.o.set_condition(Condition {
            name: "Ready".into(),
            answer,
            reason: reason.into(),
            text: text.into(),
            fix: fix.into(),
            since: now,
        });
    }
}
fn drifted(found: &[kermanich_proto::cloud::Drift]) -> Value {
    Value::List(
        found
            .iter()
            .map(|d| {
                Value::map([
                    ("path", d.path.as_str().into()),
                    ("wanted", d.wanted.clone()),
                    ("found", d.found.clone()),
                ])
            })
            .collect(),
    )
}
/// Changes whenever a reading made for this object stops being about the same wish.
fn stamp(o: &Object) -> u64 {
    o.spec_version * 2 + u64::from(o.state == State::Retiring)
}

/// Everything an engine gets to know.
pub fn subject(
    v: &View,
    o: &Object,
    work: &Work,
    installation: &str,
    reading: Option<Reading>,
    now: u64,
) -> Subject {
    let used = refs::uses(&o.kind, &o.spec)
        .into_iter()
        .filter_map(|(_, r)| v.named(&o.namespace, &r).map(|u| (r, u)))
        .chain(crate::origin::given(v, o))
        .collect();
    Subject {
        installation: installation.into(),
        namespace_path: v.path(&o.namespace),
        handle: work.handle.clone(),
        reading,
        children: v.children(&o.id).into_iter().map(|c| crate::backup::told(v, c)).collect(),
        used,
        done: work.done.clone(),
        answers: answers(v, &o.id).into_iter().map(|(_, code, a)| (code, a)).collect(),
        operation: work.operation.clone(),
        now,
        cloud: cloud::of(v, o),
        machine: crate::builtin::aws::volume::machine(v, o)
            .or_else(|| crate::builtin::aws::group::machine(v, o)),
        copied_from: crate::pool::copied_from(v, o),
        object: o.clone(),
    }
}
/// Answers of people that no controller has seen yet.
fn answers(v: &View, id: &Id) -> Vec<(OpRow, String, String)> {
    let given = |op: OpRow| match &op.kind {
        OpKind::Question { code, answer: Some(a), .. } => Some((op.clone(), code.clone(), a.clone())),
        _ => None,
    };
    // What a workflow run asks has nothing to do with the steps of its object.
    v.operations(id).into_iter().filter(|op| op.asked.from != AskedFrom::Run).filter_map(given).collect()
}
/// Asks the gate about one call of this object, as things are now.
/// `cores`: the members of the core now. Empty: nobody can tell, and no machine goes without a signature.
/// `trial`: proof that this is a test installation. Without it no disk goes without a signature.
#[allow(clippy::too_many_arguments)]
pub fn ask_gate(
    v: &View,
    cores: &[CoreAt],
    trial: Option<&TestMode>,
    o: &Object,
    work: &Work,
    step: &str,
    effect: Effect,
    loss: &Loss,
    now: u64,
) -> Verdict {
    let (plan, surprise) = (work.plan.as_str(), work.surprise);
    let moves = crate::builtin::aws::volume::moves(v, o);
    let facts =
        crate::builtin::aws::group::facts(v, cores, o, work.handle.as_deref().or(work.removed.as_deref()));
    // Once a person was asked, only a person decides, also when the reason is gone. Anything can wake the object
    // meanwhile, such as a new core.
    let asked = |op: &OpRow| {
        !op.operation
            && !op.used
            && op.step == step
            && op.plan == plan
            && matches!(op.kind, OpKind::Permit { .. })
    };
    let facts = facts.filter(|_| !v.operations(&o.id).iter().any(asked));
    let machine = facts.as_ref();
    let facts = crate::pool::disk::facts(v, trial, o, step);
    let trial = facts.as_ref();
    let d =
        Declared { object: &o.id, state: o.state, step, effect, loss, plan, surprise, moves, machine, trial };
    // Counting reads every key of the target, and only a delete needs it.
    let counts =
        if effect == Effect::Delete { v.delete_counts(&target_key(o), now) } else { Default::default() };
    let mut permits = v.permits(&o.id);
    // Somebody signed the loss as it was then. Another one needs another signature.
    let what = loses(loss, o);
    permits.iter_mut().filter(|p| p.step == step && !covers(p, &what)).for_each(|p| p.used = true);
    let verdict = gate(&d, &permits, counts, now);
    // The gate counts one hour. What was asked because there were many is still asked when that hour is over.
    let asked = |op: &OpRow| {
        let open = match op.kind {
            OpKind::Permit { at: None } => true,
            OpKind::Permit { at: Some(at) } => !op.used && !covers_now(at, now),
            _ => false,
        };
        open && !op.operation && op.step == step && op.plan == plan && op.loses.is_empty()
    };
    match verdict {
        Verdict::Go(_) if effect == Effect::Delete && !moves => {
            match v.operations(&o.id).into_iter().find(asked) {
                Some(op) => Verdict::NeedsPerson(op.reason),
                None => verdict,
            }
        }
        _ => verdict,
    }
}
pub fn loses(loss: &Loss, o: &Object) -> Vec<String> {
    match loss {
        Loss::Nothing => vec![],
        Loss::Named(w) => vec![format!("{w} ({})", o.label())],
        Loss::Data => vec![format!("possibly all data of {}", o.label())],
    }
}
/// For an operation of the definition, the definition says what is lost. The call may say it in more
/// words, and nothing else.
fn covers(p: &Permit, now: &[String]) -> bool {
    let words = |s: &String| s.rsplit_once(" (").map_or(s.clone(), |x| x.0.into());
    let more = |(a, b): (&String, &String)| words(b).starts_with(&words(a));
    p.loses == now || (p.asked && p.loses.len() == now.len() && p.loses.iter().zip(now).all(more))
}
/// The same with identities, as a person signs it. No type can take a backup before that yet. There can be older
/// ones, so the words do not say that there is none.
pub fn lost(loss: &Loss, o: &Object) -> Vec<Lost> {
    let what = match loss {
        Loss::Nothing => "nothing that can be named. The number of deletes is unusual".into(),
        Loss::Named(w) => format!("{w}. No backup is made before that"),
        Loss::Data => "possibly all its data. No backup is made before that".into(),
    };
    // Where it is now is filled in when somebody looks: see `operations::lost_now`.
    let namespace = String::new();
    vec![Lost { object: o.id.clone(), namespace, kind: o.kind.clone(), name: o.name.clone(), what }]
}
/// Lets a delete begin. Whether it may happen is decided by the gate, for every single step. A delete that a person has
/// to permit first does not come here before that: see `leave.rs`.
pub fn order_delete(tx: &mut Tx, v: &View, old: &Object, plan: &str, surprise: bool) {
    // Children follow their parent and are no surprise of their own.
    if order_delete_alone(tx, v, old, plan, surprise) && old.owner.is_none() {
        tx.count_delete(v, old);
    }
}
/// The same for what belongs to no target, so that there is nothing to count. False: it was ordered before.
pub fn order_delete_alone(tx: &mut Tx, v: &View, old: &Object, plan: &str, surprise: bool) -> bool {
    if old.state == State::Retiring {
        return false;
    }
    let mut o = old.clone();
    o.state = State::Retiring;
    tx.save(Some(old), &o);
    let mut w = v.work(&o.id);
    w.restart(plan, surprise);
    w.waits = None;
    w.over.clear();
    w.signed = None;
    w.since = 0;
    w.begun = true;
    tx.put(w);
    drop_stale(tx, v, &o.id);
    if let Some(d) = v.row::<DetachedRow>(o.id.as_str()) {
        tx.drop_row(d);
    }
    tx.audit(Some(&o), "delete ordered", Value::map([("plan", plan.into())]));
    true
}
/// What it did for an earlier plan does not count any more.
pub fn begin(tx: &mut Tx, v: &View, id: &Id, plan: &str) {
    let mut w = v.work(id);
    w.restart(plan, false);
    tx.put(w);
    drop_stale(tx, v, id);
}
/// Forgets questions and pauses that belong to an earlier plan or have been answered.
pub fn drop_stale(tx: &mut Tx, v: &View, id: &Id) {
    let w = v.work(id);
    for op in v.operations(id).into_iter().filter(|op| !op.plan.starts_with("stray ")) {
        if crate::leave::is_open(&op, &w) {
            continue;
        }
        match op.kind {
            // These are about the object and not about one plan for it.
            OpKind::Claim { .. } | OpKind::Plain => {}
            // A workflow run asks, and takes its question back itself.
            OpKind::Question { .. } if op.asked.from == AskedFrom::Run => {}
            OpKind::Permit { .. } if op.operation && op.phase == Phase::Running => {}
            OpKind::Permit { .. } if op.operation => {
                finish(tx, op, Phase::Cancelled, "the plan has changed, and with it what would be lost")
            }
            _ => tx.drop_row(op),
        }
    }
    if let Some(t) = v.row::<TimerRow>(id.as_str()) {
        tx.drop_row(t);
    }
}

/// An engine is only told that it may not write, and takes that for the word of the target. It can be a missing share.
fn truly(r: &Round, f: Fault) -> Fault {
    let share = (f.code == "ObserveOnly").then(|| cloud::lacks_share(&r.v, &r.o)).flatten();
    share.unwrap_or(f)
}
impl Driver {
    pub fn new(db: Db, engines: Arc<Engines>, installation: &str, placements: Arc<PlacementFile>) -> Driver {
        Driver {
            db,
            engines,
            installation: installation.into(),
            placements,
            memory: Mutex::default(),
            calls: Semaphore::new(4),
            few: Semaphore::new(AT_ONCE),
            line: cloud::line::Line::new(LOOKS),
            #[cfg(test)]
            off: vec![],
        }
    }
    fn off(&self, _what: Protection) -> bool {
        #[cfg(test)]
        return self.off.contains(&_what);
        #[cfg(not(test))]
        false
    }
    fn now(&self) -> u64 {
        self.db.world.now()
    }
    fn with<T>(&self, id: &Id, f: impl FnOnce(&mut Memory) -> T) -> T {
        f(self.memory.lock().unwrap().entry(id.clone()).or_default())
    }

    /// What was read is of use for a moment only, and for a million objects it would be gigabytes.
    fn forget(&self, running: &HashSet<Id>) {
        let old = self.now().saturating_sub(FRESH_MS);
        let mut all = self.memory.lock().unwrap();
        for (_, m) in all.iter_mut().filter(|(id, _)| !running.contains(*id)) {
            m.reading.take_if(|r| r.1 <= old);
        }
    }

    /// Runs until the store stops or another member leads. Dropping it at any moment is safe.
    pub async fn run(self: Arc<Self>, mut wakes: mpsc::UnboundedReceiver<Id>) -> String {
        if let Err(WriteError::Stopped(why)) = self.db.upgrade().await {
            return why;
        }
        let mut q = Queue::default();
        let mut running: HashSet<Id> = HashSet::new();
        let mut again: HashSet<Id> = HashSet::new();
        let mut turns: JoinSet<(Id, Result<Pause, WriteError>)> = JoinSet::new();
        let mut watch = None;
        let mut slots = 4;
        let mut background = JoinSet::new();
        if !self.off(Protection::Sweep) {
            let me = self.clone();
            background.spawn(async move { me.sweep().await });
        }
        let mut grow = tokio::time::interval(Duration::from_secs(1));
        let mut forgot = self.now();
        loop {
            let now = self.now();
            if watch.is_none() {
                // At the start, and whenever we fell too far behind: look at everything.
                let v = self.db.view();
                let Ok(w) = self.db.store().watch(v.revision()) else { continue };
                watch = Some(w);
                let open: HashSet<Id> = v.rows::<Intent>("").into_iter().map(|i| i.object).collect();
                for o in v.objects() {
                    let late = if open.contains(&o.id) { 0 } else { 1 + self.db.world.below(500) };
                    q.set(o.id, now + late);
                }
            }
            if now > forgot + FRESH_MS {
                forgot = now;
                self.forget(&running);
            }
            while let Some(id) = q.pop(now) {
                if !running.insert(id.clone()) {
                    again.insert(id);
                    continue;
                }
                let me = self.clone();
                turns.spawn(async move {
                    let r = me.turn(&id).await;
                    (id, r)
                });
            }
            let sleep = q.next().map_or(60_000, |at| at.saturating_sub(now));
            tokio::select! {
                biased;
                Some(t) = turns.join_next() => {
                    let (id, r) = t.expect("a turn panicked");
                    running.remove(&id);
                    let now = self.now();
                    let mut at = match r {
                        Ok(Pause::Now) => Some(now),
                        Ok(Pause::After(ms)) => Some(now + ms.max(1)),
                        Ok(Pause::Idle) => None,
                        Err(WriteError::Conflict(_)) => Some(now + 5 + self.db.world.below(50)),
                        Err(WriteError::Full | WriteError::TooLarge(_) | WriteError::TooNew(_)) => {
                            Some(now + 30_000)
                        }
                        // Nothing is known about this write, so the next turn reads everything again.
                        Err(WriteError::Unclear(_)) => Some(now + 100 + self.db.world.below(400)),
                        Err(WriteError::NotLeader(why) | WriteError::Stopped(why)) => return why,
                    };
                    if again.remove(&id) {
                        at = Some(at.map_or(now + 100, |a| a.min(now + 100)));
                    }
                    if let Some(at) = at {
                        q.set(id, at);
                    }
                }
                c = async { watch.as_mut().expect("set above").recv().await } => match c {
                    Some(c) => {
                        let v = self.db.view();
                        let ids: BTreeSet<Id> = c.keys.iter().flat_map(|k| touched(&v, k)).collect();
                        let at = self.now() + 100;
                        ids.into_iter().for_each(|id| q.set(id, at));
                    }
                    None => watch = None,
                },
                Some(id) = wakes.recv() => q.set(id, self.now() + 100),
                _ = sleep_ms(sleep) => {}
                _ = grow.tick(), if slots < MAX_CALLS => {
                    slots += 1;
                    self.calls.add_permits(1);
                }
            }
        }
    }

    /// One step for one object.
    pub async fn turn(&self, id: &Id) -> Result<Pause, WriteError> {
        let p = match self.step(id).await {
            Err(WriteError::TooNew(word)) => return self.not_yet(id, &word).await,
            p => p?,
        };
        // One that waits for others, and not for a person, looks now and then whether they are gone.
        // And one that asks only because the mode was not clear for a moment. Nothing wakes it when it is clear again.
        let v = self.db.view();
        let unclear =
            || v.object(id).is_some_and(|o| crate::pool::goes_with_its_disks(&v, &o, v.work(id).with_disks));
        Ok(match (p, crate::leave::waits_for_others(&v, id) || unclear()) {
            (Pause::Idle, true) => Pause::After(30_000),
            (Pause::After(ms), true) => Pause::After(ms.min(30_000)),
            (p, _) => p,
        })
    }
    /// None of the last write is in the store, because older programs could not read a part of it. The object says so,
    /// and is tried again slowly.
    async fn not_yet(&self, id: &Id, word: &str) -> Result<Pause, WriteError> {
        let Some(mut r) = Round::load(self.db.view(), id) else { return Ok(Pause::Idle) };
        let text = format!("waits until the upgrade is finished: programs from before cannot read `{word}`");
        r.ready(self.now(), Answer::No, "UpgradeNotFinished", &text, crate::words::FINISH);
        self.keep(r, Pause::After(60_000)).await
    }
    async fn step(&self, id: &Id) -> Result<Pause, WriteError> {
        // In the line before anything is read from the store: what is seen there after hours would be
        // old, and an old view of the store costs memory.
        let few = self.few.acquire().await;
        let (urgency, local) = {
            let v = self.db.view();
            let o = v.object(id);
            let local = o.as_ref().is_some_and(|o| self.engines.of(&o.kind).is_ok_and(|b| b.local));
            let o = o.filter(|o| cloud::in_cloud(&o.kind));
            let o = o.filter(|_| v.row::<Intent>(id.as_str()).is_none());
            (o.map(|o| cloud::urgency(&o)), local)
        };
        // Whatever may wait for somebody outside must not keep the others waiting.
        let _few = few.ok().filter(|_| local);
        let place = match urgency {
            Some(u) => Some(self.line.enter(u).await),
            None => None,
        };
        // A turn needs 24 KiB while it runs. All that wait in the lines above do without.
        Box::pin(async move {
        let Some(mut r) = Round::load(self.db.view(), id) else {
            self.memory.lock().unwrap().remove(id);
            return Ok(Pause::Idle);
        };
        let now = self.now();
        if crate::pool::goes_with_its_disks(&r.v, &r.o, r.work.with_disks)
            && held(&r, now).is_none()
            && self.is_test().await
        {
            r.work.with_disks = true;
            return self.remove(r).await;
        }
        if let Some(i) = r.v.row::<Intent>(id.as_str()) {
            return self.resume(r, i).await;
        }
        if matches!(r.o.state, State::Detached | State::Gone) {
            return Ok(Pause::Idle);
        }
        if let Some(p) = self.leaves(&r).await? {
            return Ok(p);
        }
        if let Some(p) = self.list(&r).await? {
            return Ok(p);
        }
        if let Some(t) = r.timer.as_ref().filter(|t| t.due > now) {
            return Ok(Pause::After(t.due - now));
        }
        if let Some((_, f)) = r.work.failed.clone().filter(|(v, _)| *v == r.o.spec_version) {
            r.ready(now, Answer::No, &f.code, &f.text, &f.fix);
            return self.keep(r, Pause::Idle).await;
        }
        if let Some((until, why)) = held(&r, now) {
            r.ready(now, Answer::No, "Held", &why, HELD);
            return self.keep(r, Pause::After((until - now).min(60_000))).await;
        }
        if let Some(why) = self.waits(&r) {
            r.ready(now, Answer::No, "Waiting", &why, BY_ITSELF);
            return self.keep(r, Pause::After(60_000)).await;
        }
        if let Some((past, loss, why)) =
            crate::past::asks(&r.v, &r.o).filter(|_| r.o.state == State::Wanted)
        {
            let step = crate::past::STEP;
            let cores = self.engines.cores();
            match ask_gate(&r.v, &cores, None, &r.o, &r.work, step, Effect::Change, &loss, now) {
                Verdict::Go(_) => {
                    let mut tx = r.tx(&self.db);
                    crate::past::open(&r.v, &mut tx, &r.o, past);
                    for op in r.v.operations(&r.o.id).into_iter().filter(|op| op.step == step) {
                        finish(&mut tx, op, Phase::Done, "");
                    }
                    self.db.commit(tx).await?;
                    return Ok(Pause::Now);
                }
                Verdict::NeedsPerson(_) => return self.needs_permit(r, step, &loss, &why).await,
                Verdict::Never(_) => return Ok(Pause::After(300_000)),
            }
        }
        let b = match self.engines.of(&r.o.kind) {
            Ok(b) => b.clone(),
            Err(f) => return self.trouble(r, &f, Answer::No).await,
        };
        let info = match b.info(&r.o.kind).await {
            Ok(i) => i,
            Err(f) => return self.trouble(r, &f, Answer::Unknown).await,
        };
        if !b.local {
            let quiet = b.quiet_for(&self.db.world);
            if quiet > 0 {
                return Ok(Pause::After(self.db.world.spread(quiet, 10)));
            }
            if let Err(e) = self.placements.update(&r.v) {
                let f = Fault::new("DiskTrouble", format!("cannot write the placement table: {e}"));
                return self.trouble(r, &f, Answer::Unknown).await;
            }
        }
        if let Some(p) = self.stray(&mut r, &b).await? {
            return Ok(p);
        }
        if r.work.operation.is_none()
            && let Some(mut op) = next_operation(&r.v, id, now)
        {
            r.work.operation = Some(op.step.clone());
            op.phase = Phase::Running;
            r.begins = Some(op);
        }
        let mut s = subject(&r.v, &r.o, &r.work, &self.installation, None, now);
        if b.local || r.work.handle.is_some() {
            if !b.local {
                r.v = View::nothing();
            }
            let reading = self.reading(&b, &s, &r.o).await;
            drop(place);
            if !b.local {
                r.v = self.db.view();
            }
            match &reading {
                Reading::CannotTell { why } => {
                    let f = Fault::new("CannotTell", format!("cannot find out how it is: {why}"));
                    return self.trouble(r, &f, Answer::Unknown).await;
                }
                Reading::NotFound if !b.local => {
                    if let Some(wait) = self.missing(&r, &info) {
                        let text = "it cannot be found. Looking again to be sure";
                        r.ready(now, Answer::Unknown, "CannotFind", text, BY_ITSELF);
                        return self.keep(r, Pause::After(wait)).await;
                    }
                }
                _ => self.with(id, |m| m.missing_since = None),
            }
            s.reading = Some(reading);
        } else {
            drop(place);
        }
        let gone = !b.local && s.reading == Some(Reading::NotFound) && r.o.state == State::Wanted;
        let reading = s.reading.clone();
        #[allow(unused_mut)]
        let mut next = match b.next(s.clone()).await {
            Ok(n) => n,
            Err(f) => return self.trouble(r, &f, Answer::Unknown).await,
        };
        #[cfg(test)]
        if let (Step::Ask { code, answers, .. }, true) = (&next.step, self.off(Protection::AskForData)) {
            s.answers.insert(code.clone(), answers[0].clone());
            next = b.next(s.clone()).await.expect("it just answered");
        }
        if let Some((_, row)) = r.drift.as_mut().filter(|_| r.o.state == State::Wanted) {
            next = match cloud::drift::act(&r.v, &b, &s, &mut r.o, row, next, now).await {
                Ok(n) => n,
                Err(f) => return self.trouble(r, &f, Answer::Unknown).await,
            };
        }
        // Both go with the next write, and stay if that fails.
        r.seen = answers(&r.v, id).into_iter().map(|a| a.0).collect();
        r.work.operation = None;
        r.o.engine_state = next.engine_state;
        r.o.status = next.status;
        if next.connection.is_some() && r.o.state == State::Wanted {
            r.work.connection = next.connection;
        }
        let fix = if next.fix.is_empty() { BY_ITSELF } else { &next.fix };
        match next.step {
            Step::Call(call) => {
                // What has vanished held data, so nothing empty takes its place without a person.
                if gone && call.effect == Effect::Create && self.unagreed(&mut r) {
                    let q = format!(
                        "{} is gone, although nobody ordered that. It held data. Create a new, empty one?",
                        r.o.label()
                    );
                    let id = question_id(&r.o, "DataMissing");
                    let old = r.seen.iter().position(|op| op.id == id).map(|i| r.seen.remove(i));
                    let answers = vec!["look-again".into(), "create-empty".into()];
                    self.with(&r.o.id, |m| m.missing_since = None);
                    self.ask(&mut r, "DataMissing", &q, answers, old).await?;
                    return Ok(Pause::After(self.db.world.spread(300_000, 20)));
                }
                let i = self.intent(&r, call);
                self.call(r, i, &b).await
            }
            Step::Children(list) => self.children(r, list, &b).await,
            Step::Wait { seconds, why } => {
                self.with(id, |m| m.failures = 0);
                r.ready(now, Answer::No, "Working", &why, fix);
                self.keep(r, Pause::After(u64::from(seconds.clamp(1, 86_400)) * 1000)).await
            }
            Step::Settled { recheck_seconds } => {
                self.settled(&mut r, reading.as_ref());
                self.with(id, |m| m.failures = 0);
                let again = self.db.world.spread(u64::from(recheck_seconds.max(1)) * 1000, 20);
                self.answered(r, Pause::After(again)).await
            }
            Step::Ask { code, question, answers } => {
                // An answer that it saw just now was for the question before this one.
                let id = question_id(&r.o, &code);
                let old = r.seen.iter().position(|op| op.id == id).map(|i| r.seen.remove(i));
                self.ask(&mut r, &code, &question, answers, old).await?;
                Ok(Pause::Idle)
            }
            Step::Failed(f) => {
                let f = truly(&r, f);
                r.ready(now, Answer::No, &f.code, &f.text, &f.fix);
                // Looking at our own rows costs nothing, and what is wrong may pass.
                let again = if b.local { 15_000 } else { 300_000 };
                let mut tx = r.tx(&self.db);
                for op in running(&r) {
                    finish(&mut tx, op, Phase::Failed, &f.text);
                }
                self.db.commit(tx).await?;
                Ok(Pause::After(self.db.world.spread(again, 20)))
            }
            Step::Gone if r.o.state == State::Retiring => self.remove(r).await,
            Step::Gone => {
                let f =
                    Fault::new("EngineMistake", "the engine says the object is gone, but nobody deleted it");
                self.trouble(r, &f, Answer::Unknown).await
            }
        }
        })
        .await
    }
    fn intent(&self, r: &Round, call: Call) -> Intent {
        Intent {
            rev: 0,
            object: r.o.id.clone(),
            token: self.db.world.id().to_string(),
            fresh_name: format!("{}-{}", r.o.name, self.db.world.id().short()),
            at: self.now(),
            attempt: 0,
            spec: r.o.spec.clone(),
            handle: r.work.handle.clone(),
            why: String::new(),
            after: 0,
            corrects: r.drift.as_ref().map(|d| d.1.corrects.clone()).unwrap_or_default(),
            refused: false,
            call,
        }
    }

    /// Writes what differs, if anything does.
    async fn keep(&self, r: Round, p: Pause) -> Result<Pause, WriteError> {
        self.db.commit(r.tx(&self.db)).await?;
        Ok(p)
    }
    /// The same, and no question about this object is open any more.
    async fn answered(&self, mut r: Round, p: Pause) -> Result<Pause, WriteError> {
        // A rotation is over: the logins of before are locked. Whoever lost a role after it was asked for
        // may have got the new password already.
        let rotated = r.v.operations(&r.o.id).into_iter().find(|op| {
            op.operation
                && op.phase == Phase::Running
                && op.step == "rotate"
                && r.begins.as_ref().is_none_or(|b| b.id != op.id)
        });
        if let Some(op) = rotated {
            r.o.conditions.retain(|c| !c.name.starts_with(crate::plan::OLD_PASSWORD) || c.since > op.created);
        }
        let mut tx = r.tx(&self.db);
        for mut op in r.v.operations(&r.o.id) {
            let now = tx.now;
            let over = |at: u64| now >= at + crate::gate::PERMIT_MS;
            match op.kind {
                // It begins with this very write.
                _ if r.begins.as_ref().is_some_and(|b| b.id == op.id) => {}
                _ if op.plan.starts_with("stray ") => {}
                _ if crate::leave::is_open(&op, &r.work) => {}
                OpKind::Claim { .. } => {}
                OpKind::Question { .. } if op.asked.from == AskedFrom::Run => {}
                _ if op.operation && op.phase == Phase::Running => finish(&mut tx, op, Phase::Done, ""),
                // What a person asked for has nothing to do with whether everything matches now.
                OpKind::Permit { at: Some(at) } if op.operation && over(at) => {
                    op.kind = OpKind::Permit { at: None };
                    tx.put(op);
                }
                _ if op.operation => {}
                OpKind::Permit { at: Some(_) } if op.used => finish(&mut tx, op, Phase::Done, ""),
                _ => tx.drop_row(op),
            }
        }
        if let Some(t) = r.v.row::<TimerRow>(r.o.id.as_str()) {
            tx.drop_row(t);
        }
        self.db.commit(tx).await?;
        Ok(p)
    }
    /// Something does not answer. Try again with growing pauses, which need no writes.
    async fn trouble(&self, mut r: Round, f: &Fault, a: Answer) -> Result<Pause, WriteError> {
        let n = self.with(&r.o.id, |m| {
            m.failures += 1;
            m.failures
        });
        let f = &truly(&r, f.clone());
        let fix = if f.fix.is_empty() { "nothing to do: it is tried again" } else { &f.fix };
        r.ready(self.now(), a, &f.code, &f.text, fix);
        self.keep(r, Pause::After(pause(&self.db.world, n))).await
    }

    /// Order between objects: what is used comes first and goes last.
    fn waits(&self, r: &Round) -> Option<String> {
        let o = &r.o;
        if o.state == State::Retiring {
            let users = r.v.users(o);
            return users.first().map(|u| format!("waits until {} is gone, which uses it", u.label()));
        }
        if crate::builtin::is_workload(&o.kind) {
            return None; // Looks at its `uses` itself, because running copies need care meanwhile.
        }
        refs::uses(&o.kind, &o.spec).into_iter().find_map(|(_, label)| {
            let Some(u) = r.v.named(&o.namespace, &label) else {
                return Some(format!("waits for {label}, which does not exist"));
            };
            if u.state == State::Retiring {
                return Some(format!("waits for {label}, which is being deleted"));
            }
            let usable = u.is_ready() || r.v.work(&u.id).connection.is_some();
            let why = || u.condition("Ready").map_or("it was just created".into(), |c| c.text.clone());
            (!usable).then(|| format!("waits for {label}: {}", why()))
        })
    }

    async fn reading(&self, b: &Backend, s: &Subject, o: &Object) -> Reading {
        let (now, stamp) = (self.now(), stamp(o));
        let known = self.with(&o.id, |m| m.reading.clone());
        // Right before something is lost, only what is true now counts.
        let risky = !self.db.view().permits(&o.id).is_empty();
        // A server that went away and came back may have come back empty: what was read before that is about the old one.
        let turned = s.children.iter().filter_map(|c| c.condition("Ready")).map(|c| c.since).max();
        if let Some((v, at, r)) = known
            && !b.local
            && !risky
            && turned.is_none_or(|t| at > t)
            && v == stamp
            && now < at + FRESH_MS
        {
            return r;
        }
        let r = b.read(s).await;
        if matches!(r, Reading::Found { .. }) {
            if s.cloud.is_some() {
                self.engines.looks.lock().unwrap().insert(o.id.clone(), now);
            }
            self.with(&o.id, |m| m.reading = Some((stamp, now, r.clone())));
        }
        r
    }

    /// How long until we believe that an object which we made is not there. A listing can lag
    /// behind, and a call that left can still land.
    fn missing(&self, r: &Round, info: &TypeInfo) -> Option<u64> {
        let o = &r.o;
        // We removed it, and no call is open that could still make it. Only readings can lag.
        let removed = r.work.handle.is_some() && r.work.removed == r.work.handle;
        let call = if removed { 0 } else { info.longest_call_seconds };
        let now = self.now();
        let since = self.with(&o.id, |m| *m.missing_since.get_or_insert(now));
        let sure = since + u64::from(call + info.listing_delay_seconds) * 1000;
        (now < sure && !self.off(Protection::ConfirmMissing)).then(|| (sure - now).min(5_000))
    }
    /// Nobody has agreed yet to replace the vanished data by something empty.
    fn unagreed(&self, r: &mut Round) -> bool {
        let data = kermanich_types::get(&r.o.kind).is_none_or(|d| d.holds_data);
        // Only the engine knows what the answers to its own questions mean, and it creates now.
        let agreed = r.seen.iter().any(|op| match &op.kind {
            OpKind::Question { code, answer, .. } => {
                code != "DataMissing" || answer.as_deref() == Some("create-empty")
            }
            _ => false,
        });
        if agreed {
            r.work.given_up = r.work.handle.clone();
        }
        data && r.work.given_up != r.work.handle && !self.off(Protection::AskForData)
    }

    /// Looks for things outside that carry our mark and that no object knows. Absence from a list
    /// means nothing.
    async fn sweep(&self) {
        let mut seen: HashMap<String, u64> = HashMap::new();
        loop {
            sleep_ms(self.db.world.spread(SWEEP_MS, 20)).await;
            for b in self.engines.outside() {
                let Ok(m) = b.manifest().await else { continue };
                let Ok(found) = b.engine.list(&self.installation).await else { continue };
                let sure = m.types.iter().map(|t| t.longest_call_seconds + t.listing_delay_seconds).max();
                let sure = u64::from(sure.unwrap_or(3600)) * 1000;
                for f in found {
                    let Some(id) = &f.object else { continue };
                    let (v, now) = (self.db.view(), self.now());
                    let Some(o) = v.object(id) else { continue };
                    let known =
                        v.work(id).handle.as_ref() == Some(&f.handle) || names(&o.engine_state, &f.handle);
                    let busy = v.row::<Intent>(id.as_str()).is_some();
                    if known || busy || o.state == State::Detached {
                        seen.remove(&f.handle);
                        continue;
                    }
                    let s = StrayRow { rev: 0, object: id.clone(), handle: f.handle.clone() };
                    let since = *seen.entry(f.handle).or_insert(now);
                    if now < since + sure || v.row::<StrayRow>(&s.key()).is_some() {
                        continue;
                    }
                    let mut tx = self.db.tx("core");
                    tx.expect_object(&o);
                    tx.audit(Some(&o), "found a stray", Value::map([("handle", s.handle.as_str().into())]));
                    tx.put(s);
                    let _ = self.db.commit(tx).await; // The next sweep finds it again.
                }
            }
        }
    }
    /// Takes one stray away, through the engine and past the gate. `None`: there is nothing to do
    /// now, and the object goes on as usual.
    async fn stray(&self, r: &mut Round, b: &Backend) -> Result<Option<Pause>, WriteError> {
        for row in r.v.rows::<StrayRow>(&format!("{}/", r.o.id)) {
            let mut work = Work::new(r.o.id.clone());
            (work.handle, work.plan) = (Some(row.handle.clone()), stray_plan(&row.handle));
            let o = Object { state: State::Retiring, engine_state: Value::Null, ..r.o.clone() };
            let mut s = subject(&r.v, &o, &work, &self.installation, None, self.now());
            s.answers.clear();
            s.operation = None;
            s.children.clear();
            s.reading = Some(b.read(&s).await);
            if matches!(s.reading, Some(Reading::CannotTell { .. })) {
                continue;
            }
            let call = match b.next(s).await.map(|n| n.step) {
                Ok(Step::Call(c)) => c,
                Ok(Step::Gone) => {
                    let mut tx = self.db.tx("core");
                    tx.drop_row(row);
                    self.db.commit(tx).await?;
                    return Ok(Some(Pause::Now));
                }
                _ => continue,
            };
            // A stray is nothing that a pool made.
            let gate = ask_gate(
                &r.v,
                &self.engines.cores(),
                None,
                &r.o,
                &work,
                &call.step,
                call.effect,
                &call.loss,
                self.now(),
            );
            let id = op_id(&r.o.id, &call.step, &work.plan);
            match gate {
                Verdict::Go(_) => {
                    let mut i = self.intent(r, call);
                    i.handle = Some(row.handle);
                    let again = Round::load(r.v.clone(), &r.o.id).expect("it is in this picture");
                    r.v = View::nothing();
                    return self.call(again, i, b).await.map(Some);
                }
                Verdict::NeedsPerson(why) if r.v.row::<OpRow>(&id).is_none() => {
                    let mut tx = self.db.tx("core");
                    tx.expect_object(&r.old);
                    let text = format!("{} made twice: {why}", r.o.label());
                    let open = OpKind::Permit { at: None };
                    let x =
                        Round { work, ..Round::load(r.v.clone(), &r.o.id).expect("it is in this picture") };
                    add_op(&mut tx, &x, 0, id, &call.step, &call.loss, &text, open);
                    self.db.commit(tx).await?;
                    return Ok(Some(Pause::Now));
                }
                _ => {}
            }
        }
        Ok(None)
    }

    /// Puts a question to a person, or gives the answer if there is one. `used` is a row whose
    /// answer has had its effect already.
    async fn ask(
        &self,
        r: &mut Round,
        code: &str,
        question: &str,
        answers: Vec<String>,
        used: Option<OpRow>,
    ) -> Result<Option<String>, WriteError> {
        let id = question_id(&r.o, code);
        let found = r.v.row::<OpRow>(&id).filter(|_| used.is_none());
        if let Some(OpRow { kind: OpKind::Question { answer: Some(a), .. }, .. }) = &found {
            return Ok(Some(a.clone()));
        }
        r.ready(
            self.now(),
            Answer::No,
            code,
            question,
            &format!("kermanich answer {id} {}", answers.join("|")),
        );
        let mut tx = r.tx(&self.db);
        if found.is_none() {
            let kind =
                OpKind::Question { code: code.into(), question: question.into(), answers, answer: None };
            let rev = used.map_or(0, |op| op.rev);
            add_op(&mut tx, r, rev, id, code, &Loss::Nothing, question, kind);
        } else if let Some(mut op) = found
            && let OpKind::Question { question: q, answers: a, .. } = &mut op.kind
            && *a != answers
        {
            // Such as a backup that was found meanwhile. What a person reads has to be what they can answer.
            (*q, *a, op.reason) = (question.into(), answers, question.into());
            tx.put(op);
        }
        self.db.commit(tx).await?;
        Ok(None)
    }
    async fn needs_permit(
        &self,
        mut r: Round,
        step: &str,
        loss: &Loss,
        why: &str,
    ) -> Result<Pause, WriteError> {
        let id = op_id(&r.o.id, step, &r.work.plan);
        let text = format!("the step `{step}` waits for a person: {why}");
        r.ready(self.now(), Answer::No, "NeedsPerson", &text, &format!("kermanich approve {id}"));
        let mut tx = r.tx(&self.db);
        let open = OpKind::Permit { at: None };
        let asked = r.v.row::<OpRow>(&id);
        // Only with a question that is written now. The write wakes the object, so it would never end otherwise.
        if asked.as_ref().is_none_or(|op| op.kind != open) {
            r.also_the_object(&mut tx);
        }
        match asked {
            None => add_op(&mut tx, &r, 0, id, step, loss, why, open),
            // A permit that has run out must be given again.
            Some(mut op) if op.kind != open => {
                (op.kind, op.used, op.signed_by) = (open, false, vec![]);
                (op.loses, op.lost, op.reason) = (loses(loss, &r.o), lost(loss, &r.o), why.into());
                (op.created, op.phase) = (tx.now, Phase::Planned);
                tx.put(op);
            }
            Some(_) => {}
        }
        self.db.commit(tx).await?;
        Ok(Pause::Idle)
    }

    /// Asks with what somebody has read before.
    #[cfg(test)]
    pub async fn asks(&self, v: View, id: &Id, step: &str) -> Result<(), WriteError> {
        let r = Round::load(v, id).unwrap();
        self.needs_permit(r, step, &Loss::Nothing, "a test").await.map(drop)
    }

    /// A delete that waits for a permit, or for those that need the object. `None`: the object goes on.
    async fn leaves(&self, r: &Round) -> Result<Option<Pause>, WriteError> {
        let (v, o, now) = (&r.v, &r.o, self.now());
        let mut tx = self.db.tx("core");
        tx.urgent = true;
        let Some(order) = r.work.waits.clone().filter(|_| o.state == State::Wanted) else {
            let all = crate::leave::from_before(v, o);
            if all.is_empty() {
                return Ok(None);
            }
            all.iter().for_each(|x| crate::leave::turn_back(&mut tx, v, x));
            self.db.commit(tx).await?;
            return Ok(Some(Pause::Now));
        };
        tx.expect_object(&r.old);
        match crate::leave::now(v, o, now) {
            Now::Stay => return Ok(None),
            Now::Begin => crate::leave::begin(&mut tx, v, o, &order),
            Now::AskAgain(mut op) => {
                let (at, by) = already(v, &r.work, &op.plan, &op.step, &op.lost, tx.now);
                (op.kind, op.used, op.signed_by) = (OpKind::Permit { at }, false, by);
                op.created = tx.now;
                r.also_the_object(&mut tx);
                tx.put(*op);
            }
            Now::Decide => {
                let f = first_step(&self.engines, v, o, &self.installation, now).await;
                let gone = Object { state: State::Retiring, ..o.clone() };
                let work = Work {
                    plan: order.plan.clone(),
                    surprise: order.surprise,
                    done: vec![],
                    ..r.work.clone()
                };
                let cores = self.engines.cores();
                // It is a delete, whatever its first step does.
                let trial = self.trial(&gone, &f.step).await;
                match ask_gate(v, &cores, trial.as_ref(), &gone, &work, &f.step, Effect::Delete, &f.loss, now)
                {
                    Verdict::Go(_) if !work.over.is_empty() => {
                        r.also_the_object(&mut tx);
                        ask(&mut tx, v, o, &order, &f.step, &f.loss, &work.over)
                    }
                    Verdict::Go(_) => crate::leave::begin(&mut tx, v, o, &order),
                    Verdict::NeedsPerson(why) => {
                        r.also_the_object(&mut tx);
                        ask(&mut tx, v, o, &order, &f.step, &f.loss, &why)
                    }
                    Verdict::Never(_) => return Ok(None),
                }
            }
        }
        self.db.commit(tx).await?;
        Ok(Some(Pause::Now))
    }

    /// An `allow` that would take many Routes out. Until somebody permits it, the list before it counts.
    async fn list(&self, r: &Round) -> Result<Option<Pause>, WriteError> {
        let Some(order) = r.work.list.clone().filter(|_| r.o.state == State::Wanted) else { return Ok(None) };
        let (v, now) = (&r.v, self.now());
        let mut tx = self.db.tx("core");
        tx.urgent = true;
        tx.expect_object(&r.old);
        let asked = v.operations(&r.o.id).into_iter().find(|op| crate::leave::is_list(op, &r.work));
        let permitted = asked
            .as_ref()
            .is_some_and(|op| matches!(op.kind, OpKind::Permit { at: Some(t) } if covers_now(t, now)));
        // The gate counts only one hour. An open question stays open for longer, as long as the list takes anything out.
        if asked.as_ref().is_some_and(|op| op.kind == OpKind::Permit { at: None })
            && !crate::routes::taken_out(v, &r.o).is_empty()
        {
            return Ok(None);
        }
        match crate::routes::too_many(v, &r.o, now).filter(|_| !permitted) {
            None => {
                let mut o = r.o.clone();
                crate::routes::put_in_force(&mut o);
                tx.save(Some(&r.old), &o);
                crate::routes::taken_out(v, &o).iter().for_each(|x| tx.count_delete(v, x));
                let mut w = r.work.clone();
                crate::leave::end_list(&mut tx, v, &o, &mut w);
                tx.put(w);
                tx.audit(Some(&o), "its `allow` is in force", Value::Null);
            }
            Some(why) => {
                r.also_the_object(&mut tx);
                ask(&mut tx, v, &r.o, &order, crate::leave::ALLOW, &Loss::Nothing, &why)
            }
        }
        self.db.commit(tx).await?;
        Ok(Some(Pause::Now))
    }

    /// Asks all places whether this is an installation for tests, for the few steps where that counts.
    async fn trial(&self, o: &Object, step: &str) -> Option<TestMode> {
        if !crate::pool::disk::is_ours(o, step) {
            return None;
        }
        crate::mode::look(self.engines.context.get()?).await.needed().ok()
    }
    /// All places say so.
    async fn is_test(&self) -> bool {
        let Some(c) = self.engines.context.get() else { return false };
        crate::mode::look(c).await.is_test()
    }
    /// Gate, intent, call, outcome: the only way to act outside.
    async fn call(&self, mut r: Round, mut i: Intent, b: &Backend) -> Result<Pause, WriteError> {
        let mut now = self.now();
        let (step, loss) = (i.call.step.clone(), i.call.loss.clone());
        let mut place = None;
        let pass = loop {
            let trial = self.trial(&r.o, &step).await;
            let pass = match ask_gate(
                &r.v,
                &self.engines.cores(),
                trial.as_ref(),
                &r.o,
                &orders(&r, &i),
                &step,
                i.call.effect,
                &loss,
                now,
            ) {
                Verdict::Go(p) => p,
                #[cfg(test)]
                _ if self.off(Protection::Gate) => crate::gate::no_gate(),
                Verdict::NeedsPerson(why) => {
                    let ours = crate::pool::disk::is_ours(&r.o, &step);
                    let pause = self.needs_permit(r, &step, &loss, &why).await?;
                    // What was missing may come back by itself, such as an OpenBao that has just begun again, and
                    // nobody tells this object.
                    return Ok(if ours { Pause::After(60_000) } else { pause });
                }
                Verdict::Never(why) => {
                    r.ready(now, Answer::No, "Refused", &format!("the step `{step}` is refused: {why}"), why);
                    return self.keep(r, Pause::After(300_000)).await;
                }
            };
            if cloud::of(&r.v, &r.o).is_some_and(|c| !c.manage) {
                let f = cloud::lacks_share(&r.v, &r.o).unwrap_or_else(|| {
                    let text = "would change the account, and this target only observes";
                    Fault::new("ObserveOnly", format!("the step `{step}` {text}"))
                        .fix("write `manage: true` in its target.yaml")
                });
                r.ready(now, Answer::No, &f.code, &f.text, &f.fix);
                return self.keep(r, Pause::After(300_000)).await;
            }
            if b.local || place.is_some() {
                break pass;
            }
            // Thousands can wait here, and each would keep its own old picture of the store. The place at
            // the engine comes first: who waits for a busy engine must not take a place from the others.
            r.v = View::nothing();
            let at_engine = b.slots.acquire().await.ok();
            place = Some((at_engine, self.calls.acquire().await.ok()));
            // The gate looks again, with the time of now: a permit can have run out in the queue, and
            // somebody can have said `hold`. Whether the object is the same is a condition of the write.
            r.v = self.db.view();
            now = self.now();
            if let Some((until, why)) = held(&r, now) {
                r.ready(now, Answer::No, "Held", &why, HELD);
                return self.keep(r, Pause::After((until - now).min(60_000))).await;
            }
        };
        i.attempt += 1;
        i.at = self.now();
        i.after = 0;
        if self.off(Protection::SameToken) {
            i.token = self.db.world.id().to_string();
        }
        // The object must still be what the gate and the controller saw.
        let mut tx = r.tx(&self.db);
        if i.rev == 0 {
            let d = [
                ("effect", format!("{:?}", i.call.effect)),
                ("loses", format!("{loss:?}")),
                ("plan", orders(&r, &i).plan),
            ];
            tx.audit(Some(&r.o), &format!("calls `{step}`"), Value::map(d.map(|(k, v)| (k, v.into()))));
        }
        if !self.off(Protection::Intent) {
            tx.put(i.clone());
        }
        self.db.commit(tx).await?;

        let reading = self.with(&r.o.id, |m| m.reading.take()).map(|x| x.2);
        let p = self.repeatable(&r, &i, reading);
        let was = r.o.clone();
        drop(r);
        let outcome = self.perform(b, &p, pass).await;
        self.record(&was, &i, outcome, b).await
    }
    /// The same request for every try, whatever happened to the object since.
    fn repeatable(&self, r: &Round, i: &Intent, reading: Option<Reading>) -> Perform {
        let mut s = subject(&r.v, &r.o, &r.work, &self.installation, reading, i.at);
        (s.object.spec, s.handle) = (i.spec.clone(), i.handle.clone());
        Perform {
            subject: s,
            call: i.call.clone(),
            token: i.token.clone(),
            fresh_name: i.fresh_name.clone(),
            attempt: i.attempt,
        }
    }
    async fn perform(&self, b: &Backend, p: &Perform, pass: Pass) -> Outcome {
        let limit = Duration::from_secs(u64::from(p.call.longest_seconds.max(1)) + 10);
        let done = tokio::time::timeout(limit, b.carry_out(p, &pass)).await;
        done.unwrap_or_else(|_| Outcome::Unclear {
            why: "no answer within the longest time for this call".into(),
        })
    }

    /// Writes what came of a call. The object may have changed meanwhile, but never the intent.
    async fn record(
        &self,
        was: &Object,
        i: &Intent,
        outcome: Outcome,
        b: &Backend,
    ) -> Result<Pause, WriteError> {
        // An earlier try may have worked. Being refused now does not prove that it did not.
        let clear = match outcome {
            Outcome::Done { .. } => true,
            Outcome::Unclear { .. } | Outcome::Working { .. } => false,
            // Steps of our own are one write: refused means that nothing happened.
            _ => i.attempt == 1 || b.local || !matches!(i.call.effect, Effect::Create | Effect::Run),
        };
        loop {
            let Some(mut r) = Round::load(self.db.view(), &was.id) else { return Ok(Pause::Idle) };
            let now = self.now();
            let step = &i.call.step;
            let mut next = Pause::Now;
            let mut fault = None;
            let stray = stray_of(&r, i);
            match &outcome {
                Outcome::Done { .. } if stray.is_some() => self.with(&was.id, |m| m.failures = 0),
                Outcome::Done { handle, reading } => {
                    if i.call.effect == Effect::Delete && i.call.target == r.work.handle {
                        r.work.removed = r.work.handle.clone();
                    }
                    // A delete says nothing about where the object is, unless it deletes the object itself.
                    let other = i.call.effect == Effect::Delete && i.call.target != r.work.handle;
                    if other {
                        // The old one of a replacement.
                    } else if handle.is_some() {
                        r.work.handle = handle.clone();
                    } else if i.call.effect == Effect::Delete {
                        r.work.handle = None;
                    }
                    if stamp(&r.o) == stamp(was) {
                        r.work.finish(step, now);
                    }
                    if let Some((_, d)) = r.drift.as_mut() {
                        d.corrected.extend(i.corrects.iter().map(|p| (p.clone(), now)));
                    }
                    self.with(&was.id, |m| {
                        (m.failures, m.missing_since) = (0, None);
                        m.calls += u32::from(!b.local);
                        if m.calls > MANY_CALLS {
                            next = Pause::After(pause(&self.db.world, m.calls - MANY_CALLS));
                        }
                        if let Some(x) = reading.as_ref().filter(|x| matches!(x, Reading::Found { .. })) {
                            m.reading = Some((stamp(was), now, x.clone()));
                        }
                    });
                }
                Outcome::Refused { fault: f, permanent } => {
                    if *permanent && clear && stray.is_none() {
                        r.work.failed = Some((was.spec_version, f.clone()));
                    }
                    fault = Some(f.clone());
                }
                Outcome::NeedsReplacement { why } => {
                    let f = Fault::new(
                        "NeedsReplacement",
                        format!("this change is only possible with a new one: {why}"),
                    )
                    .fix("take the change back, or create a second object and move over");
                    r.work.failed = Some((was.spec_version, f.clone()));
                    fault = Some(f);
                }
                Outcome::Throttled { after_seconds } => {
                    let s = (*after_seconds).clamp(1, 3600);
                    b.slow_down(&self.db.world, s);
                    next = Pause::After(u64::from(s) * 1000);
                }
                Outcome::Working { why, after_seconds } => {
                    // It goes well, only slowly. The same call with the same token asks again.
                    next = Pause::After(u64::from((*after_seconds).clamp(1, 600)) * 1000);
                    r.ready(now, Answer::No, "Working", why, BY_ITSELF);
                }
                Outcome::Unclear { why } => {
                    fault =
                        Some(Fault::new("Unclear", format!("the result of `{step}` is not known: {why}")));
                }
            }
            let failures = r.timer.as_ref().map_or(0, |t| t.failures) + 1;
            if let Some(f) = &fault {
                let mut ms = pause(&self.db.world, failures.max(i.attempt));
                if f.code == "NoRoom" || f.code == "OverLimit" {
                    ms = ms.min(self.db.world.spread(ROOM_MS, 20));
                }
                next = Pause::After(ms);
                let fix = if f.fix.is_empty() { "nothing to do: it is tried again" } else { &f.fix };
                r.ready(now, Answer::No, &f.code, &f.text, fix);
            }
            let due = match next {
                Pause::After(ms) => now + ms,
                _ => 0,
            };
            let mut tx = r.tx(&self.db);
            if let Some(s) = stray.filter(|_| matches!(outcome, Outcome::Done { .. })) {
                tx.drop_row(s);
            }
            match r.v.row::<Intent>(was.id.as_str()) {
                Some(x) if clear => tx.drop_row(x),
                Some(mut x) => {
                    x.why = fault.as_ref().map_or_else(String::new, |f| f.text.clone());
                    x.after = due;
                    x.refused = matches!(outcome, Outcome::Refused { .. });
                    tx.put(x);
                }
                None => {}
            }
            match &r.timer {
                t if fault.is_some() && clear => {
                    let rev = t.as_ref().map_or(0, |t| t.rev);
                    tx.put(TimerRow { rev, object: was.id.clone(), due, failures });
                }
                t if due > 0 && matches!(outcome, Outcome::Done { .. }) => {
                    let rev = t.as_ref().map_or(0, |t| t.rev);
                    tx.put(TimerRow { rev, object: was.id.clone(), due, failures: 0 });
                }
                Some(t) if matches!(outcome, Outcome::Done { .. }) => tx.drop_row(t.clone()),
                _ => {}
            }
            if let Some(f) = fault.filter(|_| i.attempt == 1) {
                tx.audit(Some(&r.o), &format!("`{step}` failed"), Value::map([("why", f.text.into())]));
            } else if matches!(outcome, Outcome::Done { .. }) {
                tx.audit(Some(&r.o), &format!("`{step}` done"), Value::Null);
                // A signature counts for one step, once.
                let plan = orders(&r, i).plan;
                let mine = |op: &OpRow| op.step == *step && op.plan == plan;
                for mut op in r.v.operations(&was.id).into_iter().filter(mine) {
                    if matches!(op.kind, OpKind::Permit { at: Some(_) }) && i.call.loss.is_loss() {
                        op.used = true;
                        tx.put(op);
                    }
                }
            }
            match self.db.commit(tx).await {
                Err(WriteError::Conflict(_)) => sleep_ms(2).await,
                Err(WriteError::Full) => sleep_ms(5_000).await,
                Err(e) => return Err(e),
                Ok(_) => return Ok(next),
            }
        }
    }

    /// An intent without a result: did the call take effect? Nothing else happens to the object
    /// until this is known.
    async fn resume(&self, mut r: Round, i: Intent) -> Result<Pause, WriteError> {
        let now = self.now();
        if now < i.after {
            return Ok(Pause::After(i.after - now));
        }
        let b = match self.engines.of(&r.o.kind) {
            Ok(b) => b.clone(),
            Err(f) => return self.trouble(r, &f, Answer::Unknown).await,
        };
        let info = match b.info(&r.o.kind).await {
            Ok(i) => i,
            Err(f) => return self.trouble(r, &f, Answer::Unknown).await,
        };
        let trial = self.trial(&r.o, &i.call.step).await;
        let verdict = ask_gate(
            &r.v,
            &self.engines.cores(),
            trial.as_ref(),
            &r.o,
            &orders(&r, &i),
            &i.call.step,
            i.call.effect,
            &i.call.loss,
            now,
        );
        let allowed = matches!(verdict, Verdict::Go(_)) || self.off(Protection::Gate);
        // The token carries the time of the first try.
        let first = Id::parse(&i.token).map_or(i.at, |t| millis(&t));
        // It only says no again and again. If the files say something else by now, or after many tries, we
        // look for what the first try may have left, and then begin anew with a new token.
        let over = i.refused && (i.spec != r.o.spec || i.attempt > TRIES);
        match i.call.again {
            Again::Harmless if allowed => return self.call(r, i, &b).await,
            Again::Token if allowed && !over && now < first + TOKEN_MS => return self.call(r, i, &b).await,
            Again::Never if allowed && self.off(Protection::AskUnknown) => return self.call(r, i, &b).await,
            _ => {}
        }
        // A call that left can still land, and a listing can lag behind. Before that nothing is certain.
        let longest = i.call.longest_seconds.max(info.longest_call_seconds) + info.listing_delay_seconds;
        let sure = i.at + u64::from(longest) * 1000;
        if now < sure && !self.off(Protection::SettleTime) {
            let text = format!("the result of `{}` is not known yet. Looking for it soon", i.call.step);
            r.ready(now, Answer::Unknown, "Unclear", &text, BY_ITSELF);
            return self.keep(r, Pause::After(sure - now)).await;
        }
        // Nobody can look for this one except a person, and only now is there something to see.
        match i.call.again {
            Again::Never if i.call.effect == Effect::Create => {
                // A copy that nobody knows would stay for ever, so it has to go before the next try.
                let q = format!(
                    "Nobody knows whether `{}` made something. Look for it and remove it by hand. Is nothing there now?",
                    i.call.step
                );
                let answers = vec!["nothing-is-there".into()];
                if self.ask(&mut r, "UnknownResult", &q, answers, None).await?.is_none() {
                    return Ok(Pause::Idle);
                }
                let mut tx = r.tx(&self.db);
                let what = format!("a person says that `{}` left nothing", i.call.step);
                tx.audit(Some(&r.o), &what, Value::Null);
                drop_stale(&mut tx, &r.v, &r.o.id);
                tx.drop_row(i);
                self.db.commit(tx).await?;
                return Ok(Pause::Now);
            }
            Again::Never => {
                let q =
                    format!("Nobody knows whether `{}` took effect. Look at it: did it happen?", i.call.step);
                let answers = vec!["it-happened".into(), "it-did-not".into()];
                let Some(a) = self.ask(&mut r, "UnknownResult", &q, answers, None).await? else {
                    return Ok(Pause::Idle);
                };
                if a == "it-happened" {
                    r.work.finish(&i.call.step, now);
                }
                let mut tx = r.tx(&self.db);
                tx.audit(Some(&r.o), &format!("a person says about `{}`: {a}", i.call.step), Value::Null);
                drop_stale(&mut tx, &r.v, &r.o.id);
                tx.drop_row(i);
                self.db.commit(tx).await?;
                return Ok(Pause::Now);
            }
            _ => {}
        }
        let mut answered = false;
        if matches!(i.call.effect, Effect::Create | Effect::Run) {
            let found = match b.find(&self.repeatable(&r, &i, None)).await {
                Ok(f) => f,
                Err(f) => return self.trouble(r, &f, Answer::Unknown).await,
            };
            let (marked, others): (Vec<Found>, Vec<Found>) =
                found.into_iter().partition(|f| f.object.as_ref() == Some(&r.o.id));
            let mut ours: Vec<String> = marked.into_iter().map(|f| f.handle).collect();
            let unmarked: Vec<String> =
                others.into_iter().filter(|f| f.object.is_none()).map(|f| f.handle).collect();
            // It has the right name and no mark. It can be anybody's, so a person decides.
            if ours.is_empty() && !unmarked.is_empty() {
                let q = format!(
                    "The result of `{}` got lost, and {} exists without any mark. Is it ours?",
                    i.call.step,
                    unmarked.join(", ")
                );
                let answers = vec!["it-is-ours".into(), "it-is-not".into()];
                let Some(a) = self.ask(&mut r, "Unmarked", &q, answers, None).await? else {
                    return Ok(Pause::Idle);
                };
                if a == "it-is-ours" {
                    ours = unmarked;
                }
                answered = true;
            }
            match &ours[..] {
                [] => {}
                [one] => {
                    r.work.handle = Some(one.clone());
                    r.work.finish(&i.call.step, now);
                }
                many => {
                    let q = format!(
                        "several things carry the mark of this object: {}. Remove all but one by hand",
                        many.join(", ")
                    );
                    if self.ask(&mut r, "Duplicate", &q, vec!["look-again".into()], None).await?.is_some() {
                        return self.answered(r, Pause::Now).await;
                    }
                    return Ok(Pause::Idle);
                }
            }
        }
        // For a change or a delete the next reading shows what happened.
        self.with(&r.o.id, |m| m.reading = None);
        let mut tx = r.tx(&self.db);
        tx.audit(Some(&r.o), &format!("cleared `{}`", i.call.step), Value::Null);
        if answered {
            drop_stale(&mut tx, &r.v, &r.o.id);
        }
        tx.drop_row(i);
        self.db.commit(tx).await?;
        Ok(Pause::Now)
    }

    /// Everything matches. Was the plan right?
    fn settled(&self, r: &mut Round, reading: Option<&Reading>) {
        let now = self.now();
        r.work.settled = r.o.spec_version;
        match r
            .o
            .condition("Drift")
            .filter(|c| c.answer == Answer::Yes)
            .map(|c| (c.text.clone(), c.fix.clone()))
        {
            Some((text, fix)) => r.ready(now, Answer::Yes, "Drifted", &text, &fix),
            None => r.ready(now, Answer::Yes, "Settled", "everything is as described", ""),
        }
        let expected = std::mem::take(&mut r.work.expected);
        let Some(Reading::Found { values, .. }) = reading else { return };
        let real = |path: &str| values.get(path.strip_prefix("spec.").unwrap_or(path));
        // A reading may use the name of a field for something else: `copies` of a `Service` is a list of
        // copies there, and a number in the spec. Or it has another shape: `extensions` of a `Postgres` is a list in the
        // spec, and a map with a line for each in the reading. Such a pair is never the same and says nothing about the
        // plan.
        let shape = |v: &Value| match v {
            Value::List(_) => 1,
            Value::Map(_) => 2,
            _ => 0,
        };
        // Types of a cloud say themselves how their values are compared.
        let cloud = kermanich_types::get(&r.o.kind).filter(|d| d.cloud.is_some());
        let untrue = |l: &&PlanLine| {
            let path = l.path.strip_prefix("spec.").unwrap_or(&l.path);
            let t = cloud.map(|d| kermanich_model::cloud::came_true(d, path, &l.before, &l.after, values));
            l.certainty == Certainty::Exact && !l.path.is_empty() && t == Some(Some(false))
        };
        let wrong = expected.iter().find(|l| {
            if cloud.is_some() {
                return untrue(l);
            }
            l.certainty == Certainty::Exact
                && !l.path.is_empty()
                && real(&l.path).is_some_and(|x| {
                    x.is_known() && *x != Value::Null && shape(x) == shape(&l.after) && !same(x, &l.after)
                })
        });
        if let Some(l) = wrong {
            let text = format!(
                "the plan promised {} for `{}`, and it is {}",
                show(&l.after),
                l.path,
                show(real(&l.path).unwrap_or(&Value::Null))
            );
            r.o.set_condition(Condition {
                name: "PlanWasWrong".into(),
                answer: Answer::Yes,
                reason: "Different".into(),
                text,
                fix: "report this: the engine's model of this type is wrong".into(),
                since: now,
            });
        }
    }

    /// Makes the children match the complete list that the engine gave.
    async fn children(&self, mut r: Round, list: Vec<Child>, b: &Backend) -> Result<Pause, WriteError> {
        let now = self.now();
        let allowed = match b.manifest().await {
            Ok(m) => m.child_kinds.clone(),
            Err(f) => return self.trouble(r, &f, Answer::Unknown).await,
        };
        let mut tx = r.tx(&self.db);
        let mut wanted: BTreeSet<String> = BTreeSet::new();
        let mut waiting = None;
        for c in list {
            let label = format!("{}/{}", c.kind, c.name);
            let spec = match kermanich_types::get(&c.kind).filter(|_| allowed.contains(&c.kind)) {
                None => Err(format!("the engine may not create {label}")),
                Some(d) => d.check(&c.spec).map(|s| (s, d)).map_err(|p| {
                    let all: Vec<String> = p.iter().map(ToString::to_string).collect();
                    format!("the engine wants a {label} that is not valid: {}", all.join("; "))
                }),
            };
            let (mut spec, d) = match spec {
                Ok(x) => x,
                Err(e) => return self.trouble(r, &Fault::new("BadChild", e), Answer::No).await,
            };
            wanted.insert(label.clone());
            let old = r.v.named(&r.o.namespace, &label);
            crate::words::without_hint(d, r.v.format(), old.as_ref(), &mut spec);
            let Some(old) = old else {
                let id = self.db.world.id();
                let mut o = new_object(id, &c.kind, r.o.namespace.clone(), &c.name, spec, now);
                o.owner = Some(r.o.id.clone());
                o.origin = r.o.origin.clone();
                o.origin.by = r.o.label();
                if o.kind == "Secret"
                    && let Some(e) = crate::pool::of_namespace(&r.v, &o.namespace)
                {
                    crate::pool::born(&e, &mut o);
                }
                match crate::past::key_for(&r.v, &r.o, &c.name).filter(|_| o.kind == "Secret") {
                    // Never a new key in its place: nothing could be read with that.
                    Some(Err(why)) => return self.trouble(r, &Fault::new("NotThere", why), Answer::No).await,
                    Some(Ok(key)) => crate::courier::refer(&mut o, &key),
                    None => {}
                }
                tx.save(None, &o);
                let mut w = Work::new(o.id.clone());
                w.restart(&r.work.plan, false);
                tx.put(w);
                tx.audit(Some(&o), "created", Value::map([("for", r.o.label().into())]));
                waiting.get_or_insert(format!("waits for {label}, which was just created"));
                continue;
            };
            let owners = r.v.owners(&old);
            if !owners.contains(&r.o.id) {
                // Shared: the first parent made it, such as a server for several databases.
                let shared = c.shared && !owners.is_empty();
                // The key of a deleted database never becomes the one of the next: with it both would be lost.
                let kept = crate::past::has_key(&r.v, &old.id);
                let orphan = owners.is_empty() && old.origin.by == r.o.label() && !kept;
                if !shared && !orphan {
                    let f = Fault::new("NameTaken", format!("{label} exists and belongs to someone else"));
                    return self.trouble(r, &f.fix(format!("rename {label}")), Answer::No).await;
                }
                tx.link_child(&r.o.id, &old.id);
            }
            let changes = d.changes(&old.spec, &spec);
            if let Some(x) = changes.iter().find(|x| x.on_change == OnChange::Refused) {
                let f = Fault::new("BadChild", format!("{} of {label} cannot be changed", x.path));
                return self.trouble(r, &f, Answer::No).await;
            }
            if !changes.is_empty() || old.state == State::Retiring {
                let mut o = old.clone();
                (o.spec, o.state) = (spec, State::Wanted);
                o.spec_version += 1;
                o.owner.get_or_insert(r.o.id.clone());
                tx.save(Some(&old), &o);
                let mut w = r.v.work(&o.id);
                w.restart(&r.work.plan, false);
                tx.put(w);
                drop_stale(&mut tx, &r.v, &o.id);
                tx.audit(Some(&o), "changed", Value::map([("for", r.o.label().into())]));
            }
            if !old.is_ready() {
                let why = old.condition("Ready").map_or("it was just created".into(), |c| c.text.clone());
                waiting.get_or_insert(format!("waits for {label}: {why}"));
            }
        }
        let children = r.v.children(&r.o.id);
        // Nothing at all is no order to delete everything, as with files. Whatever goes itself is another
        // matter: its last step is to have no parts.
        if wanted.is_empty() && !children.is_empty() && r.o.state != State::Retiring {
            let f = Fault::new(
                "EngineMistake",
                format!("the engine names no parts any more, and {} exist. They stay", children.len()),
            );
            return self.trouble(r, &f.fix("look at the log of the engine"), Answer::Unknown).await;
        }
        for c in children.iter().filter(|c| !wanted.contains(&c.label())) {
            self.let_go(&mut tx, &r, c);
        }
        if !tx.is_empty() {
            self.db.commit(tx).await?;
            return Ok(Pause::Now);
        }
        let why = waiting.unwrap_or_else(|| "the parts it consists of exist".into());
        r.ready(now, Answer::No, "Working", &why, BY_ITSELF);
        self.keep(r, Pause::After(60_000)).await
    }
    /// A child that its parent no longer names: deleted, unless another parent has it too.
    fn let_go(&self, tx: &mut Tx, r: &Round, c: &Object) {
        if c.owner.as_ref() != Some(&r.o.id) {
            return tx.unlink_child(&r.o.id, &c.id);
        }
        match r.v.owners(c).into_iter().find(|i| *i != r.o.id) {
            Some(next) => {
                let mut o = c.clone();
                o.owner = Some(next);
                tx.save(Some(c), &o);
            }
            None => {
                order_delete(tx, &r.v, c, &r.work.plan, r.work.surprise);
                // When its parent stays, this is a delete of its own, and the limit for many counts it, once.
                // Otherwise the delete of the parent was counted, and a person has seen that.
                if r.o.state != State::Retiring && c.state != State::Retiring {
                    tx.count_delete(&r.v, c);
                }
            }
        }
    }

    /// Nothing is left outside. The gate decides about the object as well.
    async fn remove(&self, r: Round) -> Result<Pause, WriteError> {
        let now = self.now();
        let pass = match ask_gate(
            &r.v,
            &self.engines.cores(),
            None,
            &r.o,
            &r.work,
            "remove",
            Effect::Delete,
            &Loss::Nothing,
            now,
        ) {
            Verdict::Go(p) => p,
            Verdict::NeedsPerson(why) => return self.needs_permit(r, "remove", &Loss::Nothing, &why).await,
            Verdict::Never(_) => return Ok(Pause::After(300_000)),
        };
        let mut tx = self.db.tx("core");
        tx.urgent = true;
        tx.expect_object(&r.old);
        let children = r.v.children(&r.o.id);
        // First the children get their order. They go on their own, each past the gate.
        let mut waiting = false;
        for c in children.iter().filter(|c| c.state != State::Retiring || r.v.owners(c).len() > 1) {
            self.let_go(&mut tx, &r, c);
            waiting = true;
        }
        if waiting {
            if r.work.with_disks {
                tx.put(r.work.clone());
            }
            self.db.commit(tx).await?;
            return Ok(Pause::Now);
        }
        for c in &children {
            tx.save(Some(c), &Object { owner: None, ..c.clone() });
        }
        if let Some(v) = r.v.row::<VolumeRow>(r.o.id.as_str()) {
            tx.remove_volume(v, &pass);
        }
        crate::capture::removed(&r.v, &mut tx, &r.o, &pass);
        // Only one that goes with its disks still has a call whose end nobody knows.
        if let Some(i) = r.v.row::<Intent>(r.o.id.as_str()) {
            tx.drop_row(i);
        }
        if let Err(why) = crate::past::keep(&r.v, &mut tx, &r.o) {
            drop(tx);
            let f = Fault::new(
                "NotUnderstood",
                format!("{why}. It stays, because without them nobody could bring it back"),
            );
            let f = f.fix("an engine of another release may have written it. Once all machines have the same release, it goes on by itself");
            return self.trouble(r, &f, Answer::No).await;
        }
        if r.o.kind == "Secret" {
            crate::past::key_gone(&r.v, &mut tx, &r.o);
        }
        for op in r.v.operations(&r.o.id) {
            let done = op.used || op.phase == Phase::Running;
            if op.operation || op.used {
                let phase = if done { Phase::Done } else { Phase::Cancelled };
                finish(&mut tx, op, phase, "the object is gone");
            }
        }
        tx.remove_object(&r.v, &r.o, &pass);
        // The last object of a retired target takes its namespaces and its source with it.
        crate::plan::forget_empty(&mut tx, &r.v, &r.o);
        self.db.commit(tx).await?;
        Ok(Pause::Idle)
    }
}

/// The oldest operation that may begin. One at a time: while another one runs there is none.
fn next_operation(v: &View, id: &Id, now: u64) -> Option<OpRow> {
    let mut all: Vec<OpRow> = v.operations(id).into_iter().filter(|o| o.operation).collect();
    if all.iter().any(|o| o.phase == Phase::Running) {
        return None;
    }
    all.retain(|o| match o.kind {
        OpKind::Plain => true,
        OpKind::Permit { at: Some(at) } => at <= now && now < at + crate::gate::PERMIT_MS,
        _ => false,
    });
    all.into_iter().min_by(|a, b| (a.created, &a.id).cmp(&(b.created, &b.id)))
}
fn running(r: &Round) -> Vec<OpRow> {
    let mine = |o: &OpRow| o.operation && o.phase == Phase::Running;
    r.v.operations(&r.o.id).into_iter().filter(mine).collect()
}
/// A claim that stops what would happen now: until when, and why.
const HELD: &str = "wait, or end it: `kermanich cancel`, or for a capture `kermanich env drop`";
fn held(r: &Round, now: u64) -> Option<(u64, String)> {
    if let Some(why) = crate::capture::closed(&r.v, &r.o) {
        return Some((now + 60_000, why));
    }
    let goes = r.o.state == State::Retiring;
    // A `Service` keeps its copies by itself, and only its version stays.
    let changes = r.o.kind != "Service" && r.work.settled != 0 && r.work.settled != r.o.spec_version;
    r.v.operations(&r.o.id).into_iter().find_map(|op| match op.kind {
        OpKind::Claim { kind, until, .. } if until > now => {
            let stops = match kind {
                ClaimKind::Hold => goes,
                ClaimKind::Freeze => goes || changes,
                _ => false,
            };
            let by = &op.asked.by;
            let what = if goes { "is not deleted" } else { "does not change" };
            stops
                .then(|| (until, format!("{} {what}: {by} holds `{}` with {}", op.label, kind.name(), op.id)))
        }
        _ => None,
    })
}
/// Does this value hold the text somewhere?
fn names(v: &Value, text: &str) -> bool {
    match v {
        Value::Text(t) => t == text,
        Value::List(l) => l.iter().any(|x| names(x, text)),
        Value::Map(m) => m.values().any(|x| names(x, text)),
        _ => false,
    }
}
/// The stray that this call is about, if it is about one.
fn stray_of(r: &Round, i: &Intent) -> Option<StrayRow> {
    let h = i.handle.as_ref().filter(|h| r.work.handle.as_ref() != Some(*h))?;
    r.v.row(&format!("{}/{h}", r.o.id))
}
/// What ordered this call: the plan of the object, or the sweep.
fn orders(r: &Round, i: &Intent) -> Work {
    match stray_of(r, i) {
        Some(s) => Work { plan: stray_plan(&s.handle), surprise: false, ..r.work.clone() },
        None => r.work.clone(),
    }
}
fn question_id(o: &Object, code: &str) -> String {
    op_id(&o.id, code, &stamp(o).to_string())
}
/// Whether somebody has signed for this very question before it was asked, with the whole plan: `approve --plan`.
fn already(
    v: &View,
    w: &Work,
    plan: &str,
    step: &str,
    lost: &[Lost],
    now: u64,
) -> (Option<u64>, Vec<String>) {
    let same = |s: &&Signed| {
        (s.plan.as_str(), s.step.as_str(), s.lost.as_slice()) == (plan, step, lost)
            && s.at <= now
            && now < s.at + LONGEST_MS
            && v.rows::<ApproverRow>("").iter().any(|a| a.approver.key == s.key)
    };
    let s = w.signed.as_ref().filter(same);
    (s.map(|_| now), s.map(|s| s.by.clone()).into_iter().collect())
}
/// Asks for the permit of a delete that has not begun.
pub fn ask(tx: &mut Tx, v: &View, o: &Object, order: &Leave, step: &str, loss: &Loss, why: &str) {
    let mut r = Round::load(v.clone(), &o.id).expect("it is in this picture");
    r.work.plan = order.plan.clone();
    let id = op_id(&o.id, step, &order.plan);
    let rev = v.row::<OpRow>(&id).map_or(0, |op| op.rev);
    let (at, by) = already(v, &r.work, &order.plan, step, &lost(loss, o), tx.now);
    match at {
        None => add_op(tx, &r, rev, id, step, loss, why, OpKind::Permit { at }),
        Some(_) => {
            let d = [("operation", id.as_str().into()), ("by", by.join(", ").into())];
            tx.audit(Some(o), "permitted with its whole plan", Value::map(d));
            tx.put(OpRow {
                signed_by: by,
                ..op_row(tx.now, &r, rev, id, step, loss, why, OpKind::Permit { at })
            });
        }
    }
}
/// Is a permit from then still good?
pub fn covers_now(at: u64, now: u64) -> bool {
    at <= now && now < at + crate::gate::PERMIT_MS
}
/// The first step of a delete.
pub struct First {
    pub step: String,
    pub effect: Effect,
    pub loss: Loss,
    /// `false`: it cannot be known yet, because something else has to happen before.
    pub known: bool,
}
pub async fn first_step(engines: &Engines, v: &View, old: &Object, installation: &str, now: u64) -> First {
    let first = |loss, known| First { step: "remove".into(), effect: Effect::Delete, loss, known };
    let data = kermanich_types::get(&old.kind).is_none_or(|d| d.holds_data);
    let fallback = if data { Loss::Data } else { Loss::Nothing };
    let Ok(b) = engines.of(&old.kind) else { return first(fallback, false) };
    let o = Object { state: State::Retiring, ..old.clone() };
    let mut work = v.work(&o.id);
    work.done.clear();
    let mut s = subject(v, &o, &work, installation, None, now);
    s.reading = Some(b.read(&s).await);
    match b.next(s).await.map(|n| n.step) {
        Ok(Step::Call(c)) => First { step: c.step, effect: c.effect, loss: c.loss, known: true },
        Ok(Step::Gone) => first(Loss::Nothing, true),
        _ => first(fallback, false),
    }
}
#[allow(clippy::too_many_arguments)]
fn op_row(
    now: u64,
    r: &Round,
    rev: u64,
    id: String,
    step: &str,
    loss: &Loss,
    reason: &str,
    kind: OpKind,
) -> OpRow {
    OpRow {
        rev,
        id,
        object: r.o.id.clone(),
        label: r.o.label(),
        step: step.into(),
        plan: r.work.plan.clone(),
        loses: loses(loss, &r.o),
        reason: reason.into(),
        created: now,
        operation: false,
        asked: Asked { by: "core".into(), from: AskedFrom::Controller, reason: r.o.origin.commit.clone() },
        input: Value::Null,
        phase: Phase::Planned,
        ended: 0,
        result: String::new(),
        lost: if matches!(kind, OpKind::Permit { .. }) { lost(loss, &r.o) } else { vec![] },
        signed_by: vec![],
        used: false,
        kind,
    }
}
#[allow(clippy::too_many_arguments)]
fn add_op(tx: &mut Tx, r: &Round, rev: u64, id: String, step: &str, loss: &Loss, reason: &str, kind: OpKind) {
    let d = [("operation", id.as_str().into()), ("why", reason.into())];
    tx.audit(Some(&r.o), "waits for a person", Value::map(d));
    tx.put(op_row(tx.now, r, rev, id, step, loss, reason, kind));
}

/// Objects by the time of their next turn. Each is in it at most once, with its earliest time.
#[derive(Default)]
struct Queue {
    due: HashMap<Id, u64>,
    order: BTreeSet<(u64, Id)>,
}
impl Queue {
    fn set(&mut self, id: Id, at: u64) {
        let at = self.due.get(&id).map_or(at, |old| at.min(*old));
        if let Some(old) = self.due.insert(id.clone(), at) {
            self.order.remove(&(old, id.clone()));
        }
        self.order.insert((at, id));
    }
    fn next(&self) -> Option<u64> {
        self.order.first().map(|x| x.0)
    }
    fn pop(&mut self, now: u64) -> Option<Id> {
        if self.next()? > now {
            return None;
        }
        let (_, id) = self.order.pop_first()?;
        self.due.remove(&id);
        Some(id)
    }
}

/// Time in an ID.
pub fn millis(id: &Id) -> u64 {
    const A: &[u8] = b"0123456789abcdefghjkmnpqrstvwxyz";
    id.as_str().bytes().take(10).fold(0, |n, b| n << 5 | A.iter().position(|x| *x == b).unwrap_or(0) as u64)
}
fn show(v: &Value) -> String {
    v.to_json().map_or_else(|_| "something that cannot be shown".into(), |j| j.to_string())
}
/// Equal, also when one amount is written in two ways.
fn same(a: &Value, b: &Value) -> bool {
    let text = |v: &Value| match v {
        Value::Text(s) => s.clone(),
        Value::Int(i) => i.to_string(),
        _ => String::new(),
    };
    let (x, y) = (text(a), text(b));
    let equal = |f: fn(&str) -> Option<u64>| f(&x).is_some() && f(&x) == f(&y);
    a == b || equal(units::size) || equal(units::duration)
}
