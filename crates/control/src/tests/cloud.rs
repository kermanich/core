//! Objects in a hostile cloud, a core that is killed again and again, and a judge who compares
//! what the cloud really holds with what the core believes.
use super::*;
use crate::{
    db::{Intent, OpKind, OpRow, StrayRow},
    world::sleep_ms,
};
use kermanich_model::{Answer, State};
use kermanich_sim::{Claim, Cloud, Damage, Faults};
use std::fmt::Write as _;

const KINDS: [&str; 3] = ["Database", "Bucket", "Network"];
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
    first: Option<(u64, String)>,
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
        self.first = self.first.take().or(o.first);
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
                } else if o.state != State::Retiring {
                    continue;
                }
                cloud.permit_loss(&o.id);
                Request::Allow { id: op.id, plan_hash: op.plan }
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
            w.insert(name, (KINDS[i % 3], BTreeMap::new())); // Wanted again, maybe before it is gone.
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
                    replaced.lock().unwrap().insert(id);
                    fields.insert("engine", format!("e{at}"));
                }
            }
            ("Database", _) => {
                fields.insert("size", format!("{}", 11 + at % 1000));
                fields.insert("password", "not-a-real-one".into());
            }
            ("Bucket", x) => drop(fields.insert("public", (x < 70).to_string())),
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
        let c = m.run();
        let v = c.db.view();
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
                sum.first.get_or_insert((seed, format!("{}: {:?} {:?}", o.label(), o.state, o.conditions)));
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
            sum.first.get_or_insert((seed, format!("{d:?}")));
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
    all
}

#[test]
fn one_world() {
    let seed = std::env::var("SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1);
    let s = world(&[], Faults::HOSTILE, seed, 9, true);
    println!("{s:?}");
    assert_eq!(s.damage(), 0, "{s:?}");
}
#[test]
fn a_thousand_hostile_worlds_without_damage() {
    let worlds = std::env::var("WORLDS").ok().and_then(|s| s.parse().ok()).unwrap_or(1000);
    let s = many(&[], Faults::HOSTILE, worlds, 9);
    println!("{s:?}");
    assert_eq!(s.damage(), 0, "{s:?}");
    assert!(s.waiting < s.objects / 50, "waiting must not hide everything: {s:?}");
    assert!(s.crashes as u64 > worlds * 3, "{s:?}");
}
