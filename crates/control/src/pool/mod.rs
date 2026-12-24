//! Pools of test environments: `spec15-test-environments.md`, sections 6 and 7.
//!
//! A pool keeps some environments ready, all made from one capture. Whoever takes one has it alone, and it is reset
//! before anybody else gets it. Each environment is a target of its own that is in no repository, so patches, `why`,
//! limits and everything else work there as anywhere.
pub mod disk;
pub mod environment;

use crate::{
    api::{Api, not_found},
    builtin::{Context, Controller, change, next, refused, retiring, set, volume, wait, write},
    capture::{self, CaptureRow, Kept, KeptSecret},
    ci::side,
    courier,
    db::{NamespaceRow, Row, SourceRow, Tx, View, VolumeRow, new_object},
    driver, mode,
    people::{Rights, same},
};
use kermanich_model::{Condition, Id, Object, Origin, State, Value, units};
use kermanich_proto::{
    BoxFuture, Fault,
    cluster::Role,
    disk::{BASE, CROWDED, FULL, NEARLY_FULL, share},
    engine::{Next, Outcome, Perform, Reading, Step, Subject},
    env::{EnvReply, EnvView, PoolView, Stage, Taken, WaitView},
    node::{LUKS_BYTES, VolumeWant},
    secrets::{Reply, Request},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const POOL: &str = "TestPool";
pub const KIND: &str = "Environment";
/// A lease by hand, if nobody says how long.
pub const LEASE_MS: u64 = 3_600_000;
/// Whoever waits asks again every few seconds. After so long without a question nobody is there any more.
const GONE_MS: u64 = 30_000;
/// So many in a row that never got ready, and the pool stops.
const FAILURES: u32 = 3;
const CONTENT: &str = "content";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EnvStage {
    /// Its programs start for the first time, on copies of the capture.
    Making,
    Stopping,
    Closing,
    /// The first copy becomes the base.
    Basing,
    /// New copies of the base are made.
    Copying,
    /// Programs start on them, and it is read whether all is as in the capture.
    Starting,
    Ready,
    Unfit,
    Leaving,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EnvRow {
    #[serde(skip)]
    pub rev: u64,
    /// The object `Environment`.
    pub id: Id,
    pub pool: Id,
    pub name: String,
    pub path: String,
    /// Path from the namespace of the capture, and the namespace here. The first one is the environment itself.
    pub spaces: Vec<(String, Id)>,
    pub capture: Id,
    pub commit: String,
    pub stage: EnvStage,
    pub since: u64,
    pub began: u64,
    /// When programs began on the disks of now.
    pub started: u64,
    /// The base is there.
    pub based: bool,
    pub was_ready: bool,
    /// Of the copies in use. Each reset takes the next one.
    pub number: u64,
    pub disks: Vec<capture::Disk>,
    pub secrets: Vec<KeptSecret>,
    pub lease: Option<Lease>,
    pub kept: bool,
    pub why: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Lease {
    pub who: String,
    pub began: u64,
    pub until: u64,
    /// Whoever asks with the same one again gets the same environment: an answer can be lost.
    pub request: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PoolRow {
    #[serde(skip)]
    pub rev: u64,
    pub pool: Id,
    /// Names are not used twice.
    pub last_number: u64,
    /// Those that never got ready, in a row, and why the last one did not.
    pub failures: u32,
    pub last: String,
    /// The files of the pool that these failures belong to.
    pub version: u64,
}
/// Somebody who waits for an environment.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TakerRow {
    #[serde(skip)]
    pub rev: u64,
    pub pool: Id,
    pub request: String,
    pub who: String,
    pub since: u64,
    pub asked: u64,
}
macro_rules! row {
    ($t:ty, $table:literal, $s:ident => $key:expr) => {
        impl Row for $t {
            const TABLE: kermanich_store::Table = $table;
            fn key(&$s) -> String {
                $key
            }
            fn rev(&mut self) -> &mut u64 {
                &mut self.rev
            }
        }
    };
}
row!(EnvRow, "environments", self => self.id.to_string());
row!(PoolRow, "test_pools", self => self.pool.to_string());
row!(TakerRow, "takers", self => format!("{}/{}", self.pool, self.request));

impl EnvRow {
    pub fn target(&self) -> &Id {
        &self.spaces[0].1
    }
    pub fn namespaces(&self) -> Vec<Id> {
        self.spaces.iter().map(|s| s.1.clone()).collect()
    }
    pub fn space(&self, at: &str) -> Option<&Id> {
        self.spaces.iter().find(|s| s.0 == at).map(|s| &s.1)
    }
    fn at(&self, namespace: &Id) -> Option<&str> {
        self.spaces.iter().find(|s| s.1 == *namespace).map(|s| s.0.as_str())
    }
    pub fn objects(&self, v: &View) -> Vec<Object> {
        self.spaces.iter().flat_map(|s| v.in_namespace(&s.1)).collect()
    }
    /// What the capture has for this volume. `None`: a patch has added it.
    pub fn captured(&self, o: &Object) -> Option<&capture::Disk> {
        let at = self.at(&o.namespace)?;
        self.disks.iter().find(|d| d.at == at && d.label == o.label())
    }
    /// The volumes of the capture that are there now, with what they began with.
    pub fn volumes(&self, v: &View) -> Vec<(Object, &capture::Disk)> {
        let one = |d| -> Option<(Object, &capture::Disk)> {
            let d: &capture::Disk = d;
            Some((v.named(self.space(&d.at)?, &d.label)?, d))
        };
        self.disks.iter().filter_map(one).collect()
    }
    pub fn secret(&self, o: &Object) -> Option<&KeptSecret> {
        let at = self.at(&o.namespace)?;
        self.secrets.iter().find(|s| s.at == at && s.label == o.label())
    }
    pub fn is_of(&self, who: &str) -> bool {
        self.lease.as_ref().is_some_and(|l| same(&l.who, who))
    }
    /// The objects of its files, already as they are here. `None`: nobody can say it.
    pub fn content(&self, v: &View) -> Option<Vec<Kept>> {
        v.kept(&self.id, CONTENT)
    }
}
/// The environment that this namespace belongs to.
pub fn of_namespace(v: &View, namespace: &Id) -> Option<EnvRow> {
    v.rows::<EnvRow>("").into_iter().find(|e| e.at(namespace).is_some())
}
/// The one that this path lies in, unless somebody keeps it: then it is a namespace as any other.
pub fn at(v: &View, path: &str) -> Option<EnvRow> {
    if v.of_kind(KIND).is_empty() {
        return None;
    }
    let its = |e: &EnvRow| !e.kept && crate::patch::within(&e.path, path);
    v.rows::<EnvRow>("").into_iter().find(its)
}
/// The object of the capture that this one stands for, while no person keeps the environment.
pub fn copied_from(v: &View, o: &Object) -> Option<Id> {
    // Most installations have none, and this is asked for every object in every turn.
    if v.of_kind(KIND).is_empty() {
        return None;
    }
    let e = of_namespace(v, &o.namespace).filter(|e| !e.kept)?;
    let at = e.at(&o.namespace)?;
    let same = |k: &Kept| k.at == at && k.kind == o.kind && k.name == o.name;
    capture::content(v, &e.capture)?.into_iter().find(same).map(|k| k.id)
}
/// Its environment goes as a whole, and everything that it has outside lies on copies which belong to this environment. So
/// nobody asks its engine to delete anything: a server that never started could not answer. No data goes with this. It goes
/// with the disks, and each of them has to pass the gate with all of its facts.
///
/// Whatever is missing or does not fit: the engine is asked, as for every other object. `begun`: all of this was seen, and
/// its parts have got their order, so they may be gone by now. The caller asks for the mode.
pub fn goes_with_its_disks(v: &View, o: &Object, begun: bool) -> bool {
    if o.kind != "Postgres" || o.state != State::Retiring || capture::elsewhere(o).is_some() {
        return false;
    }
    let e = of_namespace(v, &o.namespace).filter(|e| !e.kept && e.stage == EnvStage::Leaving);
    e.is_some_and(|e| begun || only_on_copies(v, &e, o))
}
/// Every disk below this object is one of this environment. Without any disk nobody knows where the data is.
fn only_on_copies(v: &View, e: &EnvRow, o: &Object) -> bool {
    let (mut below, mut disks) = (v.children(&o.id), vec![]);
    let mut seen = std::collections::BTreeSet::new();
    while let Some(c) = below.pop() {
        if seen.insert(c.id.clone()) {
            below.extend(v.children(&c.id));
            disks.extend((c.kind == "Volume").then_some(c));
        }
    }
    !disks.is_empty() && disks.iter().all(|d| disk::ordered_as_copy(v, e, d) == Some(true))
}
/// A secret of the capture is not made anew: it refers to the value that the capture holds.
pub fn born(e: &EnvRow, o: &mut Object) {
    if o.kind == "Secret"
        && let Some(s) = e.secret(o)
    {
        courier::refer(o, &s.is);
    }
}

// ---- the pool ----

struct Rules {
    of: String,
    capture: String,
    ready: usize,
    most: usize,
    longest: u64,
    hosts: String,
    schedules: bool,
}
fn rules(v: &View, o: &Object) -> Rules {
    let text = |f: &str| o.spec.get(f).and_then(Value::as_text).unwrap_or("").to_owned();
    let n = |f: &str, d: usize| {
        o.spec.get(f).and_then(Value::as_int).and_then(|n| n.try_into().ok()).unwrap_or(d)
    };
    let of = text("of");
    Rules {
        of: if of.is_empty() { v.path(&o.namespace) } else { of },
        capture: text("capture"),
        ready: n("ready", 1),
        most: n("most", 4),
        longest: units::duration(&text("longest")).unwrap_or(4 * LEASE_MS),
        hosts: text("hosts"),
        schedules: o.spec.get("schedules") == Some(&true.into()),
    }
}
fn envs(v: &View, pool: &Id) -> Vec<EnvRow> {
    let mut all: Vec<EnvRow> = v.rows("");
    all.retain(|e| e.pool == *pool && !e.kept);
    all.sort_by(|a, b| (a.began, &a.id).cmp(&(b.began, &b.id)));
    all
}
/// Those who wait, the next one first: whoever has the fewest here, and of these who has waited longest.
fn waiting(v: &View, pool: &Id, now: u64) -> Vec<TakerRow> {
    let mut left: Vec<TakerRow> = v.rows(&format!("{pool}/"));
    left.retain(|t| now.saturating_sub(t.asked) < GONE_MS);
    in_turn(left, envs(v, pool).into_iter().filter_map(|e| Some(e.lease?.who)).collect())
}
fn in_turn(mut left: Vec<TakerRow>, mut has: Vec<String>) -> Vec<TakerRow> {
    left.sort_by(|a, b| (a.since, &a.request).cmp(&(b.since, &b.request)));
    let mut out = vec![];
    while !left.is_empty() {
        let count = |who: &String| has.iter().filter(|h| side(h) == side(who)).count();
        let i = (0..left.len()).min_by_key(|i| (count(&left[*i].who), *i)).expect("somebody is left");
        let t = left.remove(i);
        // The next one counts as if this one had got something.
        has.push(t.who.clone());
        out.push(t);
    }
    out
}

pub struct TestPools;
#[derive(Debug, Serialize, Deserialize)]
pub struct Seen {
    /// Why none can be made, and what to do.
    trouble: Option<(String, String)>,
    /// Why there is no room for one more, and what to do. Nothing to do: it is only not known yet.
    no_room: Option<(String, String)>,
    failures: u32,
    last: String,
    /// Nobody has these, and they have to go: unfit, made from another capture, too many, or their machine needs room.
    going: Vec<Id>,
    /// Somebody has it, and it ends all the same, because the volumes of its machine would fail soon.
    ending: Option<(Id, u8)>,
    lent: usize,
    ready: usize,
    /// Being made or reset.
    coming: usize,
    all: usize,
    waiting: usize,
    /// So many should be there that nobody has.
    want: usize,
    most: usize,
    /// Takers that ask no more.
    old: Vec<String>,
}
/// Only of the same target: whoever writes these files may read that data.
fn capture_of(v: &View, pool: &Object, r: &Rules) -> Option<CaptureRow> {
    let space = v.namespace_at(&r.of).filter(|n| Some(&n.target) == pool.origin.target.as_ref())?;
    let o = v.named(&space.id, &format!("{}/{}", capture::KIND, r.capture))?;
    v.row::<CaptureRow>(o.id.as_str()).filter(|c| c.stage == Stage::Done && o.state == State::Wanted)
}
fn trouble(v: &View, pool: &Object, r: &Rules) -> Option<(String, String)> {
    let Some(c) = capture_of(v, pool, r) else {
        let own = v.namespace_at(&r.of).is_none_or(|n| Some(&n.target) == pool.origin.target.as_ref());
        if !own {
            let text = format!("{} belongs to another target than this pool", r.of);
            return Some((text, "put the pool into the files of that target".into()));
        }
        let make = format!("kermanich env capture {} --name {}", r.of, r.capture);
        return Some((format!("there is no complete capture {} of {}", r.capture, r.of), make));
    };
    let Some(content) = capture::content(v, &c.id) else {
        return Some(("nobody can read what the capture holds".into(), "make another one".into()));
    };
    let route = content.iter().find(|k| k.kind == "Route" && k.owner.is_none());
    if let Some(k) = route.filter(|_| r.hosts.is_empty()) {
        return Some((
            format!("Route/{} would have the same host in every environment", k.name),
            "say in `hosts` how they are called, such as {name}-{env}.test.example.com".into(),
        ));
    }
    None
}
/// What an environment takes of a disk: its base, its copy, and a second copy during a reset. Every one of them needs that
/// room for itself, because all of them can be reset at once, and the old copies stay until the last new one is there. With
/// less, each gets some of its new copies and waits for the others for ever.
fn with_reset(bytes: u64) -> u64 {
    3 * share(bytes + LUKS_BYTES)
}
const MORE_ROOM: &str = "give that machine a larger disk for volumes, delete volumes there that nobody needs, or drop an \
                         environment that somebody keeps (`kermanich env list`)";
/// What a person can do while the pool waits for something that does not come by itself.
fn helps(seen: &Seen) -> String {
    let missing = seen.want > seen.ready + seen.coming;
    match &seen.no_room {
        _ if !missing => String::new(),
        Some((_, fix)) if seen.all < seen.most => fix.clone(),
        None if seen.all < seen.most => String::new(),
        _ if seen.waiting > 0 => {
            "wait until somebody gives one back (`kermanich env list`), or raise `most` of the pool".into()
        }
        _ => String::new(),
    }
}
/// A machine that cannot promise what one more environment takes, or has not said it. A core that has just begun knows of no
/// machine what room it has, and an environment that is made then may have none for its reset.
fn no_room(c: &Context, v: &View, disks: &[capture::Disk]) -> Option<(String, String)> {
    let mut each: BTreeMap<&Id, u64> = BTreeMap::new();
    for d in disks {
        *each.entry(&d.node).or_default() += with_reset(d.bytes);
    }
    each.into_iter().find_map(|(node, one)| {
        let Some(p) = c.nodes.pool(node) else {
            let text = format!("{} has not said yet how much room it has", capture::machine(v, node));
            return Some((text, String::new()));
        };
        let free = p.bytes.saturating_sub(p.promised.max(ordered(v, node)));
        (free < one).then(|| {
            let text = format!(
                "{} has no room for one more: with its reset an environment needs {} MiB there that are not promised yet, \
                 and there are {}",
                capture::machine(v, node),
                one >> 20,
                free >> 20
            );
            (text, format!("{MORE_ROOM}, or make a capture with smaller disks"))
        })
    })
}
/// What the core has ordered on this machine. The machine itself says it only every 100 s, and until then a pool could make
/// far too many.
fn ordered(v: &View, node: &Id) -> u64 {
    let volumes = v.rows::<VolumeRow>("").into_iter().filter(|r| r.node == *node);
    let volumes =
        volumes.map(|r| if let VolumeWant::Exists { bytes, .. } = r.want { bytes + LUKS_BYTES } else { 0 });
    let on = |d: &&capture::Disk| d.node == *node;
    let captures = v.rows::<CaptureRow>("");
    let made = |d: &&capture::Disk| v.row::<VolumeRow>(d.is.as_str()).is_some();
    let captures =
        captures.iter().flat_map(|c| &c.disks).filter(on).filter(made).map(|d| d.bytes + LUKS_BYTES);
    let all = v.rows::<EnvRow>("");
    // The disks of a kept one are volumes as any other.
    let copies =
        all.iter().filter(|e| !e.kept).flat_map(|e| &e.disks).filter(on).map(|d| with_reset(d.bytes));
    volumes.sum::<u64>() + captures.sum::<u64>() + copies.sum::<u64>()
}
fn look(c: &Context, v: &View, o: &Object, now: u64) -> Seen {
    let r = rules(v, o);
    let all = envs(v, &o.id);
    let capture = capture_of(v, o, &r);
    let row = v.row::<PoolRow>(o.id.as_str()).filter(|p| p.version == o.spec_version);
    // Once it is told to leave, it is out of the count. Telling it again would only be in its way.
    let told = |e: &EnvRow| v.object(&e.id).is_none_or(|o| o.state == State::Retiring);
    let idle = all.iter().filter(|e| e.lease.is_none() && e.stage != EnvStage::Leaving && !told(e));
    // Missing is not other: while nobody can read the capture, everything stays as it is.
    let outdated = |e: &EnvRow| {
        e.stage == EnvStage::Unfit
            || o.state == State::Retiring
            || capture.as_ref().is_some_and(|c| c.id != e.capture)
    };
    let (old, usable): (Vec<&EnvRow>, Vec<&EnvRow>) = idle.partition(|e| outdated(e));
    let (ready, coming): (Vec<&EnvRow>, Vec<&EnvRow>) =
        usable.into_iter().partition(|e| e.stage == EnvStage::Ready);
    let waiting = waiting(v, &o.id, now).len();
    let want = r.ready + waiting;
    let more = (ready.len() + coming.len()).saturating_sub(want).max(all.len().saturating_sub(r.most));
    let disks = capture.map(|c| c.disks).unwrap_or_default();
    let used = disks.iter().filter_map(|d| Some((c.nodes.pool_used(&d.node)?, &d.node))).max();
    // Before anybody's snapshots.
    let more = if used.is_some_and(|u| u.0 >= NEARLY_FULL) { ready.len() } else { more };
    let mut going: Vec<Id> = old.iter().map(|e| e.id.clone()).collect();
    going.extend(ready.iter().rev().take(more).map(|e| e.id.clone()));
    // One at a time, and only when no other room is on its way back. LVM counts what a copy shares with its base, so nobody
    // knows which one has written most. The one that was taken first has had the most of it.
    let quiet = going.is_empty() && !all.iter().any(|e| e.stage == EnvStage::Leaving || told(e));
    let lent = all.iter().filter(|e| e.lease.is_some() && e.stage == EnvStage::Ready);
    let first = lent.min_by_key(|e| e.lease.as_ref().map(|l| l.began));
    let ending = used.filter(|u| u.0 >= FULL && quiet).and_then(|u| Some((first?.id.clone(), u.0)));
    let full = |(used, node): (u8, &Id)| {
        let text = format!("the disk for volumes of {} is {used} % full", capture::machine(v, node));
        (text, MORE_ROOM.to_owned())
    };
    let takers = v.rows::<TakerRow>(&format!("{}/", o.id)).into_iter();
    Seen {
        trouble: trouble(v, o, &r),
        no_room: used.filter(|u| u.0 >= CROWDED).map(full).or_else(|| no_room(c, v, &disks)),
        failures: row.as_ref().map_or(0, |r| r.failures),
        last: row.map(|r| r.last).unwrap_or_default(),
        going,
        ending,
        lent: all.iter().filter(|e| e.lease.is_some()).count(),
        ready: ready.len().saturating_sub(more),
        coming: coming.len(),
        all: all.len(),
        waiting,
        want,
        most: r.most,
        old: takers.filter(|t| now.saturating_sub(t.asked) >= GONE_MS).map(|t| t.request).collect(),
    }
}
fn decide(s: &Subject, seen: &Seen) -> Step {
    let list = |l: Vec<Value>| Value::map([("which", Value::List(l))]);
    if !seen.going.is_empty() {
        return change("away", list(seen.going.iter().map(|i| i.as_str().into()).collect()));
    }
    if let Some((id, used)) = &seen.ending {
        let why = format!("the disk for volumes of its machine was {used} % full");
        return change("end-lent", Value::map([("which", id.as_str().into()), ("why", why.into())]));
    }
    if !seen.old.is_empty() {
        return change("forget-takers", list(seen.old.iter().map(|t| t.as_str().into()).collect()));
    }
    if retiring(s) {
        return match (seen.lent, seen.all) {
            (0, 0) => Step::Gone,
            (0, n) => wait(2, format!("{n} environments are leaving")),
            (n, _) => wait(10, format!("{n} environments are lent. They go when their time is over")),
        };
    }
    if let Some((text, fix)) = &seen.trouble {
        return Step::Failed(Fault::new("NoCapture", text.clone()).fix(fix.clone()));
    }
    if seen.failures >= FAILURES {
        let n = seen.failures;
        let text = format!("{n} environments in a row did not get ready. The last one: {}", seen.last);
        return Step::Failed(
            Fault::new("NeverReady", text)
                .fix("repair it, make another capture, and name that one in the pool"),
        );
    }
    let missing = seen.want > seen.ready + seen.coming;
    match () {
        () if missing && seen.all < seen.most => match &seen.no_room {
            Some((why, _)) => wait(30, format!("{why}, so no environment is made")),
            None => change("make", Value::Null),
        },
        () if missing && seen.waiting > 0 => {
            wait(5, format!("{} wait, and there are {} environments at most", seen.waiting, seen.most))
        }
        () if seen.coming > 0 => wait(5, format!("{} environments are being made or reset", seen.coming)),
        () => Step::Settled { recheck_seconds: 30 },
    }
}
impl Controller for TestPools {
    const KIND: &'static str = POOL;
    type Seen = Seen;
    fn look<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<Seen, Reading>> {
        Box::pin(async move { Ok(look(c, &c.db.view(), &s.object, s.now)) })
    }
    fn next(&self, s: &Subject, seen: Seen) -> Next {
        let mut n = next(s, decide(s, &seen));
        n.fix = helps(&seen);
        let counts = [("ready", seen.ready), ("coming", seen.coming), ("lent", seen.lent)];
        for (k, x) in counts.into_iter().chain([("waiting", seen.waiting)]) {
            set(&mut n.status, k, (x as i64).into());
        }
        n
    }
    fn act<'a>(&'a self, c: &'a Context, p: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            let o = &p.subject.object;
            let which = p.call.request.get("which");
            match p.call.step.as_str() {
                "away" => {
                    let which = crate::builtin::ids(which);
                    write(c, |v, tx| {
                        for e in which.iter().filter_map(|i| v.row::<EnvRow>(i.as_str())) {
                            // Somebody may have taken it since.
                            if let Some(x) = v.object(&e.id).filter(|_| e.lease.is_none())
                                && driver::order_delete_alone(tx, v, &x, &v.work(&o.id).plan, false)
                            {
                                tx.put(e);
                            }
                        }
                        Ok(())
                    })
                    .await
                }
                "end-lent" => {
                    let text = |k: &str| p.call.request.get(k).and_then(Value::as_text).unwrap_or_default();
                    let (id, why) = (text("which"), text("why"));
                    write(c, |v, tx| {
                        let e = v.row::<EnvRow>(id);
                        if let Some(e) = e.filter(|e| e.pool == o.id && !e.kept && e.stage == EnvStage::Ready)
                        {
                            tx.audit(
                                v.object(&e.id).as_ref(),
                                "lease ended",
                                Value::map([("why", why.into())]),
                            );
                            // From here on it is nobody's, and the pool throws it away.
                            let (lease, stage, since) = (None, EnvStage::Unfit, tx.now);
                            tx.put(EnvRow { lease, stage, since, why: why.into(), ..e });
                        }
                        Ok(())
                    })
                    .await
                }
                "forget-takers" => {
                    let which = which.and_then(Value::as_list).unwrap_or_default();
                    write(c, |v, tx| {
                        let row = |r: &Value| v.row::<TakerRow>(&format!("{}/{}", o.id, r.as_text()?));
                        for t in which.iter().filter_map(row) {
                            if tx.now.saturating_sub(t.asked) >= GONE_MS {
                                tx.drop_row(t);
                            }
                        }
                        Ok(())
                    })
                    .await
                }
                "make" => {
                    if let Err(fault) = mode::look(c).await.needed() {
                        return Outcome::Refused { fault, permanent: false };
                    }
                    write(c, |v, tx| make(c, v, tx, o, &v.work(&o.id).plan)).await
                }
                s => refused("Bug", format!("unknown step {s}")),
            }
        })
    }
}

/// One more environment, with everything of it in one change. From here on it takes care of itself.
fn make(c: &Context, v: &View, tx: &mut Tx, pool: &Object, plan: &str) -> Result<(), Outcome> {
    let changed = |t: &str| refused("Changed", t.to_owned());
    let r = rules(v, pool);
    if envs(v, &pool.id).len() >= r.most {
        return Ok(());
    }
    let old = v.row::<PoolRow>(pool.id.as_str());
    let same = old.as_ref().filter(|w| w.version == pool.spec_version);
    let last_number = old.as_ref().map_or(0, |w| w.last_number) + 1;
    tx.put(PoolRow {
        rev: old.as_ref().map_or(0, |w| w.rev),
        pool: pool.id.clone(),
        last_number,
        failures: same.map_or(0, |w| w.failures),
        last: same.map(|w| w.last.clone()).unwrap_or_default(),
        version: pool.spec_version,
    });
    let cap = capture_of(v, pool, &r).ok_or_else(|| changed("the capture is gone"))?;
    let content = capture::content(v, &cap.id).ok_or_else(|| changed("nobody can read the capture"))?;
    // Nobody orders it away at the same moment.
    tx.expect_object(&v.object(&cap.id).ok_or_else(|| changed("the capture is gone"))?);
    let name = format!("{}-{last_number}", pool.name);
    let path = format!("{}/{name}", v.path(&pool.namespace).trim_end_matches('/'));
    if v.namespace_at(&path).is_some() {
        return Err(changed(&format!("there is a namespace {path} already")));
    }
    let mut ats: Vec<String> = content.iter().map(|k| k.at.clone()).chain([String::new()]).collect();
    ats.sort();
    ats.dedup();
    let spaces: Vec<(String, Id)> = ats.into_iter().map(|at| (at, c.db.world.id())).collect();
    for (at, n) in &spaces {
        let path = if at.is_empty() { path.clone() } else { format!("{path}/{at}") };
        let (target, leaving, formerly) = (spaces[0].1.clone(), false, vec![]);
        let (made_at, since) = (v.revision() + 1, tx.now);
        tx.put(NamespaceRow { rev: 0, id: n.clone(), path, target, leaving, formerly, made_at, since });
    }
    let e = EnvRow {
        rev: 0,
        id: c.db.world.id(),
        pool: pool.id.clone(),
        name: name.clone(),
        path,
        spaces,
        capture: cap.id.clone(),
        commit: cap.commit.clone(),
        stage: EnvStage::Making,
        since: tx.now,
        began: tx.now,
        started: tx.now,
        based: false,
        was_ready: false,
        number: BASE,
        disks: cap.disks.clone(),
        secrets: cap.secrets.clone(),
        lease: None,
        kept: false,
        why: String::new(),
    };
    tx.put(SourceRow {
        rev: 0,
        target: e.target().clone(),
        repository: String::new(),
        folder: format!("the pool {}", pool.name),
        commit: cap.commit.clone(),
        detached: false,
        accept: None,
        at: tx.now,
        patches: vec![],
        again: false,
    });
    let own = content.into_iter().filter(|k| k.owner.is_none());
    let own: Vec<Kept> = own.map(|k| here(k, &r, &name)).collect();
    let mut o = new_object(e.id.clone(), KIND, pool.namespace.clone(), &name, Value::Null, tx.now);
    (o.owner, o.origin) = (Some(pool.id.clone()), pool.origin.clone());
    o.origin.by = pool.label();
    tx.save(None, &o);
    driver::begin(tx, v, &o.id, plan);
    tx.audit(Some(&o), "created", Value::map([("for", pool.label().into())]));
    tx.keep(&o.id, CONTENT, &own);
    for k in &own {
        let space = e.space(&k.at).ok_or_else(|| changed("a namespace is missing"))?;
        environment::place_object(c, v, tx, &e, k, space, plan);
    }
    tx.put(e);
    Ok(())
}
/// What differs from the capture: public names, and nothing runs at a time of its own.
fn here(mut k: Kept, r: &Rules, env: &str) -> Kept {
    adapt(&k.kind, &k.name, &mut k.spec, r, env);
    k
}
fn adapt(kind: &str, name: &str, spec: &mut Value, r: &Rules, env: &str) {
    if kind == "Route" {
        let host = r.hosts.replace("{name}", name).replace("{env}", env);
        set(spec, "hosts", Value::List(vec![host.as_str().into()]));
    }
    if let ("Job", false, Value::Map(m)) = (kind, r.schedules, spec) {
        m.remove("schedule");
    }
}
/// The files of the target that was captured, as they would be in this environment, and the target of that one.
pub(crate) fn of_files(
    v: &View,
    path: &str,
    from: &Id,
    objects: crate::patch::Objects,
) -> Result<(Id, crate::patch::Objects), Fault> {
    let no = |t: String, fix: &str| Err(Fault::new("NotPatchable", t).fix(fix));
    let e = v.rows::<EnvRow>("").into_iter().find(|e| e.path == path && !e.kept);
    let e =
        e.ok_or_else(|| not_found(format!("there is no environment {path}")).fix("kermanich env list"))?;
    let gone = || not_found("its pool or its capture is gone".into());
    let pool = v.object(&e.pool).ok_or_else(gone)?;
    let capture = v.row::<CaptureRow>(e.capture.as_str()).ok_or_else(gone)?;
    let r = rules(v, &pool);
    if capture.target != *from {
        let fix = "name the folder of the target that was captured";
        return no(format!("these are not the files of {}, which {path} was made of", r.of), fix);
    }
    let mut out = crate::patch::Objects::new();
    for ((namespace, label), mut o) in objects {
        // The rest of the target, and what the capture has left out.
        if !crate::patch::within(&r.of, &namespace)
            || capture::is_left_out(&o.kind)
            || capture.without.contains(&label)
        {
            continue;
        }
        let at = namespace[r.of.len()..].trim_start_matches('/');
        if e.space(at).is_none() {
            return no(format!("{path} has no namespace {at}"), "make another capture");
        }
        adapt(&o.kind, &o.name, &mut o.spec, &r, &e.name);
        let to = if at.is_empty() { path.to_owned() } else { format!("{path}/{at}") };
        out.insert((to, label), o);
    }
    Ok((e.target().clone(), out))
}

/// Whom a row of ours concerns: the pool and the environment, and nobody else.
pub fn concerned(v: &View, table: &str, key: &str) -> Vec<Id> {
    match table {
        "environments" => v.row::<EnvRow>(key).into_iter().flat_map(|e| [e.pool, e.id]).collect(),
        _ => key.split('/').next().and_then(Id::parse).into_iter().collect(),
    }
}
/// Who needs this capture, for the one who wants to delete it.
pub fn needs(v: &View, capture: &Object) -> Option<String> {
    let names = |o: &&Object| {
        let r = rules(v, o);
        r.capture == capture.name && r.of == v.path(&capture.namespace)
    };
    if let Some(o) = v.of_kind(POOL).iter().find(names) {
        return Some(format!("the pool {} makes its environments from it", o.name));
    }
    let e = v.rows::<EnvRow>("").into_iter().find(|e| e.capture == capture.id)?;
    Some(format!("the environment {} was made from it", e.path))
}
/// A patch inside an environment: only of the one who has it, and only with things that go without a signature.
pub(crate) fn may_patch(
    v: &View,
    target: &Id,
    who: &str,
    before: &BTreeMap<crate::patch::Key, crate::patch::Raw>,
    after: &BTreeMap<crate::patch::Key, crate::patch::Raw>,
) -> Result<(), Fault> {
    let Some(e) = of_namespace(v, target).filter(|e| !e.kept) else { return Ok(()) };
    held(v, who, &e.path)?;
    if e.stage != EnvStage::Ready {
        return Err(Fault::new("NotReady", format!("{} is {}", e.path, words(e.stage))).fix("wait"));
    }
    let no = |label: &str, text: &str| {
        Err(Fault::new("NotInEnvironment", format!("{label}: {text}"))
            .fix("do it in the namespace that was captured, and make another capture"))
    };
    for ((_, label), r) in after.iter().filter(|(k, _)| !before.contains_key(*k)) {
        let text = |f: &str| r.spec.get(f).and_then(Value::as_text);
        match r.kind.as_str() {
            "Secret" if r.spec.get("source.generate").is_none() || text("onLoss") != Some("reissue") => {
                return no(label, "a secret here has to be generated, with `onLoss: reissue`");
            }
            "Volume" if volume::shared(&r.spec).is_some() || text("class").is_some_and(|c| c != "local") => {
                return no(label, "a volume here lies on a disk of the machine");
            }
            _ => {}
        }
    }
    Ok(())
}
fn words(s: EnvStage) -> &'static str {
    match s {
        EnvStage::Making => "being made",
        EnvStage::Ready => "ready",
        EnvStage::Unfit => "unfit",
        EnvStage::Leaving => "leaving",
        _ => "being reset",
    }
}

// ---- what people ask ----

fn view(v: &View, e: &EnvRow) -> EnvView {
    let patches = v.row::<SourceRow>(e.target().as_str()).map_or(0, |s| s.patches.len());
    let l = e.lease.as_ref();
    let disks = if e.kept { e.objects(v) } else { vec![] };
    let keeper = v.object(&e.id).filter(|_| e.kept).map(|o| o.origin.by).unwrap_or_default();
    EnvView {
        name: e.name.clone(),
        namespace: e.path.clone(),
        stage: format!("{:?}", e.stage),
        since: e.since,
        commit: e.commit.clone(),
        holder: l.map(|l| l.who.clone()).unwrap_or_default(),
        until: l.map_or(0, |l| l.until),
        patches: patches as u32,
        kept: e.kept,
        why: e.why.clone(),
        keeper,
        bytes: disks.iter().filter(|o| o.kind == "Volume").map(volume::bytes).sum(),
    }
}
/// Those that somebody keeps, and whose pool is gone. Nobody may forget them: they take room until somebody signs.
fn without_pool(v: &View) -> Vec<PoolView> {
    let mut each: BTreeMap<String, PoolView> = BTreeMap::new();
    for e in v.rows::<EnvRow>("").iter().filter(|e| e.kept && v.object(&e.pool).is_none()) {
        let namespace = v.object(&e.id).map(|o| v.path(&o.namespace)).unwrap_or_else(|| e.path.clone());
        let new = || PoolView {
            namespace: namespace.clone(),
            name: String::new(),
            of: String::new(),
            capture: String::new(),
            ready: 0,
            most: 0,
            environments: vec![],
            waiting: vec![],
            trouble: String::new(),
        };
        each.entry(namespace.clone()).or_insert_with(new).environments.push(view(v, e));
    }
    each.into_values().collect()
}
fn pool_view(v: &View, o: &Object, now: u64) -> PoolView {
    let r = rules(v, o);
    let mut all: Vec<EnvRow> = v.rows("");
    all.retain(|e| e.pool == o.id);
    all.sort_by_key(|e| e.began);
    let waits = waiting(v, &o.id, now).into_iter();
    PoolView {
        namespace: v.path(&o.namespace),
        name: o.name.clone(),
        of: r.of,
        capture: r.capture,
        ready: r.ready as u32,
        most: r.most as u32,
        environments: all.iter().map(|e| view(v, e)).collect(),
        waiting: waits.map(|t| WaitView { who: t.who, since: t.since }).collect(),
        trouble: o.condition("Ready").filter(|_| !o.is_ready()).map(says).unwrap_or_default(),
    }
}
/// With what to do, if there is anything.
fn says(c: &Condition) -> String {
    match c.fix.is_empty() || c.fix == driver::BY_ITSELF {
        true => c.text.clone(),
        false => format!("{}. To change that: {}", c.text, c.fix),
    }
}
/// Every pool that this person may see.
pub(crate) fn list(v: &View, rights: &Rights, namespace: Option<&str>, now: u64) -> Vec<PoolView> {
    let mut all: Vec<PoolView> = v.of_kind(POOL).iter().map(|o| pool_view(v, o, now)).collect();
    all.extend(without_pool(v));
    all.retain(|p| rights.may(Role::Viewer, &p.namespace));
    all.retain(|p| namespace.is_none_or(|n| crate::patch::within(n, &p.namespace)));
    all.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    all
}
/// Of the one who has it. Anybody else needs `operator`, and the log has it.
pub(crate) fn held(v: &View, who: &str, path: &str) -> Result<EnvRow, Fault> {
    let e = v.rows::<EnvRow>("").into_iter().find(|e| e.path == path);
    let e =
        e.ok_or_else(|| not_found(format!("there is no environment {path}")).fix("kermanich env list"))?;
    match &e.lease {
        // The role may have been taken away meanwhile.
        Some(l) if same(&l.who, who) => Rights::of(v, who).need(Role::Tester, path).map(|()| e),
        Some(l) => match Rights::of(v, who).need(Role::Operator, path) {
            Ok(()) => Ok(e),
            Err(f) => Err(Fault::new("NotYours", format!("{} has {path}, and {}", l.who, f.text))
                .fix("take one of your own: `kermanich env take`")),
        },
        None => {
            let why = if e.why.is_empty() { String::new() } else { format!(": {}", e.why) };
            Err(Fault::new("NotTaken", format!("nobody has {path}{why}")).fix("kermanich env take"))
        }
    }
}
/// What somebody asks for with `take`.
pub(crate) struct Wish<'a> {
    pub namespace: &'a str,
    pub pool: &'a str,
    pub request: &'a str,
    pub for_ms: u64,
}
impl Api {
    /// One that is ready, or a place in the row of those who wait. Asked again with the same `request` it answers the
    /// same, and that is how whoever waits says that they are still there.
    pub(crate) async fn take(&self, who: &str, w: Wish<'_>) -> Result<EnvReply, Fault> {
        mode::look(&self.c).await.needed()?;
        Rights::of(&self.db().view(), who).need(Role::Tester, w.namespace)?;
        let bad = |t: &str, fix: &str| Err(Fault::new("BadRequest", t.to_owned()).fix(fix));
        if w.request.is_empty() || w.request.len() > 100 || w.request.contains('/') {
            return bad("a request has a name of up to 100 letters without `/`", "give it one");
        }
        self.change(who, |v, tx| {
            let o = self.find(v, w.namespace, &format!("{POOL}/{}", w.pool))?;
            let r = rules(v, &o);
            let for_ms = if w.for_ms == 0 { LEASE_MS.min(r.longest) } else { w.for_ms };
            if for_ms > r.longest {
                let text = format!("nobody has one longer than {}", crate::why::duration(r.longest));
                return Err(Fault::new("TooLong", text).fix("take less, or change `longest` of the pool"));
            }
            let all = envs(v, &o.id);
            let mine = |e: &&EnvRow| e.is_of(who) && e.lease.as_ref().is_some_and(|l| l.request == w.request);
            if let Some(e) = all.iter().find(mine) {
                return Ok(EnvReply::Taken(Taken::Has(view(v, e))));
            }
            if o.state != State::Wanted {
                return Err(Fault::new("Leaving", format!("the pool {} is being deleted", w.pool)));
            }
            let row = v.row::<TakerRow>(&format!("{}/{}", o.id, w.request));
            if row.as_ref().is_some_and(|t| !same(&t.who, who)) {
                return bad("somebody else asks with this name", "take another name");
            }
            // Whoever was away for too long stands at the end again.
            let back = row.as_ref().filter(|t| tx.now.saturating_sub(t.asked) < GONE_MS);
            let me = TakerRow {
                rev: row.as_ref().map_or(0, |t| t.rev),
                pool: o.id.clone(),
                request: w.request.into(),
                who: who.into(),
                since: back.map_or(tx.now, |t| t.since),
                asked: tx.now,
            };
            let mut takers: Vec<TakerRow> = v.rows(&format!("{}/", o.id));
            takers.retain(|t| t.request != w.request && tx.now.saturating_sub(t.asked) < GONE_MS);
            takers.push(me.clone());
            let has = all.iter().filter_map(|e| Some(e.lease.as_ref()?.who.clone())).collect();
            let queue = in_turn(takers, has);
            let place = queue.iter().position(|t| t.request == w.request).unwrap_or(0);
            let capture = capture_of(v, &o, &r).map(|c| c.id);
            let free = |e: &&EnvRow| {
                let wanted = v.object(&e.id).is_some_and(|x| x.state == State::Wanted);
                let fits = e.stage == EnvStage::Ready && Some(&e.capture) == capture.as_ref();
                e.lease.is_none() && wanted && fits && environment::lost(v, e).is_empty()
            };
            // Those before me in the row get theirs with their next question.
            let Some(e) = all.iter().filter(free).nth(place) else {
                tx.put(me);
                crate::ci::stays(v, tx, who, None);
                return Ok(EnvReply::Taken(Taken::Waits {
                    before: place as u32,
                    pool: pool_view(v, &o, tx.now),
                }));
            };
            let until = tx.now + for_ms;
            let lease = Lease { who: who.into(), began: tx.now, until, request: w.request.into() };
            let e = EnvRow { lease: Some(lease), ..e.clone() };
            tx.audit(v.object(&e.id).as_ref(), "taken", Value::map([("until", Value::Int(until as i64))]));
            if row.is_some() {
                tx.drop_row(me);
            }
            tx.put(e.clone());
            crate::ci::stays(v, tx, who, Some(until));
            Ok(EnvReply::Taken(Taken::Has(view(v, &e))))
        })
        .await
    }
    pub(crate) async fn renew(&self, who: &str, path: &str, for_ms: u64) -> Result<EnvReply, Fault> {
        self.change(who, |v, tx| {
            let mut e = held(v, who, path)?;
            let pool = v.object(&e.pool).ok_or_else(|| not_found("its pool is gone".into()))?;
            let longest = rules(v, &pool).longest;
            if let Some(l) = &mut e.lease {
                let end = l.began + longest;
                if tx.now >= end {
                    return Err(Fault::new("TooLong", "its longest time is over").fix("take another one"));
                }
                let until = tx.now + if for_ms == 0 { LEASE_MS } else { for_ms };
                l.until = until.min(end).max(l.until);
                crate::ci::stays(v, tx, &l.who, Some(l.until));
            }
            tx.put(e.clone());
            Ok(EnvReply::Taken(Taken::Has(view(v, &e))))
        })
        .await
    }
    /// The value that programs in an environment get. A test needs it to sign in as they do.
    pub(crate) async fn show_secret(
        &self,
        who: &str,
        namespace: &str,
        label: &str,
        key: &str,
    ) -> Result<EnvReply, Fault> {
        mode::look(&self.c).await.needed()?;
        let v = self.db().view();
        let Some(e) = at(&v, namespace) else {
            let f = Fault::new("NotInEnvironment", "a value is shown only in an environment that you have");
            return Err(f.fix("take one: `kermanich env take`"));
        };
        // As for `exec`, which shows the same.
        if !held(&v, who, &e.path)?.is_of(who) {
            Rights::of(&v, who).need(Role::Owner, &e.path)?;
        }
        let o = self.find(&v, namespace, label)?;
        let version = courier::version(&o);
        if o.kind != "Secret" || version == 0 {
            return Err(not_found(format!("{label} is no secret with a value")));
        }
        self.change(who, |v, tx| {
            tx.audit(v.object(&o.id).as_ref(), "secret shown", Value::map([("key", key.into())]));
            Ok(())
        })
        .await?;
        let what = crate::builtin::secret::what(&o, version);
        let Reply::Values(all) = self.c.courier.ask(Request::Show { what }).await? else {
            return Err(Fault::new("Internal", "an odd answer of the courier"));
        };
        let has: Vec<&str> = all.iter().map(|k| k.0.as_str()).collect();
        let none = not_found(format!("{label} has no key {key}")).fix(format!("it has {}", has.join(", ")));
        let value = all.iter().find(|k| k.0 == key).map(|k| k.1.clone());
        value.map(EnvReply::Secret).ok_or(none)
    }
    /// Back into the pool, or for the same person as if it was just taken.
    pub(crate) async fn reset(&self, who: &str, path: &str, give: bool) -> Result<EnvReply, Fault> {
        self.change(who, |v, tx| {
            let mut e = held(v, who, path)?;
            tx.audit(v.object(&e.id).as_ref(), if give { "given back" } else { "reset" }, Value::Null);
            if give && let Some(l) = e.lease.take() {
                crate::ci::stays(v, tx, &l.who, None);
            }
            // While its disks are closed nothing in it can change, so the reset that runs takes everything away.
            if matches!(e.stage, EnvStage::Ready | EnvStage::Starting) {
                environment::reset(tx, e.clone());
                e.stage = EnvStage::Stopping;
            } else {
                tx.put(e.clone());
            }
            Ok(EnvReply::Taken(Taken::Has(view(v, &e))))
        })
        .await
    }
    /// Its disks become volumes as any others in the same moment, for the core at once and for each machine as soon as it
    /// hears of it. Until then it is the core that asks for a signature.
    pub(crate) async fn keep_env(&self, who: &str, path: &str, why: &str) -> Result<EnvReply, Fault> {
        // It takes room until somebody signs.
        Rights::of(&self.db().view(), who).need(Role::Operator, path)?;
        self.change(who, |v, tx| {
            let e = held(v, who, path)?;
            if e.stage != EnvStage::Ready {
                let text = format!("{path} is {}, and only one that is ready can be kept", words(e.stage));
                return Err(Fault::new("NotReady", text).fix("wait: `kermanich env list`"));
            }
            for o in e.objects(v).into_iter().filter(|o| o.kind == "Volume") {
                let Some(r) = v.row::<VolumeRow>(o.id.as_str()) else { continue };
                if !matches!(r.want, VolumeWant::Copy { .. }) || r.closed_for.is_some() {
                    let text = format!("{} is just changing", o.label());
                    return Err(Fault::new("NotReady", text).fix("wait, and ask again"));
                }
                let want = VolumeWant::Exists {
                    bytes: volume::bytes(&o),
                    filesystem: volume::filesystem(&o),
                    first: false,
                    key: r.key.clone(),
                    snapshots: volume::rule(&o),
                    take: 0,
                    from: None,
                    backup: None,
                    anew: None,
                };
                tx.put(VolumeRow { want, order: r.order + 1, copies: None, ..r });
            }
            let o = v.object(&e.id).ok_or_else(|| not_found("the environment is gone".into()))?;
            tx.audit(Some(&o), "kept", Value::map([("why", why.into())]));
            // From now on it is of a person, as a capture. While it named the target, the next commit there would have
            // ordered it away, because no file has it.
            let origin = Origin { by: who.into(), ..Origin::default() };
            tx.save(Some(&o), &Object { owner: None, origin, ..o.clone() });
            let e = EnvRow { kept: true, lease: None, why: why.into(), ..e };
            tx.put(e.clone());
            Ok(EnvReply::Taken(Taken::Has(view(v, &e))))
        })
        .await
    }
    /// Only one that somebody keeps. Each of its disks waits for a signature.
    pub(crate) async fn drop_env(&self, who: &str, path: &str) -> Result<String, Fault> {
        Rights::of(&self.db().view(), who).need(Role::Operator, path)?;
        self.change(who, |v, tx| {
            let e = v.rows::<EnvRow>("").into_iter().find(|e| e.path == path);
            let e = e.ok_or_else(|| not_found(format!("there is no environment {path}")))?;
            if !e.kept {
                return Err(Fault::new("InPool", format!("the pool takes care of {path}"))
                    .fix(format!("give it back: `kermanich env give {path}`")));
            }
            let o = v.object(&e.id).ok_or_else(|| not_found("the environment is gone".into()))?;
            driver::order_delete_alone(tx, v, &o, &format!("environment {}", o.id), false);
            Ok(format!("{path} goes. Its disks wait for a signature: `kermanich approve`"))
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn whoever_has_the_fewest_is_next() {
        let t = |who: &str, request: &str, since| TakerRow {
            rev: 0,
            pool: Id::from_parts(0, 1),
            request: request.into(),
            who: who.into(),
            since,
            asked: since,
        };
        // A build with many jobs came first, and a person comes later.
        let mut all: Vec<TakerRow> = (0..5).map(|n| t("ci", &format!("job-{n}"), n)).collect();
        all.push(t("ann", "a", 100));
        let turn = |has: &[&str]| -> Vec<String> {
            let has = has.iter().map(|h| (*h).to_owned()).collect();
            in_turn(all.clone(), has).into_iter().map(|t| t.request).collect()
        };
        // Jobs of one rule are one side, whatever they are called.
        let jobs = (0..3).map(|n| t(&format!("shop {n} (ci)"), &format!("job-{n}"), n));
        let mixed = in_turn(jobs.chain([t("ann", "a", 100)]).collect(), vec!["shop 7 (ci)".into()]);
        assert_eq!(mixed[0].request, "a");
        assert_eq!(turn(&[]), ["job-0", "a", "job-1", "job-2", "job-3", "job-4"]);
        assert_eq!(turn(&["ci"]), ["a", "job-0", "job-1", "job-2", "job-3", "job-4"]);
        // As many as the other: then whoever has waited longest.
        assert_eq!(turn(&["ann", "ann"])[..4], ["job-0", "job-1", "job-2", "a"]);
    }
}
