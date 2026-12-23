//! Objects in a hostile cloud, a core that is killed again and again, and a judge who compares
//! what the cloud really holds with what the core believes.
use super::*;
use crate::{
    db::{Intent, OpKind, OpRow, StrayRow},
    world::sleep_ms,
};
use kermanich_model::{Answer, Object, State};
use kermanich_sim::{Claim, Cloud, Damage, Faults};
use kermanich_store::{Change, Entry, Table};
use std::{fmt::Write as _, sync::atomic::AtomicUsize};

const KINDS: [&str; 3] = ["Database", "Shelf", "Network"];
const CHANGES_UNTIL: u64 = 3_000_000;
const CALM_FROM: u64 = 4_000_000;
const END: u64 = 12_000_000;

/// What people want, in files: name to kind and fields.
type Wish = BTreeMap<String, (&'static str, BTreeMap<&'static str, String>)>;
fn files(w: &Wish) -> Tree {
    let mut all = String::new();
    for (name, (kind, fields)) in w {
        let _ = write!(all, "---\nkind: {kind}\nname: {name}\nspec:");
        if fields.is_empty() {
            all += " {}\n";
        } else {
            all += "\n";
            fields.iter().for_each(|(k, v)| all += &format!("  {k}: {v}\n"));
        }
    }
    let target = format!("target: {TARGET}\ninstallation: e2e\nnamespace: /sim\n");
    Tree::from([("t/target.yaml".into(), target.into()), ("t/all.yaml".into(), all.into())])
}

#[derive(Debug, Default)]
struct Sum {
    objects: usize,
    crashes: usize,
    calls: usize,
    waiting: usize,
    orphans: usize,
    duplicates: usize,
    unordered: usize,
    lost: usize,
    unsettled: usize,
    /// Where to look first: the seed and what happened.
    first: Vec<(u64, String)>,
}
impl Sum {
    fn damage(&self) -> usize {
        self.orphans + self.duplicates + self.unordered + self.lost + self.unsettled
    }
    fn join(&mut self, o: Sum) {
        for (a, b) in [
            (&mut self.objects, o.objects),
            (&mut self.crashes, o.crashes),
            (&mut self.calls, o.calls),
            (&mut self.waiting, o.waiting),
            (&mut self.orphans, o.orphans),
            (&mut self.duplicates, o.duplicates),
            (&mut self.unordered, o.unordered),
            (&mut self.lost, o.lost),
            (&mut self.unsettled, o.unsettled),
        ] {
            *a += b;
        }
        self.first.extend(o.first);
    }
}

/// Applies files, also across crashes. Whoever removes something knows what that means.
async fn apply(core: &Mutex<Option<Arc<Core>>>, cloud: &Cloud, w: &Wish) {
    loop {
        let c = core.lock().unwrap().clone();
        if let Some(c) = c {
            let space = c.db.view().namespace_at("/sim");
            for o in space.map(|n| c.db.view().in_namespace(&n.id)).unwrap_or_default() {
                if !w.contains_key(&o.name) {
                    cloud.order_delete(&o.id);
                }
            }
            let tree = files(w);
            match tokio::time::timeout(Duration::from_secs(120), c.apply(&tree, "t")).await {
                Ok(Ok(_)) => return,
                Ok(Err(e)) => panic!("{e:?}"),
                Err(_) => {}
            }
        }
        sleep_ms(1000).await;
    }
}
use std::time::Duration;

/// Looks at what waits, and permits only what was really wanted.
async fn person(c: &Core, cloud: &Cloud, replaced: &Mutex<BTreeSet<Id>>) {
    let v = c.db.view();
    for op in v.rows::<OpRow>("") {
        let Some(o) = v.object(&op.object) else { continue };
        let r = match &op.kind {
            OpKind::Permit { at: None } => {
                let handle = op.step.strip_prefix("delete ").unwrap_or_default();
                if op.plan.starts_with("stray ")
                    || o.state == State::Wanted && replaced.lock().unwrap().contains(&o.id)
                {
                    cloud.order_delete_of(handle);
                } else if o.state != State::Retiring && v.work(&o.id).waits.is_none() {
                    continue;
                }
                cloud.permit_loss(&o.id);
                let _ = tokio::time::timeout(Duration::from_secs(5), c.approve(&op.id)).await;
                continue;
            }
            OpKind::Question { answer: None, code, .. } => {
                let mine = || {
                    cloud.things().into_iter().filter(|t| t.dead.is_none() && t.cause.as_ref() == Some(&o.id))
                };
                let handle = v.work(&o.id).handle;
                let choice = match code.as_str() {
                    "Missing" => {
                        cloud.permit_loss(&o.id);
                        "recreate"
                    }
                    "UnknownResult" => {
                        mine().filter(|t| Some(&t.handle) != handle.as_ref()).for_each(|t| {
                            cloud.stranger_deletes(&t.handle);
                        });
                        "nothing-is-there"
                    }
                    "Duplicate" => {
                        let all: Vec<_> = mine().filter(|t| Some(&t.handle) != handle.as_ref()).collect();
                        cloud.permit_loss(&o.id);
                        all.iter().rev().skip(1).for_each(|t| {
                            cloud.stranger_deletes(&t.handle);
                        });
                        "look-again"
                    }
                    x => panic!("nobody expected the question {x} about {}", o.label()),
                };
                Request::Answer { question: op.id, choice: choice.into() }
            }
            _ => continue,
        };
        let _ = tokio::time::timeout(Duration::from_secs(5), c.ask(r)).await;
    }
}

async fn people(
    core: Arc<Mutex<Option<Arc<Core>>>>,
    cloud: Cloud,
    replaced: Arc<Mutex<BTreeSet<Id>>>,
    seed: u64,
    n: usize,
) {
    let mut dice = fastrand::Rng::with_seed(seed ^ 0xbeef);
    let mut w: Wish = (0..n).map(|i| (format!("x{i}"), (KINDS[i % 3], BTreeMap::new()))).collect();
    apply(&core, &cloud, &w).await;
    let mut times: Vec<u64> = (0..n * 2).map(|_| dice.u64(0..CHANGES_UNTIL)).collect();
    times.sort_unstable();
    let mut sizes = BTreeMap::new();
    for at in times {
        sleep_ms(at.saturating_sub(cloud.now())).await;
        let i = dice.usize(..n);
        let name = format!("x{i}");
        let known = core.lock().unwrap().as_ref().and_then(|c| {
            let v = c.db.view();
            let o = v.named(&target_id(), &format!("{}/{name}", KINDS[i % 3]))?;
            Some((v.work(&o.id).handle, o.id))
        });
        let what = dice.u64(..100);
        let Some((kind, fields)) = w.get_mut(&name) else {
            // Wanted again, maybe before it is gone. Then it is still the same one, and may not be smaller.
            let fields = sizes.get(&name).map(|s: &String| BTreeMap::from([("size", s.clone())]));
            w.insert(name, (KINDS[i % 3], fields.unwrap_or_default()));
            apply(&core, &cloud, &w).await;
            continue;
        };
        match (*kind, what) {
            (_, 0..10) => {
                known.and_then(|k| k.0).map(|h| cloud.stranger_deletes(&h));
                continue;
            }
            (_, 10..35) => drop(w.remove(&name)),
            ("Database", 35..60) => {
                if let Some((_, id)) = known {
                    // Who replaces a database agrees to an empty one. Deleting the old one is asked later.
                    cloud.permit_loss(&id);
                    replaced.lock().unwrap().insert(id);
                    fields.insert("engine", format!("e{at}"));
                }
            }
            ("Database", _) => {
                // Later is larger: the plan refuses a smaller one.
                let size = format!("{}", 11 + at / 1000);
                fields.insert("size", size.clone());
                sizes.insert(name.clone(), size);
                fields.insert("password", "not-a-real-one".into());
            }
            ("Shelf", x) => drop(fields.insert("public", (x < 70).to_string())),
            _ => drop(fields.insert("label", format!("l{at}"))),
        }
        apply(&core, &cloud, &w).await;
    }
}

fn world(off: &[Protection], faults: Faults, seed: u64, n: usize, crash: bool) -> Sum {
    let off = off.to_vec();
    paused(async move {
        let cloud = Cloud::new(seed, faults);
        let mut m = Machine::new(seed);
        m.off = off;
        m.engines = vec![("sim", Arc::new(cloud.clone()))];
        let core: Arc<Mutex<Option<Arc<Core>>>> = Arc::default();
        let replaced = Arc::new(Mutex::default());
        let mut tasks = JoinSet::new();
        tasks.spawn(people(core.clone(), cloud.clone(), replaced.clone(), seed, n));
        let mut dice = fastrand::Rng::with_seed(seed ^ 0xdead);
        let mut sum = Sum::default();
        while cloud.now() < END {
            let calm = cloud.now() >= CALM_FROM;
            if calm {
                cloud.set_faults(Faults { lag: true, ..Faults::NONE });
            }
            let fuse = if crash && !calm { dice.i64(1..25) } else { i64::MAX };
            let c = Arc::new(m.start(fuse, dice.bool()));
            *core.lock().unwrap() = Some(c.clone());
            while !c.fuse.blown.load(Relaxed) && cloud.now() < END {
                sleep_ms(dice.u64(1..20_000)).await;
                person(&c, &cloud, &replaced).await;
                if !calm && cloud.now() >= CALM_FROM {
                    break;
                }
            }
            *core.lock().unwrap() = None;
            sum.crashes += usize::from(c.fuse.blown.load(Relaxed));
            drop(c);
            sleep_ms(dice.u64(1..5_000)).await;
        }
        // People who fell over change nothing any more, and then this world shows little.
        assert!(tasks.try_join_next().expect("people still wait").is_ok(), "people failed in world {seed}");
        let c = m.run();
        let v = c.db.view();
        if std::env::var("SEED").is_ok() {
            let of = |id: &Option<Id>| id.as_ref().and_then(|i| v.object(i)).map(|o| o.spec);
            v.audit().iter().for_each(|a| println!("{} {} {} {:?}", a.at - START, a.label, a.what, a.detail));
            cloud.log().iter().for_each(|e| println!("cloud {e:?} {:?}", of(&Some(e.by.clone())).is_some()));
            cloud.things().iter().for_each(|t| println!("{t:?}"));
        }
        let mut claims = vec![];
        for o in v.all_objects() {
            let work = v.work(&o.id);
            let parked = v.operations(&o.id).iter().any(|o| {
                matches!(o.kind, OpKind::Permit { at: None } | OpKind::Question { answer: None, .. })
            }) || work.failed.is_some()
                || !v.rows::<StrayRow>(&format!("{}/", o.id)).is_empty();
            sum.waiting += usize::from(parked);
            let ready = o.condition("Ready").is_some_and(|c| c.answer == Answer::Yes);
            if !parked && (!ready || v.row::<Intent>(o.id.as_str()).is_some()) {
                sum.unsettled += 1;
                sum.first.push((seed, format!("{}: {:?} {:?}", o.label(), o.state, o.conditions)));
            }
            claims.push(Claim {
                object: o.id.clone(),
                wanted: (o.state == State::Wanted).then(|| o.spec.clone()),
                handles: work.handle.into_iter().collect(),
                parked,
            });
        }
        sum.objects = v.audit().iter().filter(|a| a.what == "created").count();
        sum.calls = cloud.log().len();
        for d in cloud.judge(&claims) {
            *match &d {
                Damage::Orphan { .. } => &mut sum.orphans,
                Damage::Duplicate { .. } => &mut sum.duplicates,
                Damage::DeleteWithoutOrder { .. } => &mut sum.unordered,
                Damage::DataLost { .. } => &mut sum.lost,
                Damage::Unsettled { .. } => &mut sum.unsettled,
            } += 1;
            sum.first.push((seed, format!("{d:?}")));
        }
        sum
    })
}
fn many(off: &[Protection], faults: Faults, worlds: u64, n: usize) -> Sum {
    let threads = std::thread::available_parallelism().map_or(4, |x| x.get() as u64);
    let mut all = Sum::default();
    std::thread::scope(|s| {
        let work: Vec<_> = (0..threads)
            .map(|t| {
                s.spawn(move || {
                    let mut sum = Sum::default();
                    (t..worlds)
                        .step_by(threads as usize)
                        .for_each(|w| sum.join(world(off, faults, w + 1, n, true)));
                    sum
                })
            })
            .collect();
        work.into_iter().for_each(|h| all.join(h.join().unwrap()));
    });
    all.first.sort();
    all.first.truncate(12);
    all
}

/// Counts the pictures of the store that somebody holds.
struct Counted {
    store: MemoryStore,
    held: Arc<AtomicUsize>,
    most: Arc<AtomicUsize>,
}
struct Held(Arc<dyn Snapshot>, Arc<AtomicUsize>);
impl Drop for Held {
    fn drop(&mut self) {
        self.1.fetch_sub(1, Relaxed);
    }
}
impl Snapshot for Held {
    fn revision(&self) -> u64 {
        self.0.revision()
    }
    fn get(&self, t: Table, k: &str) -> Option<Entry> {
        self.0.get(t, k)
    }
    fn scan(&self, t: Table, p: &str, after: Option<&str>, limit: usize) -> Vec<(String, Entry)> {
        self.0.scan(t, p, after, limit)
    }
}
impl Store for Counted {
    fn commit(&self, b: Batch) -> Commit<'_> {
        self.store.commit(b)
    }
    fn snapshot(&self) -> Arc<dyn Snapshot> {
        self.most.fetch_max(self.held.fetch_add(1, Relaxed) + 1, Relaxed);
        Arc::new(Held(self.store.snapshot(), self.held.clone()))
    }
    fn watch(&self, from: u64) -> Result<mpsc::Receiver<Change>, TooOld> {
        self.store.watch(from)
    }
}
/// An old picture keeps everything that was replaced since. One per waiting object is too much.
#[test]
fn a_thousand_waiting_calls_hold_no_pictures_of_the_store() {
    paused(async {
        let cloud = Cloud::new(1, Faults::NONE);
        let mut m = Machine::new(1);
        m.engines = vec![("sim", Arc::new(cloud.clone()))];
        let (held, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let store = Counted { store: m.store.clone(), held: held.clone(), most: most.clone() };
        m.disk = Some(Arc::new(store));
        let c = m.run();
        let w: Wish = (0..1000).map(|i| (format!("x{i}"), ("Shelf", BTreeMap::new()))).collect();
        c.apply(&files(&w), "t").await.unwrap();
        let (mut open, mut peak) = (0, 0);
        while !c.db.view().all_objects().iter().all(Object::is_ready) {
            open = open.max(c.db.view().all_objects().iter().filter(|o| !o.is_ready()).count());
            peak = peak.max(held.load(Relaxed));
            sleep_ms(100).await;
        }
        assert!(open > 900, "only {open} waited at once, so this shows nothing");
        println!("{open} waited, {peak} pictures held, {} for a moment", most.load(Relaxed));
        assert!(peak < 50, "{peak} pictures were held");
    });
}

#[test]
fn one_world() {
    let seed = std::env::var("SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1);
    let s = world(&[], Faults { very_late: 0.0, ..Faults::HOSTILE }, seed, 9, true);
    println!("{s:?}");
    assert_eq!(s.damage(), 0, "{s:?}");
}
#[test]
fn a_thousand_hostile_worlds_without_damage() {
    let worlds = std::env::var("WORLDS").ok().and_then(|s| s.parse().ok()).unwrap_or(1000);
    // Every promise of the cloud about its own time limits holds here.
    let faults = Faults { very_late: 0.0, ..Faults::HOSTILE };
    let s = many(&[], faults, worlds, 9);
    println!("{s:?}");
    assert_eq!(s.damage(), 0, "{s:?}");
    assert!(s.waiting < s.objects / 50, "waiting must not hide everything: {s:?}");
    assert!(s.crashes as u64 > worlds * 3, "{s:?}");
}

/// Nothing is there only for show: without it, the judge finds damage.
#[test]
fn every_missing_protection_is_found() {
    use Protection::*;
    type Bad = fn(&Sum) -> bool;
    // This cloud now and then breaks its own time limits. Only the sweep helps against that.
    let late = Faults { very_late: 0.03, ..Faults::HOSTILE };
    let good = Faults { very_late: 0.0, ..Faults::HOSTILE };
    let cases: [(&[Protection], Faults, Bad); 8] = [
        (&[Intent, Sweep], good, |s| s.orphans > 0 && s.duplicates > 0),
        (&[SameToken, Sweep], good, |s| s.duplicates > 0),
        (&[SettleTime, Sweep], good, |s| s.orphans > 0),
        (&[ConfirmMissing], good, |s| s.duplicates > 0),
        (&[AskForData], good, |s| s.lost > 0),
        (&[AskUnknown], good, |s| s.duplicates > 0),
        (&[Sweep], late, |s| s.orphans > 0),
        (&[Gate], good, |s| s.unordered > 0),
    ];
    for (off, faults, found) in cases {
        let s = many(off, faults, 150, 9);
        println!("without {off:?}: {s:?}");
        assert!(found(&s), "nothing found without {off:?}: {s:?}");
    }
}

/// Dies at write 1, 2, 3 … of the same history, just before and just after it. Then everything
/// settles, and one more look writes nothing.
#[test]
fn killed_at_every_write() {
    let history = |fuse: i64, after: bool| {
        paused(async move {
            let cloud = Cloud::new(7, Faults { lag: true, ..Faults::NONE });
            let mut m = Machine::new(7);
            m.engines = vec![("sim", Arc::new(cloud.clone()))];
            let all = |engine: &str| -> Wish {
                let one = |k| (k, BTreeMap::new());
                let db = ("Database", BTreeMap::from([("engine", engine.to_owned())]));
                BTreeMap::from([("a".into(), db), ("b".into(), one("Shelf")), ("c".into(), one("Network"))])
            };
            let mut few = all("two");
            few.remove("b");
            let replaced: Mutex<BTreeSet<Id>> = Mutex::default();
            let mut c = Arc::new(m.start(fuse, after));
            let mut died = false;
            for w in [all("one"), all("two"), few] {
                if let Some(o) = c.db.view().of_kind("Database").first() {
                    cloud.permit_loss(&o.id);
                    replaced.lock().unwrap().insert(o.id.clone());
                }
                let mut applied = false;
                for _ in 0..60 {
                    if !applied {
                        let now = Mutex::new(Some(c.clone()));
                        let done =
                            tokio::time::timeout(Duration::from_secs(20), apply(&now, &cloud, &w)).await;
                        applied = done.is_ok();
                    }
                    sleep_ms(10_000).await;
                    let _ =
                        tokio::time::timeout(Duration::from_secs(20), person(&c, &cloud, &replaced)).await;
                    if c.fuse.blown.load(Relaxed) {
                        c = Arc::new(m.run());
                        died = true;
                    }
                }
            }
            let v = c.db.view();
            let claims: Vec<Claim> = v
                .all_objects()
                .into_iter()
                .map(|o| Claim {
                    handles: v.work(&o.id).handle.into_iter().collect(),
                    object: o.id,
                    wanted: Some(o.spec),
                    parked: false,
                })
                .collect();
            assert_eq!(claims.len(), 2, "died at {fuse}, {after}");
            assert_eq!(cloud.judge(&claims), [], "died at {fuse}, {after}");
            assert!(c.settled().await, "died at {fuse}, {after}");
            let before = v.revision();
            drop(c);
            let c = Arc::new(m.run());
            let plan = c
                .apply(
                    &files(&{
                        let mut w = all("two");
                        w.remove("b");
                        w
                    }),
                    "t",
                )
                .await
                .unwrap();
            assert_eq!(plan.lines, []);
            sleep_ms(3_600_000).await;
            assert_eq!(c.db.view().revision(), before, "an hour without changes writes nothing");
            died
        })
    };
    let mut deaths = 0;
    for fuse in 1.. {
        if !(history(fuse, false) | history(fuse, true)) {
            break;
        }
        deaths += 1;
    }
    println!("{deaths} writes");
    assert!(deaths > 20);
}
