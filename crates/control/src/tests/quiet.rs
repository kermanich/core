//! An installation in which nothing happens writes nothing. That holds as well while questions are open, and they can be
//! open for weeks: a write wakes the object that is written, so whoever writes the same again never stops.
use super::{cluster::World4, shop::Postgres, *};
use crate::{
    db::{OpKind, OpRow},
    world::sleep_ms,
};
use kermanich_model::{Object, PlanLine, State};
use kermanich_proto::{
    BoxFuture,
    engine::{Child, Engine, Found, Manifest, Next, Outcome, Perform, PlanInput, Reading, Step, Subject},
    node::MovingHere,
    secrets::Hidden,
};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

const HEAD: &str = "target: 01k9x3m7q2v8r4t6w0y1z5abcd\ninstallation: e2e\nnamespace: /shop\n\
                    aws: {account: \"123456789012\", region: eu-north-1}\n";
const REST: &str = "kind: Config\nname: rest\nspec: {values: {A: b}}\n";
const MINUTE: u64 = 60_000;
fn tree(objects: &str) -> Tree {
    Tree::from([("t/target.yaml".into(), HEAD.into()), ("t/all.yaml".into(), objects.into())])
}
/// `test`: also what exists only in an installation for tests.
fn everything(test: bool) -> Tree {
    let all: Vec<&str> = kermanich_types::explain::examples()
        .split("\n---\n")
        .filter(|o| test || !o.contains("kind: TestPool\n"))
        .collect();
    let all = all.join("\n---\n");
    let all = all.replace("key: uri}", "key: username}").replace(", access: reader", "");
    // Its schedule is something that happens.
    let all = all.replace("30 4 * * *", "30 4 29 2 *");
    tree(&all.replace("192.0.2.80", "10.0.0.80"))
}
fn asked(w: &World4) -> Vec<OpRow> {
    let all = w.core().db.view().rows::<OpRow>("");
    all.into_iter().filter(|o| matches!(o.kind, OpKind::Permit { at: None })).collect()
}
/// Questions about objects whose delete has begun, by label.
fn begun(w: &World4) -> BTreeSet<String> {
    let v = w.core().db.view();
    let goes = |o: &OpRow| v.object(&o.object).is_some_and(|o| o.state == State::Retiring);
    asked(w).into_iter().filter(goes).map(|o| o.label).collect()
}
/// What is written in some minutes, and how often. `settle`: before that, for what was just changed.
pub(super) async fn quiet(w: &World4, settle: u64, minutes: u64, when: &str) {
    sleep_ms(settle * MINUTE).await;
    let db = &w.core().db;
    let mut log = db.store().watch(db.view().revision()).unwrap();
    let mut out = BTreeMap::new();
    for _ in 0..minutes * 6 {
        sleep_ms(10_000).await;
        while let Ok(c) = log.try_recv() {
            let v = db.view();
            for k in c.keys.iter() {
                let id = k.key.key.split('/').next().unwrap_or_default();
                let name = Id::parse(id).and_then(|i| v.object(&i)).map_or(k.key.key.clone(), |o| o.label());
                *out.entry(format!("{} {name}", k.key.table)).or_default() += 1;
            }
        }
    }
    // A disk in the trash says how many days are left.
    out.retain(|what, n| !(what.starts_with("objects Volume/") && *n == 1));
    assert_eq!(out, BTreeMap::<String, u32>::new(), "{when}");
}
/// Everything that there is, at work.
async fn world(mut m: Machine) -> World4 {
    let test = m.says == Says::Test;
    m.engines = vec![("postgres", Arc::new(Postgres::default()))];
    let w = World4::of(m, 3).await;
    w.core().apply(&everything(test), "t").await.unwrap();
    password(&w).await;
    let has = MovingHere {
        address: "10.0.0.80".parse().unwrap(),
        holds: true,
        why: String::new(),
        stranger: None,
        but: String::new(),
    };
    w.nodes[0].0.state.lock().unwrap().has = vec![has];
    w
}
/// The objects go, and nobody signs for the parts that ask for themselves. Those are the answer.
async fn only_the_parts_wait(w: &World4) -> BTreeSet<String> {
    let mut calm = 0;
    for _ in 0..60 {
        let v = w.core().db.view();
        let of = |o: &OpRow| v.object(&o.object).unwrap().state == State::Wanted;
        let sign: Vec<OpRow> = asked(w).into_iter().filter(of).collect();
        for op in &sign {
            w.core().approve(&op.id).await.unwrap();
        }
        sleep_ms(MINUTE).await;
        calm = if sign.is_empty() && !begun(w).is_empty() { calm + 1 } else { 0 };
        if calm == 5 {
            break;
        }
    }
    let open = begun(w);
    assert!(open.len() > 1, "{open:?}");
    open
}
/// For the receiver of alerts, who would be tried again and again without one.
async fn password(w: &World4) {
    let keys = vec![("url".into(), Hidden::new("https://chat.example.com/x".into()))];
    let all = w.core().db.view().all_objects();
    let chat = all.into_iter().find(|o| o.label() == "Secret/chat").unwrap().id;
    w.m.courier.used.lock().unwrap().insert(chat, keys.clone());
    let value = Request::SetSecret { namespace: "/shop".into(), name: "chat".into(), keys };
    w.core().ask(value).await.unwrap();
}

async fn waits_without_writing(m: Machine) {
    let w = world(m).await;
    quiet(&w, 10, 2, "all of it works").await;
    w.core().apply(&tree(REST), "t").await.unwrap();
    quiet(&w, 5, 2, "nobody has signed").await;
    only_the_parts_wait(&w).await;
    quiet(&w, 1, 2, "deletes that have begun wait").await;
}
#[test]
fn whoever_waits_for_a_signature_writes_nothing() {
    paused(async {
        waits_without_writing(Machine::new(12)).await;
        waits_without_writing(Machine::for_tests(13).await).await;
    });
}

/// All that can go on for hours. As a whole it takes less than a day, after which the store would ask for a backup.
#[test]
#[ignore = "takes a minute, so only at night"]
fn nothing_happens_and_nothing_is_written() {
    paused(async {
        let mut w = world(Machine::new(11)).await;
        // Alerts have time to begin and to end.
        let long = async |w: &World4, when: &str| quiet(w, 40, 30, when).await;
        long(&w, "all of it works").await;
        w.power_off(2);
        long(&w, "a machine is lost, and nobody says what becomes of its disks").await;
        w.power_on(2);
        long(&w, "it is back").await;

        w.core().apply(&tree(REST), "t").await.unwrap();
        long(&w, "nobody has signed").await;
        assert!(asked(&w).len() > 9 && begun(&w).is_empty(), "{:?}", asked(&w));
        let one = asked(&w).into_iter().find(|o| o.label == "Route/shop").unwrap();
        w.core().ask(Request::Cancel { id: one.id }).await.unwrap();
        long(&w, "somebody said no to one").await;

        let open = only_the_parts_wait(&w).await;
        long(&w, "deletes that have begun wait").await;
        w.start();
        long(&w, "a new leader").await;
        w.power_off(1);
        sleep_ms(20_000).await;
        w.power_on(1);
        long(&w, "a machine started again").await;

        // Permits that nobody used in time are asked for again, once.
        let db = w.core().db.clone();
        let late = db.world.now() - 2 * crate::gate::PERMIT_MS;
        let mut tx = db.tx("root");
        for op in asked(&w) {
            tx.put(OpRow { kind: OpKind::Permit { at: Some(late) }, ..op });
        }
        db.commit(tx).await.unwrap();
        long(&w, "permits have run out").await;
        assert_eq!(begun(&w), open);

        w.core().apply(&everything(false), "t").await.unwrap();
        password(&w).await;
        long(&w, "the files came back").await;
        assert!(asked(&w).is_empty(), "{:?}", asked(&w));
    });
}

/// Names its parts at every look, as an engine may. From some time on it is one part fewer.
#[derive(Default)]
struct Names {
    fewer: AtomicBool,
    looks: AtomicU32,
    rest: Postgres,
}
impl Engine for Names {
    fn describe(&self) -> Manifest {
        self.rest.describe()
    }
    fn check(&self, o: &Object) -> Vec<Fault> {
        self.rest.check(o)
    }
    fn next(&self, _: &Subject) -> Next {
        // Whoever asks without a pause would never let the time of this test go on.
        if self.looks.fetch_add(1, Relaxed) > 1_000 {
            return Next::new(Step::Wait { seconds: 3_600, why: "it was asked all the time".into() });
        }
        let files = tree("kind: Volume\nname: x\nspec: {size: 1Gi}\n");
        let spec = load(&files, "t").unwrap().objects[0].spec.clone();
        let names = if self.fewer.load(Relaxed) { vec!["one"] } else { vec!["one", "two"] };
        let part =
            |n: &str| Child { kind: "Volume".into(), name: n.into(), spec: spec.clone(), shared: false };
        Next::new(Step::Children(names.into_iter().map(part).collect()))
    }
    fn read<'a>(&'a self, s: &'a Subject) -> BoxFuture<'a, Reading> {
        self.rest.read(s)
    }
    fn plan<'a>(&'a self, p: &'a PlanInput) -> BoxFuture<'a, Result<Vec<PlanLine>, Fault>> {
        self.rest.plan(p)
    }
    fn perform<'a>(&'a self, p: &'a Perform) -> BoxFuture<'a, Outcome> {
        self.rest.perform(p)
    }
    fn find<'a>(&'a self, p: &'a Perform) -> BoxFuture<'a, Result<Vec<Found>, Fault>> {
        self.rest.find(p)
    }
    fn list<'a>(&'a self, installation: &'a str) -> BoxFuture<'a, Result<Vec<Found>, Fault>> {
        self.rest.list(installation)
    }
}
/// A part goes while its parent stays. It takes its time, and is ordered to go and counted only once.
#[test]
fn a_part_that_is_leaving_is_not_ordered_to_go_again() {
    paused(async {
        let says = Arc::new(Names::default());
        let mut m = Machine::new(13);
        m.engines = vec![("postgres", says.clone())];
        let w = World4::of(m, 1).await;
        let all = String::from_utf8(everything(false)["t/all.yaml"].clone()).unwrap();
        let one = all.split("---\n").find(|o| o.contains("kind: Postgres\n")).unwrap();
        w.core().apply(&tree(one), "t").await.unwrap();
        sleep_ms(10 * MINUTE).await;
        says.fewer.store(true, Relaxed);
        sleep_ms(10 * MINUTE).await;
        let part = |n: &str| w.core().db.view().all_objects().into_iter().find(|o| o.name == n).unwrap();
        assert_eq!((part("one").state, part("two").state), (State::Wanted, State::Retiring));
        let before = says.looks.load(Relaxed);
        quiet(&w, 0, 10, "one part is on its way").await;
        let looks = says.looks.load(Relaxed);
        assert!((1..=30).contains(&(looks - before)) && looks < 200, "{before} {looks}");
    });
}
