//! A cluster with members that crash, freeze, lose messages and come and go, under load.
use super::check::{Did, Event, Truth, check};
use super::disk::SimDisk;
use super::{Flaw, Machine, Runtime, all_seen, seen, with_seed};
use crate::disk::{Start, whole_of};
use crate::net::{Answer, Envelope, Wires};
use crate::raft::Place;
use crate::*;
use futures_util::future::BoxFuture;
use kermanich_proto::{tls::PublicKey, version::Program};
use openraft::AsyncRuntime;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::time::{Instant, sleep};

const DIR: &str = "/data";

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
    /// Only this member has it, for programs of two releases side by side.
    flaw: Option<Flaw>,
    /// Bits of a file have changed. It may refuse to start, and then it is replaced.
    rotten: Option<String>,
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
    /// Machines that were replaced, for new names and keys.
    round: AtomicU64,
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
    // Never all zeros: that stands for a member that had no key yet.
    key[0] = i as u8 + 1;
    Place { name: format!("m{i}-{round}"), address: i.to_string(), key: PublicKey(key) }
}

impl Cluster {
    pub fn new(machines: usize, flaw: Option<Flaw>) -> Arc<Cluster> {
        let truth = Arc::new(Mutex::new(Truth::default()));
        let options = Options {
            threads: false,
            flaw,
            truth: Some(truth.clone()),
            cache: 1 << 16,
            file_bytes: fastrand::u64(500..20_000),
            snapshot_records: fastrand::u64(15..400),
            keep_records: fastrand::u64(0..50),
            compare: [7, 25, 100][fastrand::usize(0..3)],
            state_every: Duration::from_millis(fastrand::u64(0..[10, 500, 5000][fastrand::usize(0..3)])),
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
            flaw: None,
            rotten: None,
        };
        let c = Arc::new(Cluster {
            slots: Mutex::new((0..machines).map(slot).collect()),
            net: Mutex::new(Net { loss: 0.0, twice: 0.0, slow: 0.0, cut: BTreeSet::new() }),
            truth,
            events: Mutex::default(),
            clock: AtomicU64::new(1),
            options,
            flaw,
            round: AtomicU64::new(1),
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
            s.machine.slow.store(fastrand::i64(-50..=50), Ordering::SeqCst);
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
                flaw: s.flaw.or(self.flaw),
                ..self.options.clone()
            };
            (s.machine.clone(), o)
        };
        let opened = machine.run(|| Runtime::spawn(async move { DiskStore::open(Path::new(DIR), o).await }));
        match tokio::time::timeout(Duration::from_secs(30), opened).await {
            Ok(Ok(Ok(store))) => {
                let mut s = self.slots.lock().unwrap();
                if s[i].rotten.take().is_some() {
                    seen("a start in spite of damage");
                }
                s[i].store = Some(store);
            }
            Ok(Ok(Err(e))) => {
                let (off, troubled, rotten) = {
                    let s = &self.slots.lock().unwrap()[i];
                    (s.disk.is_off(), s.disk.troubled(), s.rotten.clone())
                };
                if matches!(e, crate::OpenError::Damaged { .. }) && rotten.is_some() && !off {
                    super::trace(|| format!("{i} is damaged: {rotten:?}: {e}"));
                    seen("a damaged member that did not start");
                    let round = self.round.fetch_add(1, Ordering::SeqCst) as u8;
                    self.replace(i, round);
                    return;
                }
                assert!(off || troubled, "member {i} does not start ({rotten:?}): {e}");
                self.crash(i);
            }
            Ok(Err(_)) if self.slots.lock().unwrap()[i].disk.is_off() => self.crash(i),
            Ok(Err(e)) => std::panic::resume_unwind(e.into_panic()),
            Err(_) => panic!("member {i} hangs at the start"),
        }
    }
    /// The power of one machine fails.
    pub fn crash(&self, i: usize) {
        self.ends(i, SimDisk::power_cut);
    }
    /// Only the program ends, without any warning.
    pub fn kill(&self, i: usize) {
        self.ends(i, SimDisk::process_dies);
    }
    fn ends(&self, i: usize, how: impl Fn(&SimDisk) -> SimDisk) {
        let old = {
            let mut s = self.slots.lock().unwrap();
            let s = &mut s[i];
            s.machine.kill();
            s.disk = how(&s.disk);
            s.frozen = false;
            s.store.take()
        };
        drop(old);
    }
    /// The power fails, and some bits of one file have changed when it is back. Not in the last records: whether
    /// one of those was torn or damaged later cannot be told apart until something else shows that it was
    /// confirmed.
    fn rot(&self, i: usize) {
        self.crash(i);
        let mut all = self.slots.lock().unwrap();
        let s = &mut all[i];
        let dir = Path::new(DIR);
        let known = crate::state::Redb::open(&s.disk, &dir.join("state.redb"), 1 << 16);
        let known = known.map_or(0, |r| crate::state::State::revision(&r));
        let last =
            crate::files::numbered(&s.disk, &dir.join("log"), "seg").ok().and_then(|l| l.last().cloned());
        let old = last.as_ref().map_or(0, |(_, p)| {
            let b = crate::files::read(&s.disk, p).unwrap_or_default();
            let mut at = 0;
            while let Ok((r, n)) = crate::record::Record::decode(&b[at..]) {
                if r.number > known {
                    break;
                }
                at += n;
            }
            at
        });
        let limit = |p: &Path| if last.as_ref().is_some_and(|l| l.1 == p) { old } else { usize::MAX };
        s.rotten = s.disk.rot(limit).map(|p| p.display().to_string());
        super::trace(|| format!("rot {i} {:?}, known {known}", s.rotten));
        if s.rotten.is_some() {
            seen("bits that changed on a disk");
        }
    }
    /// Somebody puts a new machine with an empty disk in the place of this one.
    pub fn replace(&self, i: usize, round: u8) {
        let old = self.slots.lock().unwrap()[i].store.as_ref().map(DiskStore::id);
        self.crash(i);
        let mut s = self.slots.lock().unwrap();
        s[i].disk = SimDisk::new();
        s[i].rotten = None;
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
                let (off, troubled, stopped) = {
                    let s = self.slots.lock().unwrap();
                    let stopped = s[i].store.as_ref().and_then(|s| s.stopped().map(String::from));
                    (s[i].disk.is_off(), s[i].disk.troubled(), stopped)
                };
                if off {
                    self.crash(i);
                } else if let Some(why) = stopped {
                    assert!(
                        self.flaw.is_some() || troubled || why.contains("the machine is off"),
                        "member {i} stopped by itself: {why}"
                    );
                    seen("a member that stopped because of its disk");
                    // systemd starts the program again. The machine itself goes on.
                    if chance(0.7) { self.kill(i) } else { self.crash(i) }
                }
            }
            let Some((_, leader)) = self.leader() else { continue };
            // Taken out, although whoever asked for it got no answer. Only who leads for sure can tell.
            if matches!(tokio::time::timeout(Duration::from_secs(3), leader.confirmed()).await, Ok(Ok(_)))
                && leader.settled()
            {
                let members: BTreeSet<u64> = leader.members().iter().map(|m| m.id).collect();
                let out = |s: &Slot| !s.fresh && s.store.as_ref().is_some_and(|x| !members.contains(&x.id()));
                let out: Vec<usize> = {
                    let s = self.slots.lock().unwrap();
                    s.iter().enumerate().filter(|x| out(x.1)).map(|x| x.0).collect()
                };
                for i in out {
                    self.replace(i, self.round.fetch_add(1, Ordering::SeqCst) as u8);
                }
                // It was away while everybody it knew was replaced, and it trusts nobody else. A person sees it in
                // the list as silent, takes it out and lets it join again.
                let all = leader.members();
                let lost = |s: &DiskStore| {
                    let others = all.iter().filter(|m| m.id != s.id()).map(|m| m.place.key);
                    members.contains(&s.id()) && all.len() > 1 && s.strangers(&others.collect::<Vec<_>>())
                };
                if self.all_whole()
                    && self.spare()
                    && let Some((i, _)) = self.stores().into_iter().find(|(_, s)| lost(s))
                {
                    seen("a member whose friends had all been replaced");
                    self.replace(i, self.round.fetch_add(1, Ordering::SeqCst) as u8);
                }
            }
            let wanted: Vec<(usize, u64, Place)> = {
                let s = self.slots.lock().unwrap();
                let id = |s: &Slot| s.store.as_ref().map(|x| x.id());
                s.iter()
                    .enumerate()
                    .filter(|x| x.1.fresh)
                    .filter_map(|(i, s)| Some((i, id(s)?, s.place.clone())))
                    .collect()
            };
            // One that is away stands in the way of the others that go, so all of them go in one order.
            let old: Vec<u64> = {
                let same = |m: &MemberState| {
                    wanted.iter().any(|(_, id, p)| m.place.address == p.address && m.id != *id)
                };
                leader.members().into_iter().filter(same).map(|m| m.id).collect()
            };
            for (i, id, p) in wanted {
                // First the old one of the same machine goes, if a substitute lets it.
                let has_old = leader.members().iter().any(|m| m.place.address == p.address && m.id != id);
                let limit = Duration::from_secs(3);
                if has_old {
                    // Not possible as long as it would leave two or four.
                    let _ =
                        tokio::time::timeout(limit, leader.add_member(id, p.clone(), &Program::this())).await;
                    let _ = tokio::time::timeout(limit, leader.retire_members(&old)).await;
                } else if let Ok(Ok(())) =
                    tokio::time::timeout(limit, leader.add_member(id, p.clone(), &Program::this())).await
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
            let what = fastrand::u8(0..100);
            let did = if what < 15 {
                // Any member, whether it knows that it is behind or not.
                let mut s = self.stores();
                if s.is_empty() {
                    continue;
                }
                let (i, store) = s.swap_remove(fastrand::usize(0..s.len()));
                let v = store.snapshot();
                let look =
                    || std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| v.scan("t", "", None, 1000)));
                let Ok(saw) = look() else { continue };
                // The same view shows the same for ever, and a later one is never older.
                sleep(between(0, 300_000)).await;
                if let Ok(again) = look() {
                    assert!(saw == again, "a view of member {i} has changed");
                }
                let later = store.snapshot().revision();
                assert!(later >= v.revision(), "member {i} went back from {} to {later}", v.revision());
                Did::Look { view: v.revision(), saw }
            } else if what < 40 {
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
                // What an earlier leader had begun reaches the next one.
                let late = chance(0.2).then(|| self.leader()).flatten().map(|l| l.1);
                let got = late.unwrap_or(store).commit(batch.clone()).await;
                if let Ok(r) = got {
                    batch.writes.iter().for_each(|w| _ = seen.insert(w.key().key.clone(), r));
                }
                Did::Write { batch, got }
            };
            let end = self.now();
            self.events.lock().unwrap().push(Event { begin, end, did });
        }
    }
    /// Follows one member after another, and notes what it was told.
    async fn watcher(self: Arc<Self>, until: Instant) {
        while Instant::now() < until {
            sleep(between(100, 500_000)).await;
            let mut s = self.stores();
            if s.is_empty() {
                continue;
            }
            let (_, store) = s.swap_remove(fastrand::usize(0..s.len()));
            // From now, or from a moment ago out of the history.
            let mut from = store.snapshot().revision().saturating_sub([0, 0, 5, 60][fastrand::usize(0..4)]);
            let mut changes = match store.watch(from) {
                Ok(c) => c,
                Err(TooOld { oldest }) => {
                    from = oldest;
                    let Ok(c) = store.watch(from) else { continue };
                    c
                }
            };
            let begin = self.now();
            let (mut saw, mut complete) = (vec![], from);
            let end = Instant::now() + between(100_000, 12_000_000);
            while Instant::now() < end {
                // Whatever the member shows now has been told a moment later, as long as the line is open.
                let shown = store.snapshot().revision();
                match tokio::time::timeout(between(1_000, 400_000), async {
                    loop {
                        match changes.recv().await {
                            Some(c) => saw.push(c),
                            None => return,
                        }
                    }
                })
                .await
                {
                    Ok(()) => {
                        seen("a watcher that was cut off");
                        break;
                    }
                    Err(_) => complete = complete.max(shown),
                }
            }
            drop(store);
            let end = self.now();
            let did = Did::Watched { from, until: complete, saw };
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
        while Instant::now() < until {
            sleep(between(50_000, 2_500_000)).await;
            let i = fastrand::usize(0..n);
            let j = fastrand::usize(0..n);
            let what = fastrand::u8(0..20);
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
                9 if j < n / 2 + 1 => {
                    if let Some((_, l)) = self.leader() {
                        let to = self.slots.lock().unwrap()[i].place.name.clone();
                        // Sometimes nobody waits for the end.
                        let r = tokio::time::timeout(between(1_000, 9_000_000), l.hand_over_to(&to)).await;
                        seen(match r {
                            Ok(Ok(_)) => "the lead given to a certain member",
                            Ok(Err(_)) => "a certain member that did not get the lead",
                            Err(_) => "a hand-over that nobody waited for",
                        });
                    }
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
                11 if n > 2 && self.all_whole() && self.spare() => {
                    let round = self.round.fetch_add(1, Ordering::SeqCst) as u8;
                    self.replace(i, round);
                    seen("a machine replaced by an empty one");
                }
                12 => {
                    (0..n).for_each(|i| self.crash(i));
                }
                13 | 14 => self.kill(i),
                15 => {
                    let s = self.slots.lock().unwrap();
                    s[i].disk.fill_up();
                    seen("a disk without any room");
                }
                16 => {
                    let s = self.slots.lock().unwrap();
                    s[i].disk.fail_sync_after(fastrand::u32(0..60));
                }
                // Whoever has a damaged disk may have to be replaced, so one at a time here too.
                17 if n > 2 && self.all_whole() && self.spare() => {
                    self.rot(i);
                }
                18 if n == 5 && self.all_whole() => self.shrink(i, j).await,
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
    /// Two members leave in order, and come back later as new ones.
    async fn shrink(&self, i: usize, j: usize) {
        let Some((l, leader)) = self.leader() else { return };
        if i == j
            || i == l
            || j == l
            || !leader.settled()
            || leader.members().iter().filter(|m| m.voter).count() != 5
        {
            return;
        }
        let gone: Vec<u64> = {
            let s = self.slots.lock().unwrap();
            [i, j].iter().filter_map(|i| s[*i].store.as_ref().map(DiskStore::id)).collect()
        };
        let asked = tokio::time::timeout(Duration::from_secs(3), leader.retire_members(&gone)).await;
        if gone.len() == 2 && matches!(asked, Ok(Ok(()))) {
            seen("two of five members taken out");
            for i in [i, j] {
                self.replace(i, self.round.fetch_add(1, Ordering::SeqCst) as u8);
            }
        }
    }
    /// Nobody is waiting to be replaced, or may have to be.
    fn all_whole(&self) -> bool {
        self.slots.lock().unwrap().iter().all(|s| !s.fresh && s.rotten.is_none())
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
                let l = self.leader().map(|(i, _)| i);
                for (i, s) in &stores {
                    let list: Vec<_> = s.members().into_iter().map(|m| (m.id, m.voter, m.applied)).collect();
                    eprintln!("{i} {} at {}: {}, {list:?}", s.id(), s.snapshot().revision(), s.why_alone());
                }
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
    pub looks: usize,
    /// Changes that watchers were told.
    pub told: usize,
    pub conflicts: usize,
    pub seen: BTreeMap<&'static str, u64>,
    /// The same for the same seed.
    #[allow(dead_code, reason = "shown with Debug")]
    pub trace: u64,
}
pub fn run(seed: u64, machines: usize, seconds: u64, flaw: Option<Flaw>) -> Result<Report, String> {
    with_seed(seed, async move {
        let c = Cluster::new(machines, flaw);
        super::burn_after_installs();
        c.grow().await;
        let until = Instant::now() + Duration::from_secs(seconds);
        let work = async {
            let mut clients: Vec<_> = (0..4).map(|me| tokio::spawn(c.clone().client(me, until))).collect();
            clients.extend((0..2).map(|_| tokio::spawn(c.clone().watcher(until))));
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
            looks: count(|d| matches!(d, Did::Look { .. })),
            told: events
                .iter()
                .map(|e| if let Did::Watched { saw, .. } = &e.did { saw.len() } else { 0 })
                .sum(),
            conflicts: count(|d| matches!(d, Did::Write { got: Err(CommitError::Conflict { .. }), .. })),
            seen: all_seen(),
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

impl Report {
    fn add(&mut self, r: Report) {
        self.written += r.written;
        self.unclear += r.unclear;
        self.reads += r.reads;
        self.records += r.records;
        self.looks += r.looks;
        self.told += r.told;
        self.conflicts += r.conflicts;
        r.seen.into_iter().for_each(|(k, n)| *self.seen.entry(k).or_default() += n);
    }
}
/// Machines and seconds. Longer and shorter lives find different things.
fn life(seed: u64) -> (usize, u64) {
    ([5, 5, 5, 3, 1][seed as usize % 5], [30, 30, 30, 120, 10][(seed / 5) as usize % 5])
}

/// `SEED=1 SEEDS=10000 cargo test --release -p kermanich-store five_members`
#[test]
fn five_members_under_every_fault() {
    let (mut total, mut failed) = (Report::default(), vec![]);
    let all = seeds();
    for seed in all.clone() {
        if std::env::var_os("SHOW").is_some() {
            eprintln!("now {seed}");
        }
        let (machines, seconds) = life(seed);
        match report(seed, machines, seconds, None) {
            Ok(r) => total.add(r),
            Err(e) => {
                eprintln!("SEED={seed}: {e}");
                failed.push(seed);
            }
        }
    }
    eprintln!("{} seeds: {total:#?}", all.end - all.start);
    assert!(failed.is_empty(), "failed seeds: {failed:?}");
    assert!(total.written > 0 && total.reads > 0 && total.looks > 0 && total.told > 0);
}
/// Runs until something is wrong, or for `HOURS`. See `soak.sh`.
#[test]
#[ignore = "runs for hours"]
fn soak() {
    let hours: f64 = std::env::var("HOURS").ok().and_then(|s| s.parse().ok()).unwrap_or(0.01);
    let (first, since) = (seeds().start, std::time::Instant::now());
    let (mut total, mut said, mut stuck) = (Report::default(), since, 0);
    println!("soak: from SEED={first} for {hours} hours");
    for seed in first.. {
        let (machines, seconds) = life(seed);
        match report(seed, machines, seconds, None) {
            Ok(r) => total.add(r),
            // Slow is not wrong, so only the seed is noted. It needs somebody who looks too.
            Err(e) if e.starts_with("no common state after two minutes") => {
                println!("soak: STUCK at SEED={seed} with {machines} members for {seconds} s: {e}");
                stuck += 1;
            }
            Err(e) => {
                println!("soak: VIOLATION at SEED={seed} with {machines} members for {seconds} s: {e}");
                panic!("seed {seed}: {e}");
            }
        }
        if said.elapsed() > Duration::from_secs(600) || since.elapsed().as_secs_f64() > hours * 3600.0 {
            said = std::time::Instant::now();
            let s = since.elapsed().as_secs();
            println!("soak: {s} s, seeds {first} to {seed} are correct. {stuck} stuck: {total:?}");
        }
        if since.elapsed().as_secs_f64() > hours * 3600.0 {
            return println!("soak: done without a violation");
        }
    }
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
    // Without `tokio_unstable` a seed is not the same run each time. The rarest one needs some hundred.
    for seed in 1..5000 {
        if let Err(e) = report(seed, 3, 30, Some(flaw)) {
            eprintln!("{flaw:?} noticed with seed {seed}: {}", &e[..e.len().min(300)]);
            return;
        }
    }
    panic!("nobody noticed {flaw:?}");
}
macro_rules! planted {
    ($($name:ident: $flaw:ident),* $(,)?) => {
        $(#[test]
        fn $name() {
            notices(Flaw::$flaw);
        })*
    };
}
planted! {
    a_commit_before_the_majority_has_it_is_noticed: BeforeMajority,
    a_log_that_is_not_flushed_is_noticed: NoFlush,
    a_vote_in_memory_only_is_noticed: VoteInMemory,
    conditions_that_are_decided_early_are_noticed: EarlyConditions,
    a_batch_of_an_earlier_leader_is_noticed: AnyTerm,
    a_change_that_a_watcher_misses_is_noticed: WatchGap,
    a_watcher_that_goes_on_over_a_gap_is_noticed: WatchOverInstall,
    a_view_with_the_wrong_revision_is_noticed: ViewAhead,
    a_state_that_is_ahead_of_the_log_is_noticed: StateBeforeLog,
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
                        && l.add_member(id, p, &Program::this()).await.is_ok()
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

// ---- the lead goes to a certain member ----

/// Members that all vote and answer, and then `f`. Meanwhile never two lead.
fn at_peace<T, F: Future<Output = T>>(seed: u64, machines: usize, f: impl FnOnce(Arc<Cluster>) -> F) -> T {
    at_peace_with(seed, machines, None, f)
}
/// All of them have this flaw at first. A member that is started again without it has the new program.
fn at_peace_with<T, F: Future<Output = T>>(
    seed: u64,
    machines: usize,
    flaw: Option<Flaw>,
    f: impl FnOnce(Arc<Cluster>) -> F,
) -> T {
    with_seed(seed, async move {
        let c = Cluster::new(machines, None);
        c.slots.lock().unwrap().iter_mut().for_each(|s| s.flaw = flaw);
        c.grow().await;
        let work = async {
            while c.leader().is_none_or(|(_, l)| {
                let all = l.members();
                let votes = all.iter().filter(|m| m.voter).count();
                all.len() < machines
                    || (machines > 2 && votes < machines - (machines + 1) % 2)
                    || !l.settled()
            }) {
                sleep(Duration::from_millis(100)).await;
            }
            // Everybody has said something as a member.
            sleep(Duration::from_secs(3)).await;
            f(c.clone()).await
        };
        tokio::select! {
            biased;
            r = work => r,
            () = c.care() => unreachable!(),
            () = c.one_leader() => unreachable!(),
        }
    })
}
fn name(i: usize) -> String {
    place(i, 0).name
}
impl Cluster {
    async fn leads(&self) -> (usize, DiskStore) {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(l) = self.leader() {
                return l;
            }
            assert!(Instant::now() < end, "nobody leads for 20 s");
            sleep(Duration::from_millis(5)).await;
        }
    }
    async fn fill(&self, records: u32) {
        for n in 0..records {
            let key = Key::new("fill", n.to_string());
            let batch = Batch { writes: vec![Write::Put(key, vec![1])], ..Batch::default() };
            self.leads().await.1.commit(batch).await.unwrap();
        }
    }
    /// Nothing that the leader sends arrives there. What the member itself asks does.
    fn deaf(&self, leader: usize, member: usize) {
        self.net.lock().unwrap().cut.insert((leader, member));
    }
}
#[test]
fn the_lead_goes_where_it_is_told_in_every_direction() {
    for seed in 0..20 {
        let longest = at_peace(seed, 3, async |c: Arc<Cluster>| {
            let until = Instant::now() + Duration::from_secs(60);
            let clients: Vec<_> = (0..4).map(|me| tokio::spawn(c.clone().client(me, until))).collect();
            let (mut longest, mut at) = (Duration::ZERO, c.leads().await.0);
            for to in [0, 1, 2, 0, 2, 1, 0] {
                let l = c.leads().await.1;
                let since = Instant::now();
                let moved = l.hand_over_to(&name(to)).await;
                let now = c.leads().await.0;
                longest = longest.max(since.elapsed());
                assert_eq!((moved.unwrap(), now), (at != to, to));
                assert!(!c.leads().await.1.hand_over_to(&name(to)).await.unwrap(), "it leads already");
                at = to;
                sleep(between(0, 1_500_000)).await;
            }
            clients.iter().for_each(|c| c.abort());
            longest
        });
        assert!(longest < Duration::from_millis(300), "seed {seed}: nobody led for {longest:?}");
    }
}
#[test]
fn who_is_not_fit_does_not_get_the_lead() {
    for seed in 0..10 {
        at_peace(seed, 3, async |c: Arc<Cluster>| {
            let (l, leader) = c.leads().await;
            let term = leader.leading().borrow().me;
            let (far, near) = ((l + 1) % 3, (l + 2) % 3);
            let refused = async |to: &str, why: &str| {
                let looks = leader.may_lead(to).await.unwrap_err().to_string();
                let e = leader.hand_over_to(to).await.unwrap_err().to_string();
                assert!(e == looks && e.contains(why), "{to}: {e}, {looks}");
                assert_eq!(leader.leading().borrow().me, term, "nothing has changed");
            };
            refused("nobody", "there is no member nobody").await;
            c.deaf(l, far);
            c.fill(150).await;
            refused(&name(far), "records behind").await;
            // Now it does not hear and cannot be heard.
            c.net.lock().unwrap().cut.insert((far, l));
            sleep(Duration::from_secs(4)).await;
            refused(&name(far), "does not answer").await;
            c.crash(near);
            c.heal();
            sleep(Duration::from_secs(4)).await;
            assert_eq!(leader.leading().borrow().me, term);
            refused(&name(near), "does not answer").await;
            // The leader asks one that did not answer less and less often.
            let end = Instant::now() + Duration::from_secs(10);
            while leader.may_lead(&name(far)).await.is_err() {
                assert!(Instant::now() < end, "{}", leader.why_alone());
                sleep(Duration::from_millis(100)).await;
            }
            assert!(leader.hand_over_to(&name(far)).await.unwrap(), "two of three are enough");
        });
        // One that only learns.
        at_peace(seed, 2, async |c: Arc<Cluster>| {
            let leader = c.leads().await.1;
            let e = leader.hand_over_to(&name(1)).await.unwrap_err().to_string();
            assert!(e.contains("has no vote"), "{e}");
        });
    }
}
#[test]
fn a_member_that_is_cut_off_in_the_middle_leaves_the_lead_where_it_was() {
    for seed in 0..20 {
        at_peace(seed, 3, async |c: Arc<Cluster>| {
            let (l, leader) = c.leads().await;
            let term = leader.leading().borrow().me;
            let to = (l + 1) % 3;
            // It misses the last records, so nobody asks it to take over, and the same one goes on.
            c.deaf(l, to);
            c.fill(5).await;
            let since = Instant::now();
            let e = leader.hand_over_to(&name(to)).await.unwrap_err().to_string();
            assert!(e.contains("last records") && e.contains(&format!("{} leads as before", name(l))), "{e}");
            assert!(since.elapsed() < Duration::from_secs(2), "{:?}", since.elapsed());
            assert_eq!(leader.leading().borrow().me, term);
            c.heal();
            sleep(Duration::from_secs(4)).await;
            // It has everything, and the order itself is lost.
            c.deaf(l, to);
            let e = leader.hand_over_to(&name(to)).await.unwrap_err().to_string();
            let (now, _) = c.leads().await;
            assert!(e.contains("in time") && e.contains(&format!("{} leads", name(now))), "{e}, but {now}");
            c.heal();
            c.fill(5).await;
        });
    }
}
#[test]
fn either_of_the_two_dies_during_a_hand_over() {
    let mut ends = [0; 2];
    for seed in 0..60 {
        let moved = at_peace(seed, 3, async |c: Arc<Cluster>| {
            let (l, leader) = c.leads().await;
            let to = (l + 1) % 3;
            let dies = if seed % 2 == 0 { to } else { l };
            let its = name(to);
            let order = tokio::spawn(async move { leader.hand_over_to(&its).await });
            sleep(between(0, 40_000)).await;
            if seed % 4 < 2 {
                c.kill(dies)
            } else {
                c.crash(dies)
            }
            let r = tokio::time::timeout(Duration::from_secs(12), order).await;
            // The two that are left go on, whoever leads.
            let (now, _) = c.leads().await;
            assert_ne!(now, dies);
            c.fill(5).await;
            c.start(dies).await;
            sleep(Duration::from_secs(3)).await;
            c.fill(5).await;
            if dies == to {
                // The one that was asked lives, so whoever asked is told how it ended.
                match r.expect("it ends").unwrap() {
                    Ok(moved) => assert!(moved),
                    Err(e) => {
                        assert!(e.to_string().contains(&format!("{} leads", name(now))), "{e}, but {now}")
                    }
                }
            }
            now == to
        });
        ends[usize::from(moved)] += 1;
    }
    eprintln!("stayed or went elsewhere {}, moved {}", ends[0], ends[1]);
    assert!(ends[0] > 5 && ends[1] > 5, "both ends have to come up: {ends:?}");
}
#[test]
fn of_two_orders_at_once_one_wins_and_both_are_told() {
    for seed in 0..30 {
        at_peace(seed, 3, async |c: Arc<Cluster>| {
            let (l, leader) = c.leads().await;
            let (a, b) = ((l + 1) % 3, (l + 2) % 3);
            let late = async |to: String| {
                sleep(between(0, if seed % 3 == 0 { 1 } else { 60_000 })).await;
                leader.hand_over_to(&to).await
            };
            let r = tokio::join!(late(name(a)), late(name(b)));
            let (now, _) = c.leads().await;
            let (won, lost) = if now == a { (r.0, r.1) } else { (r.1, r.0) };
            assert!(now != l && won.unwrap(), "{now}");
            let e = lost.unwrap_err();
            assert!(matches!(&e, MemberError::NotLeader(Some(n)) if *n == name(now)), "{e}");
        });
        // Both want the same.
        at_peace(seed, 3, async |c: Arc<Cluster>| {
            let (l, leader) = c.leads().await;
            let to = name((l + 1) % 3);
            let r = tokio::join!(leader.hand_over_to(&to), leader.hand_over_to(&to));
            assert_eq!([r.0.unwrap(), r.1.unwrap()], [true, false]);
        });
    }
}
// ---- a leader without a vote ----
// Seen in the simulator: two of five are taken out, the lead moves to one of them in the middle, and it finishes the
// change that takes its own vote.

impl Cluster {
    /// The leader and one more lose their votes. Returns the leader.
    async fn takes_its_own_vote(&self) -> usize {
        let (l, leader) = self.leads().await;
        let ids: Vec<u64> = leader.members().iter().map(|m| m.id).filter(|id| *id != leader.id()).collect();
        leader.only_these_vote(ids[1..].iter().copied().collect()).await;
        l
    }
    /// Everybody votes, and so does the leader.
    async fn all_vote(&self, within: u64) {
        let end = Instant::now() + Duration::from_secs(within);
        loop {
            let (i, l) = self.leads().await;
            if l.members().iter().all(|m| m.voter) && l.settled() {
                return;
            }
            assert!(Instant::now() < end, "{i} leads, and not all vote: {}", l.why_alone());
            sleep(Duration::from_millis(50)).await;
        }
    }
    /// The longest time in which nobody led.
    async fn longest_gap(&self, longest: &std::cell::Cell<Duration>) {
        let mut last = Instant::now();
        loop {
            sleep(Duration::from_millis(1)).await;
            if self.leader().is_some() {
                last = Instant::now();
            }
            longest.set(longest.get().max(last.elapsed()));
        }
    }
}
#[test]
fn a_leader_that_lost_its_vote_gives_the_lead_away() {
    for seed in 0..20 {
        let gap = std::cell::Cell::new(Duration::ZERO);
        at_peace(seed, 5, async |c: Arc<Cluster>| {
            let until = Instant::now() + Duration::from_secs(20);
            let clients: Vec<_> = (0..4).map(|me| tokio::spawn(c.clone().client(me, until))).collect();
            let work = async {
                let l = c.takes_its_own_vote().await;
                assert_eq!(
                    c.leader().map(|x| (x.0, x.1.sets())),
                    Some((l, (1, false))),
                    "openraft lets it lead"
                );
                c.all_vote(10).await;
                assert_ne!(c.leads().await.0, l);
            };
            tokio::select! { () = work => {}, () = c.longest_gap(&gap) => {} }
            clients.iter().for_each(|c| c.abort());
            c.fill(5).await;
        });
        assert!(gap.get() < Duration::from_millis(300), "seed {seed}: nobody led for {:?}", gap.get());
    }
    // Without the repair it stays like this until a person does something.
    at_peace_with(1, 5, Some(Flaw::LeadsWithoutVote), async |c: Arc<Cluster>| {
        let l = c.takes_its_own_vote().await;
        sleep(Duration::from_secs(120)).await;
        let (now, leader) = c.leads().await;
        assert_eq!((now, leader.members().iter().filter(|m| m.voter).count()), (l, 3));
        // What a person can do about it: `kermanich member hand-over`.
        leader.hand_over().await.unwrap();
        c.all_vote(20).await;
    });
}
/// Who was the active OpenBao and is off now must not look like it for ever.
#[test]
fn what_a_member_said_of_its_openbao_does_not_outlive_it() {
    use kermanich_proto::{cluster::Beside, secrets::Standing};
    at_peace(1, 3, async |c: Arc<Cluster>| {
        let (l, leader) = c.leads().await;
        let other = (l + 1) % 3;
        let store = c.slots.lock().unwrap()[other].store.clone().unwrap();
        let says = Beside {
            now: Some(Standing { active: true, applied: 7, votes: vec![], led: true }),
            before: Some(5),
        };
        store.tell_beside(says.clone());
        let id = store.id();
        drop(store);
        let heard = || leader.members().into_iter().find(|m| m.id == id).unwrap();
        c.fill(5).await;
        sleep(Duration::from_secs(3)).await;
        assert_eq!(heard().beside, Some(says));
        c.kill(other);
        sleep(Duration::from_secs(6)).await;
        let m = heard();
        assert!(m.beside.is_none() && m.applied.is_some_and(|a| a.1 >= Duration::from_secs(5)), "{m:?}");
    });
}
/// A person takes two of five out. The lead goes to each of these two, at every moment of that.
#[test]
fn the_lead_moves_while_two_are_taken_out() {
    let mut at: BTreeMap<(usize, bool), u32> = BTreeMap::new();
    let (mut seed, mut without) = (0, 0);
    for second in [false, true] {
        // After about 16 ms two are out already. What this is about happens before that, but not each time.
        for wait in (0..60).map(|n| n % 20) {
            seed += 1;
            let (when, voteless) = at_peace(seed, 5, async |c: Arc<Cluster>| {
                let (l, leader) = c.leads().await;
                let two = [(l + 1) % 5, (l + 2) % 5];
                let ids = two.map(|i| c.slots.lock().unwrap()[i].store.as_ref().unwrap().id());
                let order = {
                    let leader = leader.clone();
                    tokio::spawn(async move { leader.retire_members(&ids).await })
                };
                sleep(Duration::from_millis(wait)).await;
                let when = leader.sets();
                let when = (when.0, leader.members().len() == 5);
                leader.push_to(ids[usize::from(second)]).await;
                let mut voteless = false;
                // It can also come with the next try, about a second later.
                for _ in 0..400 {
                    sleep(Duration::from_millis(5)).await;
                    voteless |= c.leader().is_some_and(|x| x.1.sets() == (1, false));
                }
                order.abort();
                // Whoever is out for good gets in again as a new one, and then all five vote.
                c.settle().await;
                c.all_vote(30).await;
                c.fill(5).await;
                (when, voteless)
            });
            *at.entry(when).or_default() += 1;
            without += u32::from(voteless);
        }
    }
    eprintln!(
        "sets of voters and still five members when the lead moved: {at:?}; {without} had a leader without a vote"
    );
    assert!(at.keys().any(|k| k.0 == 2) && at.keys().filter(|k| k.0 == 1).count() == 2, "every step: {at:?}");
    assert!(without > 0, "no run had what this is about");
}
#[test]
fn who_gets_the_lead_from_one_without_a_vote_dies() {
    let mut seen = 0;
    for seed in 0..60 {
        seen += at_peace(seed, 5, async |c: Arc<Cluster>| {
            let l = c.takes_its_own_vote().await;
            let leader = c.leads().await.1;
            // From now on it may ask the next one at any moment.
            let mut asked = leader.leading();
            let heir = loop {
                let heir = leader.next_leader();
                if tokio::time::timeout(Duration::from_millis(1), asked.wait_for(|l| l.me.is_none()))
                    .await
                    .is_ok()
                {
                    break heir.unwrap();
                }
            };
            sleep(between(0, 25_000)).await;
            let heir = c.stores().into_iter().find(|(_, s)| s.id() == heir).unwrap().0;
            let had = c.leader().map(|x| x.0) == Some(heir);
            if seed % 2 == 0 {
                c.kill(heir)
            } else {
                c.crash(heir)
            }
            let since = Instant::now();
            while c.leader().is_none() {
                sleep(Duration::from_millis(5)).await;
            }
            // No longer than after the death of any leader.
            assert!(since.elapsed() < Duration::from_secs(5), "seed {seed}: {:?}", since.elapsed());
            c.fill(5).await;
            c.start(heir).await;
            c.all_vote(40).await;
            assert!(c.leader().is_some_and(|x| x.1.sets().1), "{l} led without a vote");
            u32::from(!had)
        });
    }
    eprintln!("{seen} of 60 died before they led");
    assert!(seen > 10);
}
/// It has stood like this for a while, and now the machines get the new programs, one after the other.
#[test]
fn an_installation_in_that_state_comes_out_with_the_new_programs() {
    for seed in 0..15 {
        at_peace_with(seed, 5, Some(Flaw::LeadsWithoutVote), async |c: Arc<Cluster>| {
            let l = c.takes_its_own_vote().await;
            sleep(Duration::from_secs(60)).await;
            let stands = c.leads().await;
            assert_eq!((stands.0, stands.1.members().iter().filter(|m| m.voter).count()), (l, 3));
            drop(stands);
            // The one that leads is the first, one in the middle, or the last.
            let mut order: Vec<usize> = (0..5).filter(|i| *i != l).collect();
            order.insert([0, 2, 4][seed as usize % 3], l);
            for i in order {
                c.slots.lock().unwrap()[i].flaw = None;
                // In order, as systemd ends it, or not.
                if seed % 2 == 0
                    && let Some((now, s)) = c.leader()
                    && now == i
                {
                    let _ = tokio::time::timeout(Duration::from_secs(5), s.hand_over()).await;
                }
                c.kill(i);
                c.start(i).await;
                c.leads().await;
                sleep(Duration::from_secs(3)).await;
                c.fill(3).await;
            }
            c.all_vote(20).await;
        });
    }
}
#[test]
fn a_member_that_knows_nobody_any_more_is_replaced() {
    for seed in 0..5 {
        at_peace_with(seed, 5, Some(Flaw::RetiresBlindly), async |c: Arc<Cluster>| {
            let away = (c.leads().await.0 + 1) % 5;
            c.crash(away);
            for i in (0..5).filter(|i| *i != away) {
                c.replace(i, 100 + i as u8);
                c.start(i).await;
                let name = place(i, 100 + i as u8).name;
                let end = Instant::now() + Duration::from_secs(60);
                // Until the change is over: another machine less in the middle of it would take the majority.
                loop {
                    let l = c.leads().await.1;
                    let all = l.members();
                    if l.settled() && all.len() == 5 && all.iter().any(|m| m.place.name == name && m.voter) {
                        break;
                    }
                    assert!(Instant::now() < end, "{name} does not get in: {}", l.why_alone());
                    sleep(Duration::from_millis(200)).await;
                }
            }
            c.start(away).await;
            c.settle().await;
            // It is in as a new one first, and then the old one goes.
            let new = |l: &DiskStore| l.members().iter().all(|m| !m.place.name.ends_with("-0"));
            let end = Instant::now() + Duration::from_secs(20);
            while !new(&c.leads().await.1) {
                assert!(
                    Instant::now() < end,
                    "it came back as the old one: {}",
                    c.leads().await.1.why_alone()
                );
                sleep(Duration::from_millis(200)).await;
            }
        });
    }
}

// ---- a member that is away while others are exchanged ----

impl Cluster {
    /// One of three votes is away. A new machine joins meanwhile and is to take the place of another one.
    /// Gives the leader, who is away, the new one, and who is to go.
    async fn one_away(self: &Arc<Self>) -> (usize, usize, usize, usize) {
        let (l, leader) = self.leads().await;
        let votes = |i: &usize| {
            let id = self.slots.lock().unwrap()[*i].store.as_ref().unwrap().id();
            leader.members().iter().any(|m| m.id == id && m.voter)
        };
        let (others, listens): (Vec<usize>, Vec<usize>) = (0..4).filter(|i| *i != l).partition(votes);
        let (away, goes, new) = (others[0], others[1], listens[0]);
        self.crash(away);
        self.replace(new, 200);
        self.start(new).await;
        let name = place(new, 200).name;
        self.until(60, "the new machine has joined", |l| {
            let all = l.members();
            l.settled() && all.len() == 4 && all.iter().any(|m| m.place.name == name && m.applied.is_some())
        })
        .await;
        // It has everything, and could take a place.
        sleep(Duration::from_secs(3)).await;
        (l, away, new, goes)
    }
    async fn until(&self, within: u64, what: &str, is: impl Fn(&DiskStore) -> bool) {
        let end = Instant::now() + Duration::from_secs(within);
        while !is(&self.leads().await.1) {
            assert!(
                Instant::now() < end,
                "not after {within} s: {what}: {}",
                self.leads().await.1.why_alone()
            );
            sleep(Duration::from_millis(100)).await;
        }
    }
    fn id(&self, i: usize) -> u64 {
        self.slots.lock().unwrap()[i].store.as_ref().unwrap().id()
    }
}
fn all_of(s: &DiskStore) -> Vec<(String, crate::Entry)> {
    s.snapshot().scan("fill", "", None, usize::MAX)
}
/// What the release of 23 December 2026 allows. Two of three votes are there, and still nobody leads. A person ends
/// that without any loss, as in the docs ("Members are lost").
#[test]
fn two_that_do_not_know_each_other_and_the_way_out() {
    for seed in 0..15 {
        at_peace_with(seed, 4, Some(Flaw::RetiresBlindly), async |c: Arc<Cluster>| {
            c.fill(5).await;
            let (l, away, new, goes) = c.one_away().await;
            c.fill(20).await;
            let leader = c.leads().await.1;
            // The one that goes is there and well: somebody moves it to another machine.
            let known: Vec<u64> = c.stores().iter().map(|(_, s)| s.id()).collect();
            leader.retire_members(&[c.id(goes)]).await.unwrap();
            assert!(known.contains(&c.id(new)));
            c.fill(30).await;
            let (all, last) = (all_of(&leader), leader.snapshot().revision());
            drop(leader);
            c.crash(l);
            c.start(away).await;
            let end = Instant::now() + Duration::from_secs(120);
            while Instant::now() < end {
                assert!(c.leader().is_none(), "seed {seed}: so there is nothing to repair");
                sleep(Duration::from_millis(500)).await;
            }
            // `kermanich status` on both shows how far each is.
            let at = |i: usize| c.slots.lock().unwrap()[i].store.as_ref().unwrap().reaches();
            let says = c.slots.lock().unwrap()[new].store.as_ref().unwrap().unknown_to();
            assert_eq!(says, [name(away)], "what `kermanich status` and `doctor` tell");
            assert!(
                at(new) > at(away),
                "the one that knows most is easy to see: {:?} {:?}",
                at(new),
                at(away)
            );
            // All others are off for good, and it goes on alone.
            c.replace(away, 201);
            c.replace(l, 201);
            c.kill(new);
            let (disk, place) = {
                let s = &c.slots.lock().unwrap()[new];
                (s.disk.clone(), s.place.clone())
            };
            let o = Options { place, files: Arc::new(disk), ..c.options.clone() };
            let r = crate::recover(Path::new(DIR), &o).unwrap();
            assert!(r.last >= last, "seed {seed}: {r:?}, and {last} was confirmed");
            drop(o);
            c.start(new).await;
            assert_eq!(c.leads().await.0, new);
            assert_eq!(all_of(&c.leads().await.1), all, "seed {seed}: something that was confirmed is lost");
            // And three again.
            c.start(away).await;
            c.start(l).await;
            c.until(60, "three votes", |l| l.members().iter().filter(|m| m.voter).count() == 3).await;
            c.fill(5).await;
        });
    }
}
#[test]
fn nobody_goes_while_a_vote_is_away_that_has_not_got_the_newest_list() {
    let never = std::cell::Cell::new(0);
    for seed in 0..15 {
        at_peace(seed, 4, async |c: Arc<Cluster>| {
            let (mut l, away, new, mut goes) = c.one_away().await;
            if seed % 2 == 1 {
                // The one that leads now started after it went: `silent` in the list, and not `silent for`.
                c.kill(goes);
                c.start(goes).await;
                sleep(Duration::from_secs(4)).await;
                c.leads().await.1.hand_over().await.unwrap();
                sleep(Duration::from_secs(4)).await;
                assert_eq!(c.leads().await.0, goes);
                (l, goes) = (goes, l);
            }
            c.fill(5).await;
            let leader = c.leads().await.1;
            let (gone, missing) = (c.id(goes), name(away));
            let heard = leader.members().into_iter().find(|m| m.place.name == missing).unwrap().applied;
            assert!(heard.is_none_or(|a| a.1 > Duration::from_secs(3)));
            never.set(never.get() + u32::from(heard.is_none()));
            let e = leader.retire_members(&[gone]).await.unwrap_err().to_string();
            assert!(e.contains(&format!("{missing} votes and is silent")), "{e}");
            assert!(e.ends_with(&format!("kermanich member retire {missing}")), "{e}");
            assert_eq!(leader.members().iter().filter(|m| m.voter).count(), 3);
            if seed % 3 == 0 {
                // The one that is away may go: the new one takes its place.
                let id = leader.members().iter().find(|m| m.place.name == missing).unwrap().id;
                leader.retire_members(&[id]).await.unwrap();
                c.crash(l);
                assert_ne!(c.leads().await.0, l);
                c.fill(5).await;
                return;
            }
            // It comes back, and then the other one may go. After that any one may be lost.
            c.start(away).await;
            leader.retire_members(&[gone]).await.unwrap();
            let lost = [l, away, new][fastrand::usize(0..3)];
            c.crash(lost);
            sleep(Duration::from_secs(10)).await;
            assert_ne!(c.leads().await.0, lost);
            c.fill(5).await;
        });
    }
    assert!((1..15).contains(&never.get()), "both cases: {}", never.get());
}
/// Neither of them can be taken out alone, because the other one is away too.
#[test]
fn two_dead_of_five_go_in_one_order() {
    for seed in 0..15 {
        at_peace(seed, 5, async |c: Arc<Cluster>| {
            let (l, leader) = c.leads().await;
            let dead = [(l + 1) % 5, (l + 2) % 5];
            let ids = dead.map(|i| c.id(i));
            dead.iter().for_each(|i| c.crash(*i));
            sleep(Duration::from_secs(4)).await;
            // Nothing has changed since they went, so each of them has the newest list, but nobody hears them.
            let e = leader.retire_members(&ids[..1]).await.unwrap_err().to_string();
            assert!(e.contains("only 1, 3 or 5") || e.contains("kermanich member retire"), "{e}");
            if seed % 2 == 0 {
                // With one new machine, which waits for a second one then.
                c.replace(dead[0], 200);
                c.slots.lock().unwrap()[dead[0]].fresh = false;
                c.start(dead[0]).await;
                let new = place(dead[0], 200);
                leader.add_member(c.id(dead[0]), new, &Program::this()).await.unwrap();
                sleep(Duration::from_secs(4)).await;
                let e = leader.retire_members(&ids[..1]).await.unwrap_err().to_string();
                let both = dead.map(name).map(|n| format!(" {n}"));
                assert!(both.iter().all(|n| e.split("retire").last().unwrap().contains(n)), "{e}");
            }
            leader.retire_members(&ids).await.unwrap();
            let all = leader.members();
            assert_eq!(all.iter().filter(|m| m.voter).count(), 3, "{all:?}");
            assert!(all.iter().all(|m| !ids.contains(&m.id)));
            c.fill(5).await;
        });
    }
}
