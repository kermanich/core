//! A cluster with members that crash, freeze, lose messages and come and go, under load.
use super::check::{Did, Event, Truth, check};
use super::disk::SimDisk;
use super::{Machine, Runtime, with_seed};
use crate::disk::{Start, whole_of};
use crate::net::{Answer, Envelope, Wires};
use crate::raft::Place;
use crate::*;
use futures_util::future::BoxFuture;
use kermanich_proto::tls::PublicKey;
use openraft::AsyncRuntime;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::time::{Instant, sleep};

const DIR: &str = "/data";

/// Protections that a test switches off to show that their absence is noticed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flaw {
    /// The disk reports writes as flushed that are not.
    Lies,
    /// Reads do not ask a majority.
    StaleReads,
    /// A member with an empty disk comes back under its old number.
    OldIdentity,
}

struct Slot {
    place: Place,
    machine: Arc<Machine>,
    disk: SimDisk,
    store: Option<DiskStore>,
    frozen: bool,
    /// Since when it runs without a break. Nobody can know at once that they were frozen.
    since: Instant,
    /// Its disk was emptied, and it waits to be added.
    fresh: bool,
    /// The number that it takes again with an empty disk, wrongly.
    old_id: Option<u64>,
    differs: Option<u64>,
}
struct Net {
    loss: f64,
    twice: f64,
    slow: f64,
    /// Nothing arrives in this direction.
    cut: BTreeSet<(usize, usize)>,
}
pub struct Cluster {
    slots: Mutex<Vec<Slot>>,
    net: Mutex<Net>,
    truth: Arc<Mutex<Truth>>,
    events: Mutex<Vec<Event>>,
    clock: AtomicU64,
    options: Options,
    flaw: Option<Flaw>,
}
/// The network as one member sees it.
struct Wired {
    cluster: std::sync::Weak<Cluster>,
    me: usize,
}
fn chance(p: f64) -> bool {
    fastrand::f64() < p
}
fn between(a: u64, b: u64) -> Duration {
    Duration::from_micros(fastrand::u64(a..b))
}
impl Wires for Wired {
    fn ask<'a>(&'a self, to: &'a Place, what: Envelope) -> BoxFuture<'a, io::Result<Answer>> {
        let (cluster, me, to) = (self.cluster.clone(), self.me, to.address.clone());
        Box::pin(async move {
            let Some(c) = cluster.upgrade() else { return std::future::pending().await };
            let to: usize = to.parse().map_err(io::Error::other)?;
            let pass = |from, to| {
                let n = c.net.lock().unwrap();
                !n.cut.contains(&(from, to)) && !chance(n.loss)
            };
            let delay = || {
                let slow = c.net.lock().unwrap().slow;
                if chance(slow) { between(5_000, 900_000) } else { between(50, 3_000) }
            };
            let (there, d, twice) = (pass(me, to), delay(), chance(c.net.lock().unwrap().twice));
            super::trace(|| format!("{me}->{to} {there} {d:?} {:?}", what.ask));
            sleep(d).await;
            if !there {
                return std::future::pending().await;
            }
            let (machine, store, key) = {
                let s = c.slots.lock().unwrap();
                let Some(store) = s[to].store.clone() else {
                    return Err(io::ErrorKind::ConnectionRefused.into());
                };
                (s[to].machine.clone(), store, s[me].place.key)
            };
            let (tx, rx) = tokio::sync::oneshot::channel();
            machine.run(|| {
                if twice {
                    let (store, what, d) = (store.clone(), what.clone(), delay());
                    Runtime::spawn(async move {
                        sleep(d).await;
                        store.answer(&key, what).await;
                    });
                }
                Runtime::spawn(async move {
                    let _ = tx.send(store.answer(&key, what).await);
                })
            });
            let Ok(a) = rx.await else { return std::future::pending().await };
            super::trace(|| format!("{me}<-{to} {a:?}"));
            let (back, d) = (pass(to, me), delay());
            sleep(d).await;
            if !back {
                return std::future::pending().await;
            }
            Ok(a)
        })
    }
}

fn place(i: usize, round: u8) -> Place {
    let mut key = [round; 32];
    key[0] = i as u8;
    Place { name: format!("m{i}-{round}"), address: i.to_string(), key: PublicKey(key) }
}

impl Cluster {
    pub fn new(machines: usize, flaw: Option<Flaw>) -> Arc<Cluster> {
        let truth = Arc::new(Mutex::new(Truth::default()));
        let options = Options {
            threads: false,
            truth: Some(truth.clone()),
            cache: 1 << 16,
            file_bytes: fastrand::u64(500..20_000),
            snapshot_records: fastrand::u64(15..400),
            keep_records: fastrand::u64(0..50),
            compare: [7, 25, 100][fastrand::usize(0..3)],
            state_every: Duration::from_millis(fastrand::u64(100..5000)),
            commit_wait: Duration::from_secs(2),
            check_every: Duration::from_secs(20),
            ..Options::default()
        };
        let slot = |i| Slot {
            place: place(i, 0),
            machine: Arc::default(),
            disk: SimDisk::new(),
            store: None,
            frozen: false,
            since: Instant::now(),
            fresh: i > 0,
            old_id: None,
            differs: None,
        };
        let c = Arc::new(Cluster {
            slots: Mutex::new((0..machines).map(slot).collect()),
            net: Mutex::new(Net { loss: 0.0, twice: 0.0, slow: 0.0, cut: BTreeSet::new() }),
            truth,
            events: Mutex::default(),
            clock: AtomicU64::new(1),
            options,
            flaw,
        });
        if flaw == Some(Flaw::Lies) {
            c.slots.lock().unwrap().iter().for_each(|s| s.disk.lie());
        }
        c
    }
    pub fn now(&self) -> u64 {
        self.clock.fetch_add(1, Ordering::SeqCst)
    }
    pub async fn start(self: &Arc<Self>, i: usize) {
        let (machine, o) = {
            let mut s = self.slots.lock().unwrap();
            let friends = s.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, s)| s.place.key).collect();
            let s = &mut s[i];
            if s.store.is_some() {
                return;
            }
            s.machine = Arc::default();
            s.frozen = false;
            let disk = s.disk.clone();
            let free = disk.clone();
            let o = Options {
                start: if i == 0 && !s.fresh && s.old_id.is_none() {
                    Start::Alone
                } else {
                    Start::Join { friends }
                },
                place: s.place.clone(),
                wires: Some(Arc::new(Wired { cluster: Arc::downgrade(self), me: i })),
                free: Arc::new(move |p| crate::files::Files::free(&free, p)),
                files: Arc::new(disk),
                differs: s.differs,
                old_id: s.old_id,
                ..self.options.clone()
            };
            (s.machine.clone(), o)
        };
        let opened = machine.run(|| Runtime::spawn(async move { DiskStore::open(Path::new(DIR), o).await }));
        match tokio::time::timeout(Duration::from_secs(30), opened).await {
            Ok(Ok(Ok(store))) => self.slots.lock().unwrap()[i].store = Some(store),
            Ok(Ok(Err(e))) => {
                if !self.slots.lock().unwrap()[i].disk.is_off() {
                    panic!("member {i} does not start: {e}");
                }
                self.crash(i);
            }
            Ok(Err(_)) if self.slots.lock().unwrap()[i].disk.is_off() => self.crash(i),
            Ok(Err(e)) => std::panic::resume_unwind(e.into_panic()),
            Err(_) => panic!("member {i} hangs at the start"),
        }
    }
    /// The power of one machine fails.
    pub fn crash(&self, i: usize) {
        let old = {
            let mut s = self.slots.lock().unwrap();
            let s = &mut s[i];
            s.machine.kill();
            s.disk = s.disk.power_cut();
            s.frozen = false;
            s.store.take()
        };
        drop(old);
    }
    /// Somebody puts a new machine with an empty disk in the place of this one.
    pub fn replace(&self, i: usize, round: u8) {
        let old = self.slots.lock().unwrap()[i].store.as_ref().map(DiskStore::id);
        self.crash(i);
        let mut s = self.slots.lock().unwrap();
        s[i].disk = SimDisk::new();
        if self.flaw == Some(Flaw::OldIdentity) {
            s[i].old_id = old.or(s[i].old_id);
            return;
        }
        s[i].place = place(i, round);
        s[i].fresh = true;
    }
    fn stores(&self) -> Vec<(usize, DiskStore)> {
        let s = self.slots.lock().unwrap();
        let on = |(i, s): (usize, &Slot)| (!s.frozen).then(|| s.store.clone().map(|x| (i, x))).flatten();
        s.iter().enumerate().filter_map(on).collect()
    }
    pub fn leader(&self) -> Option<(usize, DiskStore)> {
        self.stores().into_iter().find(|(_, s)| s.leading().borrow().me.is_some())
    }
    /// What a machine that looks after others would do: restart what fell over, add who is fresh.
    async fn care(self: &Arc<Self>) {
        loop {
            sleep(Duration::from_millis(200)).await;
            let n = self.slots.lock().unwrap().len();
            for i in 0..n {
                let (off, stopped) = {
                    let s = self.slots.lock().unwrap();
                    let stopped = s[i].store.as_ref().and_then(|s| s.stopped().map(String::from));
                    (s[i].disk.is_off(), stopped)
                };
                if off {
                    self.crash(i);
                } else if let Some(why) = stopped {
                    assert!(
                        self.flaw.is_some() || why.contains("the machine is off"),
                        "member {i} stopped by itself: {why}"
                    );
                    self.crash(i);
                }
            }
            let Some((_, leader)) = self.leader() else { continue };
            let wanted: Vec<(usize, u64, Place)> = {
                let s = self.slots.lock().unwrap();
                let id = |s: &Slot| s.store.as_ref().map(|x| x.id());
                s.iter()
                    .enumerate()
                    .filter(|x| x.1.fresh)
                    .filter_map(|(i, s)| Some((i, id(s)?, s.place.clone())))
                    .collect()
            };
            for (i, id, p) in wanted {
                // First the old one of the same machine goes, if a substitute lets it.
                let old = leader.members().into_iter().find(|m| m.place.address == p.address && m.id != id);
                let limit = Duration::from_secs(3);
                if let Some(old) = old {
                    // Not possible as long as it would leave two or four.
                    let _ = tokio::time::timeout(limit, leader.add_member(id, p.clone())).await;
                    let _ = tokio::time::timeout(limit, leader.retire_members(&[old.id])).await;
                } else if let Ok(Ok(())) = tokio::time::timeout(limit, leader.add_member(id, p.clone())).await
                    && leader.members().iter().any(|m| m.id == id)
                {
                    self.slots.lock().unwrap()[i].fresh = false;
                }
            }
        }
    }
    async fn client(self: Arc<Self>, me: u64, until: Instant) {
        let mut n = 0;
        // Revisions that this client saw last, for conditions.
        let mut seen: BTreeMap<String, u64> = BTreeMap::new();
        while Instant::now() < until {
            sleep(between(100, 200_000)).await;
            let target = match chance(0.8) {
                true => self.leader(),
                false => {
                    let mut s = self.stores();
                    (!s.is_empty()).then(|| s.swap_remove(fastrand::usize(0..s.len())))
                }
            };
            let Some((_, store)) = target else { continue };
            let begin = self.now();
            let did = if chance(0.35) {
                let view = match self.flaw {
                    Some(Flaw::StaleReads) => Ok(store.snapshot()),
                    _ => store.confirmed().await,
                };
                let Ok(v) = view else { continue };
                // Reading from a machine that has just lost its power ends the program there.
                let look = std::panic::AssertUnwindSafe(|| v.scan("t", "", None, 1000));
                let Ok(saw) = std::panic::catch_unwind(look) else { continue };
                seen = saw.iter().map(|(k, e)| (k.clone(), e.revision)).collect();
                Did::Read { view: v.revision(), saw }
            } else {
                let mut batch = Batch::default();
                for k in BTreeSet::from([fastrand::u8(0..6), fastrand::u8(0..6)]) {
                    let key = Key::new("t", k.to_string());
                    if chance(0.5) {
                        batch.conditions.push(match seen.get(&key.key) {
                            Some(r) => Condition::Is(key.clone(), *r),
                            None => Condition::Absent(key.clone()),
                        });
                    }
                    n += 1;
                    let mut v = format!("{me}-{n}-").into_bytes();
                    v.resize(v.len() + fastrand::usize(0..300), b'x');
                    batch.writes.push(Write::Put(key, v));
                }
                if chance(0.1) {
                    batch.writes.push(Write::Delete(Key::new("t", "9")));
                }
                if chance(0.3) {
                    batch.term = store.leading().borrow().me;
                    sleep(between(0, 400_000)).await;
                }
                let got = store.commit(batch.clone()).await;
                if let Ok(r) = got {
                    batch.writes.iter().for_each(|w| _ = seen.insert(w.key().key.clone(), r));
                }
                Did::Write { batch, got }
            };
            let end = self.now();
            self.events.lock().unwrap().push(Event { begin, end, did });
        }
    }
    /// Two members must never both believe that they lead.
    async fn one_leader(&self) {
        let mut last = 0;
        let awake = |i: usize| self.slots.lock().unwrap()[i].since.elapsed() > Duration::from_millis(300);
        loop {
            sleep(Duration::from_millis(20)).await;
            let me = |(i, s): (usize, DiskStore)| s.leading().borrow().me.map(|t| (i, t));
            let all: Vec<_> = self.stores().into_iter().filter(|s| awake(s.0)).filter_map(me).collect();
            super::trace(|| format!("leads {all:?}"));
            assert!(all.len() < 2, "members and terms that lead at the same time: {all:?}");
            if let Some((i, t)) = all.first() {
                assert!(*t >= last, "member {i} leads in term {t} after term {last}");
                last = *t;
            }
        }
    }
    /// Everything that can go wrong, one after another and at once.
    async fn trouble(self: &Arc<Self>, until: Instant) {
        let n = self.slots.lock().unwrap().len();
        let mut round = 0;
        while Instant::now() < until {
            sleep(between(50_000, 2_500_000)).await;
            let i = fastrand::usize(0..n);
            let j = fastrand::usize(0..n);
            let what = fastrand::u8(0..15);
            super::trace(|| format!("trouble {what} {i} {j}"));
            match what {
                0 | 1 => self.crash(i),
                2 | 3 => {
                    let s = self.slots.lock().unwrap();
                    s[i].disk.burn_after(fastrand::u32(0..200));
                }
                4 => _ = self.net.lock().unwrap().cut.insert((i, j)),
                5 => {
                    let mut net = self.net.lock().unwrap();
                    (0..n).for_each(|j| net.cut.extend([(i, j), (j, i)]));
                }
                6 => {
                    let side = fastrand::u32(0..1 << n);
                    let mut net = self.net.lock().unwrap();
                    let on = |x: usize| side >> x & 1;
                    for (a, b) in (0..n).flat_map(|a| (0..n).map(move |b| (a, b))) {
                        if on(a) != on(b) {
                            net.cut.insert((a, b));
                        }
                    }
                }
                7 => {
                    let mut net = self.net.lock().unwrap();
                    (net.loss, net.twice, net.slow) = (
                        fastrand::f64() * 0.3,
                        fastrand::f64() * 0.2,
                        fastrand::f64() * fastrand::f64() * 0.5,
                    );
                }
                8 => {
                    let mut s = self.slots.lock().unwrap();
                    s[i].frozen = true;
                    s[i].machine.freeze(true);
                }
                9 => {
                    if let Some((_, l)) = self.leader() {
                        let _ = tokio::time::timeout(Duration::from_secs(1), l.hand_over()).await;
                    }
                }
                10 => {
                    let s = self.slots.lock().unwrap();
                    s[i].disk.set_free([0.5, 0.08, 0.02][fastrand::usize(0..3)]);
                }
                // Never a second one before the first has been replaced.
                11 if n > 2 && self.slots.lock().unwrap().iter().all(|s| !s.fresh) && self.spare() => {
                    round += 1;
                    self.replace(i, round);
                }
                12 => {
                    (0..n).for_each(|i| self.crash(i));
                }
                _ => self.heal(),
            }
            if chance(0.5) {
                for i in 0..n {
                    if chance(0.7) {
                        self.start(i).await;
                    }
                }
            }
        }
    }
    /// One voter may be lost for good.
    fn spare(&self) -> bool {
        self.leader().is_some_and(|(_, l)| l.settled() && l.members().iter().filter(|m| m.voter).count() > 2)
    }
    fn heal(&self) {
        {
            let mut net = self.net.lock().unwrap();
            (net.loss, net.twice, net.slow) = (0.0, 0.0, 0.0);
            net.cut.clear();
        }
        let mut s = self.slots.lock().unwrap();
        for s in s.iter_mut() {
            s.disk.set_free(0.5);
            s.disk.mend();
            s.machine.freeze(false);
            if std::mem::take(&mut s.frozen) {
                s.since = Instant::now();
            }
        }
    }
    /// Without trouble everybody gets to the same content.
    async fn settle(self: &Arc<Self>) {
        let end = Instant::now() + Duration::from_secs(120);
        loop {
            self.heal();
            let n = self.slots.lock().unwrap().len();
            for i in 0..n {
                self.start(i).await;
            }
            sleep(Duration::from_secs(1)).await;
            let stores = self.stores();
            let applied: BTreeSet<u64> = stores.iter().map(|(_, s)| s.snapshot().revision()).collect();
            if stores.len() == n && applied.len() == 1 && self.leader().is_some() {
                let voters = self.leader().unwrap().1.members().iter().filter(|m| m.voter).count();
                if voters == n {
                    break;
                }
            }
            if Instant::now() > end {
                for (i, s) in &stores {
                    super::trace(|| format!("{i} {} {}", s.id(), s.why_alone()));
                }
                let l = self.leader().map(|(i, _)| i);
                panic!("no common state after two minutes: applied {applied:?}, leader {l:?}");
            }
        }
        let sums: BTreeSet<u128> = self.stores().iter().map(|(_, s)| whole_of(s)).collect();
        let odd = |s: &DiskStore| (s.id(), s.snapshot().get("odd", "x").map(|e| e.revision));
        let odd: Vec<_> = self.stores().iter().map(|(_, s)| odd(s)).collect();
        assert_eq!(sums.len(), 1, "members with the same records have different content: {odd:?}");
    }
    async fn grow(self: &Arc<Self>) {
        let n = self.slots.lock().unwrap().len();
        for i in 0..n {
            self.start(i).await;
        }
    }
}

#[derive(Debug, Default)]
pub struct Report {
    pub written: usize,
    pub unclear: usize,
    pub reads: usize,
    pub records: u64,
    /// The same for the same seed.
    #[allow(dead_code, reason = "shown with Debug")]
    pub trace: u64,
}
pub fn run(seed: u64, machines: usize, seconds: u64, flaw: Option<Flaw>) -> Result<Report, String> {
    with_seed(seed, async move {
        let c = Cluster::new(machines, flaw);
        c.grow().await;
        let until = Instant::now() + Duration::from_secs(seconds);
        let work = async {
            let clients: Vec<_> = (0..4).map(|me| tokio::spawn(c.clone().client(me, until))).collect();
            if fastrand::bool() {
                sleep(Duration::from_secs(8)).await;
            }
            c.trouble(until).await;
            c.settle().await;
            for x in clients {
                x.await.map_err(|e| format!("a client failed: {e}"))?;
            }
            Ok::<(), String>(())
        };
        tokio::select! {
            biased;
            r = work => r?,
            () = c.care() => {}
            () = c.one_leader() => {}
        }
        // One last look, and everything that was ever confirmed is in it.
        let (begin, v) = loop {
            let begin = c.now();
            match c.leader() {
                Some((_, l)) => match l.confirmed().await {
                    Ok(v) => break (begin, v),
                    Err(_) => sleep(Duration::from_millis(100)).await,
                },
                None => sleep(Duration::from_millis(100)).await,
            }
        };
        let did = Did::Read { view: v.revision(), saw: v.scan("t", "", None, 1000) };
        let mut events = std::mem::take(&mut *c.events.lock().unwrap());
        events.push(Event { begin, end: c.now(), did });
        let truth = c.truth.lock().unwrap();
        check(&truth, &events)?;
        let count = |f: fn(&Did) -> bool| events.iter().filter(|e| f(&e.did)).count();
        Ok(Report {
            written: count(|d| matches!(d, Did::Write { got: Ok(_), .. })),
            unclear: count(|d| matches!(d, Did::Write { got: Err(CommitError::Unclear(_)), .. })),
            reads: count(|d| matches!(d, Did::Read { .. })),
            records: truth.last(),
            trace: fastrand::u64(..) ^ c.now(),
        })
    })
}

fn seeds() -> std::ops::Range<u64> {
    let n = |k: &str, d| std::env::var(k).ok().and_then(|s| s.parse().ok()).unwrap_or(d);
    let first = n("SEED", 1);
    first..first + n("SEEDS", 20)
}
fn report(seed: u64, machines: usize, seconds: u64, flaw: Option<Flaw>) -> Result<Report, String> {
    if std::env::var_os("RUST_LOG").is_some() {
        let filter = tracing_subscriber::EnvFilter::from_default_env();
        let _ = tracing_subscriber::fmt().with_env_filter(filter).without_time().with_ansi(false).try_init();
    }
    let r = std::panic::catch_unwind(|| run(seed, machines, seconds, flaw));
    r.unwrap_or_else(|e| {
        let text = e.downcast_ref::<String>().cloned();
        Err(text.or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or("a panic".into()))
    })
}

/// `SEED=1 SEEDS=10000 cargo test --release -p kermanich-store five_members`
#[test]
fn five_members_under_every_fault() {
    let (mut total, mut failed) = (Report::default(), vec![]);
    let all = seeds();
    for seed in all.clone() {
        let machines = [5, 5, 5, 3, 1][seed as usize % 5];
        if std::env::var_os("SHOW").is_some() {
            eprintln!("now {seed}");
        }
        match report(seed, machines, 30, None) {
            Ok(r) => {
                total.written += r.written;
                total.unclear += r.unclear;
                total.reads += r.reads;
                total.records += r.records;
            }
            Err(e) => {
                eprintln!("SEED={seed}: {e}");
                failed.push(seed);
            }
        }
    }
    eprintln!("{} seeds: {total:?}", all.end - all.start);
    assert!(failed.is_empty(), "failed seeds: {failed:?}");
    assert!(total.written > 0 && total.reads > 0);
}
#[cfg(tokio_unstable)]
#[test]
fn a_seed_does_the_same_again() {
    for seed in 1..4 {
        let (a, b) = (report(seed, 5, 20, None).unwrap(), report(seed, 5, 20, None).unwrap());
        assert_eq!(format!("{a:?}"), format!("{b:?}"), "seed {seed}");
    }
}
fn notices(flaw: Flaw) {
    for seed in 1..300 {
        if let Err(e) = report(seed, 3, 30, Some(flaw)) {
            eprintln!("{flaw:?} noticed with seed {seed}: {}", &e[..e.len().min(300)]);
            return;
        }
    }
    panic!("nobody noticed {flaw:?}");
}
#[test]
fn a_disk_that_lies_is_noticed() {
    notices(Flaw::Lies);
}
#[test]
fn a_vote_without_a_memory_is_noticed() {
    notices(Flaw::OldIdentity);
}
/// One member writes something that the others do not. It finds out by itself, stops, builds its state again and is equal.
#[test]
fn a_member_that_differs_is_found_and_heals() {
    let mut noticed = 0;
    for seed in 1..20 {
        noticed += with_seed(seed, async {
            let c = Cluster::new(3, None);
            // Not the first one, which fills the others.
            let i = fastrand::usize(1..3);
            c.slots.lock().unwrap()[i].differs = Some(fastrand::u64(40..150));
            c.grow().await;
            let until = Instant::now() + Duration::from_secs(30);
            let clients: Vec<_> = (0..4).map(|me| tokio::spawn(c.clone().client(me, until))).collect();
            let stopped = async {
                loop {
                    sleep(Duration::from_millis(200)).await;
                    let s = c.slots.lock().unwrap();
                    if let Some(why) = s[i].store.as_ref().and_then(|s| s.stopped()) {
                        assert!(why.contains("the content differs"), "{why}");
                        break true;
                    }
                    if Instant::now() >= until {
                        break false;
                    }
                    let others = s.iter().enumerate().filter(|x| x.0 != i).filter_map(|x| x.1.store.as_ref());
                    others.for_each(|s| assert_eq!(s.stopped(), None));
                }
            };
            let added = async {
                // Only to take the others in.
                c.slots.lock().unwrap()[1].fresh = true;
                c.slots.lock().unwrap()[2].fresh = true;
                let mut left = 2;
                while left > 0 {
                    sleep(Duration::from_millis(200)).await;
                    let Some((_, l)) = c.leader() else { continue };
                    let next = {
                        let s = c.slots.lock().unwrap();
                        s[3 - left].store.as_ref().map(|x| (x.id(), s[3 - left].place.clone()))
                    };
                    if let Some((id, p)) = next
                        && l.add_member(id, p).await.is_ok()
                    {
                        c.slots.lock().unwrap()[3 - left].fresh = false;
                        left -= 1;
                    }
                }
                std::future::pending::<()>().await
            };
            eprintln!("seed {seed}: member {i}");
            let stopped = tokio::select! { x = stopped => x, () = added => false };
            c.slots.lock().unwrap()[i].differs = None;
            c.crash(i);
            c.settle().await;
            clients.iter().for_each(|c| c.abort());
            u32::from(stopped)
        });
    }
    eprintln!("{noticed} of 19 were noticed");
    assert_eq!(noticed, 19);
}
#[test]
fn reads_without_a_majority_are_noticed() {
    notices(Flaw::StaleReads);
}
