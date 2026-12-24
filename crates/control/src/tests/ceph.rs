//! Volumes on Ceph: a program follows its image, and the image is taken only when it may be.
use super::{
    cluster::*,
    node::{FakeCeph, FakeNode},
    *,
};
use crate::{
    db::{CopyRow, OpKind, OpRow, VolumeRow},
    nodes::NodeState,
    world::sleep_ms,
};
use kermanich_proto::{
    cluster::{CephCluster, CephView, ClusterReply, ClusterRequest},
    node::{TakeOver, VolumeWant},
    secrets::Hidden,
};

const DATA: &str = "---\nkind: Volume\nname: data\nspec: {class: ceph, size: 1Gi, keepAfterDelete: 1h}\n";
pub const LOGIN: &str = "---\nkind: Secret\nname: ceph\nspec: {source: {import: {keys: [key]}}}\n";
const USES: &str = "  copies: 1\n  uses: [{ref: Volume/data, at: /data}]\n";

async fn ceph(w: &World4, q: ClusterRequest) -> Result<Vec<CephView>, Fault> {
    match w.core().ask(Request::Cluster(q)).await? {
        Reply::Cluster(ClusterReply::Ceph(c)) => Ok(c),
        x => panic!("{x:?}"),
    }
}
fn cluster() -> CephCluster {
    CephCluster {
        monitors: vec!["10.0.0.9".into()],
        cluster: "82423b2a-6acc-4642-87ac-403f38bdaa61".into(),
        pool: "kermanich".into(),
        space: String::new(),
        user: "kermanich".into(),
        secret: ("/x".into(), "Secret/ceph".into()),
    }
}
fn set(is: Option<CephCluster>) -> ClusterRequest {
    ClusterRequest::SetCeph { name: "main".into(), to: is.map(Box::new) }
}
/// A person has not answered yet.
fn waits(o: &OpRow) -> bool {
    matches!(&o.kind, OpKind::Permit { at: None } | OpKind::Question { answer: None, .. }) && o.ended == 0
}
pub struct Shop {
    pub w: World4,
    pub storage: Arc<Mutex<FakeCeph>>,
}
impl Shop {
    /// Machines with one storage, and a program with an image.
    async fn new(seed: u64, count: u8, program: &str) -> Shop {
        let w = World4::new(seed, count).await;
        let storage = Arc::<Mutex<FakeCeph>>::default();
        w.nodes.iter().for_each(|n| n.0.state.lock().unwrap().ceph = storage.clone());
        w.apply(LOGIN).await;
        let keys = vec![("key".to_owned(), Hidden::new(b"made for this test".to_vec()))];
        w.m.courier.used.lock().unwrap().insert(w.object("Secret/ceph").id, keys.clone());
        w.core().ask(Request::SetSecret { namespace: "/x".into(), name: "ceph".into(), keys }).await.unwrap();
        sleep_ms(3_000).await;
        let all = ceph(&w, set(Some(cluster()))).await.unwrap();
        assert!(all[0].wrong.is_empty() && all[0].machines.len() == usize::from(count), "{all:?}");
        w.apply(&(LOGIN.to_owned() + DATA + program)).await;
        Shop { w, storage }
    }
    pub async fn service(seed: u64, count: u8) -> Shop {
        let s = Shop::new(seed, count, &program("Service", "app", "a", USES)).await;
        s.w.ready(200, "Service/app").await;
        assert_eq!(s.at(), s.w.on("Service/app")[0]);
        s
    }
    fn row(&self) -> VolumeRow {
        self.w.core().db.view().row::<VolumeRow>(self.w.object("Volume/data").id.as_str()).unwrap()
    }
    fn node(&self, i: usize) -> &FakeNode {
        &self.w.nodes[i].0
    }
    /// The machine of the volume, as the core says.
    fn at(&self) -> usize {
        let r = self.row();
        self.w.nodes.iter().position(|n| n.0.id == r.node).unwrap()
    }
    /// The machine that may write, as the storage says.
    fn writes(&self) -> Option<usize> {
        let s = self.storage.lock().unwrap();
        let who = s.images.values().next()?.0.clone()?;
        self.w.nodes.iter().position(|n| n.0.id == who)
    }
    fn cuts(&self) -> Vec<TakeOver> {
        self.storage.lock().unwrap().cut.iter().map(|c| c.2).collect()
    }
    fn copies(&self) -> Vec<CopyRow> {
        self.w.core().db.view().rows::<CopyRow>("").into_iter().filter(|c| !c.is_over()).collect()
    }
    async fn dead(&self, i: usize) {
        let q = ClusterRequest::ConfirmDead {
            name: format!("n{}", i + 1),
            boot: self.node(i).hello().boot.clone(),
            reason: "looked".into(),
        };
        self.w.ask(q).await.unwrap();
    }
}

#[test]
fn a_drain_moves_the_image_and_nobody_is_shut_out() {
    paused(async {
        let s = Shop::service(21, 3).await;
        let i = s.at();
        let q =
            ClusterRequest::Drain { name: format!("n{}", i + 1), reason: "work".into(), for_ms: 3_600_000 };
        s.w.ask(q).await.unwrap();
        s.w.until(200, "it runs elsewhere", || s.w.on("Service/app").iter().any(|n| *n != i)).await;
        s.w.ready(100, "Service/app").await;
        assert_eq!((s.writes(), s.cuts()), (Some(s.at()), vec![]));
        assert_ne!(s.at(), i);
        s.w.fine();
    });
}
fn drain(i: usize) -> ClusterRequest {
    ClusterRequest::Drain { name: format!("n{}", i + 1), reason: "work".into(), for_ms: 36_000_000 }
}
/// Why the volume is not ready.
fn why(s: &Shop) -> String {
    s.w.object("Volume/data").conditions.iter().map(|c| format!("{} {}\n", c.reason, c.text)).collect()
}
/// A machine throws the key away with the image. If the secret store has lost it, the last one would go.
#[test]
fn an_image_does_not_leave_the_machine_with_the_last_key() {
    paused(async {
        let s = Shop::service(29, 3).await;
        let (i, key) = (s.at(), s.row().key.unwrap());
        let there = &s.w.m.courier.there;
        assert!(there.lock().unwrap().remove(&key));
        s.w.ask(drain(i)).await.unwrap();
        sleep_ms(3_600_000).await;
        assert_eq!((s.at(), s.writes(), s.row().cloud.unwrap().released), (i, Some(i), false));
        assert!(why(&s).contains("KeyOnlyThere") && why(&s).contains("node undrain"), "{}", why(&s));
        // As it says there, the program runs again where it was.
        s.w.ask(ClusterRequest::Undrain { name: format!("n{}", i + 1) }).await.unwrap();
        s.w.ready(600, "Service/app").await;
        assert_eq!((s.at(), s.writes()), (i, Some(i)));
        // With the key it goes like any other.
        there.lock().unwrap().insert(key);
        s.w.ask(drain(i)).await.unwrap();
        s.w.until(600, "it runs elsewhere", || s.w.on("Service/app").iter().any(|n| *n != i)).await;
        s.w.ready(200, "Service/app").await;
        assert!(s.at() != i && s.writes() == Some(s.at()) && s.cuts().is_empty());
        s.w.fine();
    });
}
#[test]
fn an_image_is_taken_from_the_machine_with_the_last_key_only_when_that_is_dead() {
    paused(async {
        let mut s = Shop::service(30, 4).await;
        let (i, key) = (s.at(), s.row().key.unwrap());
        assert!(s.w.m.courier.there.lock().unwrap().remove(&key));
        s.w.unplug(i);
        s.w.until(60, "lost", || s.w.state(i) == NodeState::Lost).await;
        sleep_ms(3_600_000).await;
        assert_eq!((s.at(), s.cuts()), (i, vec![]));
        assert!(why(&s).contains("KeyOnlyThere"), "{}", why(&s));
        s.w.plug(i);
        s.w.ready(900, "Service/app").await;
        assert_eq!((s.at(), s.writes()), (i, Some(i)));
        // Its key is gone with it, so there is nothing left to wait for.
        s.w.unplug(i);
        s.w.until(60, "lost", || s.w.state(i) == NodeState::Lost).await;
        s.dead(i).await;
        s.w.until(900, "another machine has it", || s.at() != i).await;
    });
}
#[test]
fn an_image_waits_for_a_secret_store_that_does_not_answer() {
    use std::sync::atomic::Ordering::SeqCst;
    paused(async {
        let mut s = Shop::service(31, 4).await;
        let courier = s.w.m.courier.clone();
        let silent = |s: &Shop, is: bool| {
            let key = s.row().key.unwrap();
            let mut there = courier.there.lock().unwrap();
            if is {
                there.remove(&key)
            } else {
                there.insert(key)
            };
            courier.standby.store(is, SeqCst);
        };
        let i = s.at();
        silent(&s, true);
        s.w.ask(drain(i)).await.unwrap();
        sleep_ms(3_600_000).await;
        assert_eq!((s.at(), s.row().cloud.unwrap().released), (i, false));
        assert!(why(&s).contains("CannotTell") && why(&s).contains("kermanich doctor"), "{}", why(&s));
        silent(&s, false);
        s.w.until(900, "it runs elsewhere", || s.w.on("Service/app").iter().any(|n| *n != i)).await;
        s.w.ready(200, "Service/app").await;

        // The same for a machine that is lost.
        let i = s.at();
        silent(&s, true);
        s.w.unplug(i);
        s.w.until(60, "lost", || s.w.state(i) == NodeState::Lost).await;
        sleep_ms(1_800_000).await;
        assert_eq!((s.at(), s.cuts()), (i, vec![]));
        silent(&s, false);
        s.w.until(900, "another machine has it", || s.at() != i && s.writes() == Some(s.at())).await;
        s.w.ready(200, "Service/app").await;
        assert_eq!(s.cuts(), [TakeOver::ShutOut]);
    });
}
#[test]
fn a_lost_machine_loses_the_image_and_the_program_goes_on() {
    paused(async {
        let mut s = Shop::service(22, 4).await;
        let i = s.at();
        // Its network is gone, and its program runs on.
        s.w.unplug(i);
        s.w.until(60, "lost", || s.w.state(i) == NodeState::Lost).await;
        sleep_ms(20_000).await;
        assert!(s.cuts().is_empty() && s.at() == i, "not before a minute has passed");
        s.w.until(200, "it runs elsewhere", || s.w.on("Service/app").len() == 2).await;
        assert_eq!((s.writes(), s.cuts()), (Some(s.at()), vec![TakeOver::ShutOut]));
        s.w.ready(100, "Service/app").await;
        assert_eq!(s.copies().len(), 1);
        // It comes back with the old program, which has to stop and never serves again.
        s.w.plug(i);
        s.w.until(100, "the old one stops", || !s.w.on("Service/app").contains(&i)).await;
        sleep_ms(60_000).await;
        assert!(s.w.object("Service/app").is_ready() && s.w.state(i) == NodeState::Ready);
        assert_eq!((s.w.on("Service/app").len(), s.cuts().len(), s.writes()), (1, 1, Some(s.at())));
        s.w.fine();
    });
}
#[test]
fn a_machine_that_comes_back_soon_keeps_its_image() {
    paused(async {
        let mut s = Shop::service(23, 4).await;
        let i = s.at();
        s.w.unplug(i);
        s.w.until(60, "lost", || s.w.state(i) == NodeState::Lost).await;
        s.w.plug(i);
        sleep_ms(120_000).await;
        assert!(s.cuts().is_empty() && s.at() == i && s.w.object("Service/app").is_ready());
        s.w.fine();
    });
}
#[test]
fn nothing_is_taken_while_there_is_nowhere_to_go() {
    paused(async {
        let mut s = Shop::service(24, 4).await;
        let i = s.at();
        for n in (0..4).filter(|n| *n != i) {
            let q = ClusterRequest::CloseNode { name: format!("n{}", n + 1), reason: "full".into() };
            s.w.ask(q).await.unwrap();
        }
        s.w.unplug(i);
        sleep_ms(300_000).await;
        assert!(s.cuts().is_empty() && s.at() == i, "{:?}", s.cuts());
        assert!(s.w.why("Volume/data").contains("no machine can have it"), "{}", s.w.why("Volume/data"));
        let n = (i + 1) % 4;
        s.w.ask(ClusterRequest::OpenNode { name: format!("n{}", n + 1) }).await.unwrap();
        s.w.until(400, "it goes there", || s.w.on("Service/app").contains(&n)).await;
        s.w.fine();
    });
}
/// A cut disk does not prove that the program has stopped.
#[test]
fn what_must_not_run_twice_waits_for_the_proof_that_the_machine_is_off() {
    let once = USES.to_owned() + "  oneVersionOnly: true\n";
    let job = program("Job", "app", "a", "  runOnce: a\n  uses: [{ref: Volume/data, at: /data}]\n")
        .replace("args: [a]", "args: [sleep, \"3000\"]")
        .replace("  ports: [{name: web, port: 80, to: web}]\n", "");
    for (kind, text) in [("Service", program("Service", "app", "a", &once)), ("Job", job)] {
        paused(async {
            let label = format!("{kind}/app");
            let mut s = Shop::new(25, 4, &text).await;
            s.w.until(200, "it runs", || s.w.on(&label).len() == 1).await;
            let i = s.at();
            s.w.unplug(i);
            sleep_ms(400_000).await;
            assert!(s.cuts().is_empty() && s.at() == i, "{label}");
            let why = s.w.why("Volume/data");
            assert!(why.contains("confirm-dead"), "{label}: {why}");
            let waits = crate::power::waits(&s.w.core().db.view(), &s.node(i).id);
            assert_eq!(waits.len(), 1, "{label}: here switching it off would help");
            s.w.power_off(i);
            s.dead(i).await;
            s.w.until(300, "the image moves", || s.at() != i && s.writes() == Some(s.at())).await;
            assert_eq!(s.cuts(), [TakeOver::Off], "{label}");
            if kind == "Service" {
                s.w.until(300, "it runs elsewhere", || s.w.on(&label).iter().any(|n| *n != i)).await;
            }
            s.w.fine();
        });
    }
}
#[test]
fn power_is_not_taken_where_the_storage_is_enough() {
    paused(async {
        let s = Shop::service(26, 3).await;
        assert!(crate::power::waits(&s.w.core().db.view(), &s.node(s.at()).id).is_empty());
    });
}
#[test]
fn an_image_is_kept_first_and_deleted_only_with_a_signature() {
    paused(async {
        let s = Shop::service(27, 3).await;
        let f = ceph(&s.w, set(None)).await.unwrap_err();
        assert_eq!(f.code, "InUse", "{f:?}");
        let other = CephCluster { pool: "other".into(), ..cluster() };
        assert_eq!(ceph(&s.w, set(Some(other))).await.unwrap_err().code, "InUse");
        s.w.approver().await;
        let volume = s.w.object("Volume/data").id;
        let row = || s.w.core().db.view().row::<VolumeRow>(volume.as_str());
        // The brake for many deletes asks about the program as well.
        let sign = async |step: &str| {
            for _ in 0..2400 {
                let all = s.w.core().db.view().rows::<OpRow>("");
                for op in all.into_iter().filter(waits) {
                    assert!(op.object != volume || op.step == step, "{op:?}");
                    s.w.sign(op.id.as_str()).await.unwrap();
                    if op.object == volume {
                        return;
                    }
                }
                sleep_ms(500).await;
            }
            panic!("nobody asked for a signature to {step}");
        };
        s.w.apply(LOGIN).await;
        sign("trash").await;
        s.w.until(200, "it is given back", || {
            row().is_some_and(|r| r.trashed_at > 0) && s.writes().is_none()
        })
        .await;
        assert_eq!(s.storage.lock().unwrap().images.len(), 1, "the image is kept");
        sleep_ms(3_000_000).await;
        assert_eq!(s.storage.lock().unwrap().images.len(), 1);
        sign("destroy").await;
        s.w.until(400, "it is deleted", || row().is_none() || s.storage.lock().unwrap().images.is_empty())
            .await;
        sleep_ms(60_000).await;
        assert!(s.storage.lock().unwrap().images.is_empty() && s.cuts().is_empty());
        assert!(ceph(&s.w, set(None)).await.unwrap().is_empty(), "nothing uses it any more");
        s.w.fine();
    });
}
/// The answer of a person makes one empty image. It makes no second one, also if the core never hears of the first.
#[test]
fn an_empty_image_takes_the_place_of_a_lost_one_only_once() {
    paused(async {
        let s = Shop::service(31, 3).await;
        let volume = s.w.object("Volume/data").id;
        let sized = |size: &str| {
            let data = DATA.replace("1Gi", size);
            LOGIN.to_owned() + &data + &program("Service", "app", "a", USES)
        };
        let asked = || {
            let all = s.w.core().db.view().rows::<OpRow>("");
            all.into_iter().find(|o| o.object == volume && waits(o)).map(|o| o.id.to_string())
        };
        let there = || s.storage.lock().unwrap().images.contains_key(&volume);
        let lose = || drop(s.storage.lock().unwrap().images.remove(&volume));
        let anew = || match s.row().want {
            VolumeWant::Image { anew, .. } => anew,
            x => panic!("{x:?}"),
        };
        lose();
        s.w.apply(&sized("2Gi")).await;
        s.w.until(600, "a question", || asked().is_some()).await;
        assert!(!there() && anew().is_none());
        let answer = Request::Answer { question: asked().unwrap(), choice: "create-empty".into() };
        s.w.core().ask(answer).await.unwrap();
        s.w.until(200, "an empty one", there).await;
        s.w.ready(200, "Service/app").await;
        let decision = anew().unwrap();
        // The core never heard that it is there, as after a restore of its store. Then the image goes once more.
        let mut r = s.row();
        let VolumeWant::Image { first, .. } = &mut r.want else { panic!() };
        assert!(!*first);
        *first = true;
        let db = &s.w.core().db;
        let mut tx = db.tx("test");
        tx.put(r);
        db.commit(tx).await.unwrap();
        lose();
        s.w.apply(&sized("3Gi")).await;
        s.w.until(600, "a question again", || asked().is_some()).await;
        assert!(!there() && anew() == Some(decision.clone()));
        let answer = Request::Answer { question: asked().unwrap(), choice: "look-again".into() };
        s.w.core().ask(answer).await.unwrap();
        sleep_ms(600_000).await;
        assert!(!there() && asked().is_some(), "to look again makes nothing");
        let answer = Request::Answer { question: asked().unwrap(), choice: "create-empty".into() };
        s.w.core().ask(answer).await.unwrap();
        s.w.until(200, "another empty one", there).await;
        s.w.ready(200, "Service/app").await;
        assert!(anew().is_some_and(|a| a != decision));
        s.w.fine();
    });
}
/// The core came back from a backup, and does not know that the image has moved since.
#[test]
fn an_image_with_a_later_order_is_taken_only_on_the_word_of_a_person() {
    paused(async {
        let s = Shop::service(28, 3).await;
        let volume = s.w.object("Volume/data").id;
        let other = (s.at() + 1) % 3;
        s.storage.lock().unwrap().images.insert(volume.clone(), (Some(s.node(other).id.clone()), 50));
        // Other monitors, so the machine gets a new order.
        let is = CephCluster { monitors: vec!["10.0.0.8".into()], ..cluster() };
        ceph(&s.w, set(Some(is))).await.unwrap();
        // While a program here still believes that it has the disk, the machine cannot let go of it.
        s.w.until(600, "a word about it", || s.w.why("Volume/data").contains("another machine has it")).await;
        // The program seems well, so somebody has to be told while it still runs.
        let taken = "volume:/x/Volume/data/taken";
        let mut told = vec![];
        for _ in 0..40 {
            let Reply::Cluster(ClusterReply::Alerts(a)) =
                s.w.core().ask(Request::Cluster(ClusterRequest::Alerts)).await.unwrap()
            else {
                panic!()
            };
            told = a.alerts.into_iter().filter(|a| a.ended == 0).map(|a| (a.name, a.urgent)).collect();
            if !told.is_empty() {
                break;
            }
            sleep_ms(15_000).await;
        }
        assert_eq!(told, [(taken.to_owned(), true)]);
        assert_eq!(s.copies().len(), 1);
        // The way out that the fault names.
        let copies = |n: &str| {
            let p = program("Service", "app", "a", &USES.replace("copies: 1", n));
            LOGIN.to_owned() + DATA + &p
        };
        s.w.apply(&copies("copies: 0")).await;
        s.w.until(600, "a question", || s.w.why("Volume/data").contains("later order")).await;
        assert!(s.cuts().is_empty() && s.writes() == Some(other));
        let q = s.w.core().db.view();
        let id = q.rows::<OpRow>("").into_iter().find(|o| o.object == volume && waits(o)).unwrap().id;
        let answer = Request::Answer { question: id.to_string(), choice: "take-it".into() };
        s.w.core().ask(answer).await.unwrap();
        s.w.until(200, "it is taken", || s.writes() == Some(s.at())).await;
        assert_eq!(s.cuts(), [TakeOver::ShutOut]);
        assert!(matches!(&s.row().want, VolumeWant::Image { is, .. } if is.monitors == ["10.0.0.8"]));
        s.w.apply(&copies("copies: 1")).await;
        s.w.ready(300, "Service/app").await;
    });
}
#[test]
fn a_plan_says_what_the_class_cannot_do() {
    paused(async {
        let s = Shop::service(29, 3).await;
        for (more, why) in [
            (", snapshots: {every: 1m, keep: 1d}", "is less than 5m"),
            (", from: \"Volume/data@2026-12-21T10:00:00Z\"", "has no snapshots"),
            (", ceph: {cluster: other}", "no Ceph cluster `other`"),
        ] {
            let text = format!("---\nkind: Volume\nname: two\nspec: {{class: ceph, size: 1Gi{more}}}\n");
            let all = LOGIN.to_owned() + DATA + &program("Service", "app", "a", USES) + &text;
            let e = format!("{:?}", s.w.core().apply(&files(&all), "targets/dev").await.unwrap_err());
            assert!(e.contains(why), "{e}");
        }
    });
}

const TWO_DISKS: &str = "  copies: 3\n  volumes:\n    data: {class: ceph, size: 1Gi, mount: /data}\n    log: {class: ceph, size: 1Gi, mount: /log}\n";
/// Numbers with their machines, as the copies that are not over say.
fn numbers(s: &Shop) -> BTreeMap<u32, Id> {
    let all = s.copies().into_iter().filter(|c| c.phase.is_some());
    all.filter_map(|c| Some((c.slot?.number, c.node))).collect()
}
#[test]
fn numbered_copies_take_their_disks_along() {
    paused(async {
        const DB: &str = "StatefulService/db";
        // `Volume/data` is there as well. No program uses it, so it may leave a lost machine at once.
        let cuts = |s: &Shop| {
            let unused = s.w.object("Volume/data").id;
            let all = s.storage.lock().unwrap();
            all.cut.iter().filter(|c| c.0 != unused).map(|c| c.2).collect::<Vec<_>>()
        };
        let mut s = Shop::new(31, 4, &program("StatefulService", "db", "db", TWO_DISKS)).await;
        s.w.ready(300, DB).await;
        let first = numbers(&s);
        assert_eq!(
            first.values().collect::<BTreeSet<_>>().len(),
            3,
            "each on a machine of its own: {first:?}"
        );
        let of = |s: &Shop, n: &Id| s.w.nodes.iter().position(|x| x.0.id == *n).unwrap();
        // A drain takes the copy and both disks elsewhere, and nobody is shut out.
        let (i, old) = (of(&s, &first[&1]), first[&1].clone());
        let q =
            ClusterRequest::Drain { name: format!("n{}", i + 1), reason: "work".into(), for_ms: 3_600_000 };
        s.w.ask(q).await.unwrap();
        s.w.until(400, "number 1 runs elsewhere", || numbers(&s).get(&1).is_some_and(|n| *n != old)).await;
        s.w.ready(200, DB).await;
        assert!(cuts(&s).is_empty() && numbers(&s).len() == 3);
        s.w.ask(ClusterRequest::Undrain { name: format!("n{}", i + 1) }).await.unwrap();

        // A lost machine: nothing happens without the proof, because there must never be two of one number.
        let node = numbers(&s)[&0].clone();
        let j = of(&s, &node);
        s.w.unplug(j);
        sleep_ms(400_000).await;
        assert!(cuts(&s).is_empty());
        assert!(!crate::power::waits(&s.w.core().db.view(), &node).is_empty(), "here switching it off helps");
        assert!(s.w.why(DB).contains("confirm-dead"), "{}", s.w.why(DB));
        s.w.power_off(j);
        s.dead(j).await;
        s.w.until(400, "number 0 runs elsewhere", || numbers(&s).get(&0).is_some_and(|n| *n != node)).await;
        s.w.ready(300, DB).await;
        assert!(cuts(&s) == [TakeOver::Off; 2], "{:?}", cuts(&s));
        let now = s.w.object(DB);
        let retired = now.status.get("retired").and_then(|r| r.as_list()).unwrap().len();
        assert_eq!((retired, numbers(&s).into_keys().collect::<Vec<_>>()), (0, vec![0, 1, 2]));
        s.w.fine();
    });
}
#[test]
fn numbered_copies_are_told_in_the_plan_what_their_disks_cannot_do() {
    paused(async {
        let s = Shop::service(32, 3).await;
        for (more, why) in [
            ("class: ceph, ceph: {cluster: other}", "no Ceph cluster `other`"),
            ("ceph: {cluster: main}", "is only for the class ceph"),
        ] {
            let disks = format!("  volumes: {{data: {{size: 1Gi, mount: /data, {more}}}}}\n");
            let all = LOGIN.to_owned()
                + DATA
                + &program("Service", "app", "a", USES)
                + &program("StatefulService", "db", "db", &disks);
            let e = format!("{:?}", s.w.core().apply(&files(&all), "targets/dev").await.unwrap_err());
            assert!(e.contains(why) && e.contains("volumes.data"), "{e}");
        }
    });
}

/// `data` with a rule, and more volumes after it.
pub fn with(rule: &str, more: &str) -> String {
    let data = DATA.replace("size: 1Gi", &format!("size: 1Gi{rule}"));
    LOGIN.to_owned() + &data + &program("Service", "app", "a", USES) + more
}
async fn snapshot(s: &Shop) -> u64 {
    let before = s.row().snapshots.len();
    let (namespace, label) = ("/x".into(), "Volume/data".into());
    s.w.core().ask(Request::Operate { namespace, label, operation: "snapshot".into() }).await.unwrap();
    s.w.until(100, "a snapshot", || s.row().snapshots.len() > before).await;
    *s.row().snapshots.iter().max().unwrap()
}
fn begins(name: &str, at: u64) -> String {
    let from = format!("from: \"Volume/data@{}\"", crate::builtin::cron::rfc3339(at * 1000));
    format!("---\nkind: Volume\nname: {name}\nspec: {{class: ceph, size: 2Gi, {from}}}\n")
}
#[test]
fn snapshots_go_where_the_image_goes() {
    paused(async {
        let mut s = Shop::service(33, 4).await;
        let (volume, storage) = (s.w.object("Volume/data").id, s.storage.clone());
        let rule = || storage.lock().unwrap().rules[&volume];
        assert_eq!(rule(), None);
        s.w.apply(&with(", snapshots: {every: 1h, keep: 1d}", "")).await;
        s.w.until(100, "the rule is there", || rule() == Some((3600, 86_400))).await;
        let at = snapshot(&s).await;
        // The machine is lost, and the next one neither forgets the snapshot nor makes the last one again.
        let i = s.at();
        s.w.unplug(i);
        s.w.until(400, "it runs elsewhere", || s.at() != i && s.writes() == Some(s.at())).await;
        s.w.ready(200, "Service/app").await;
        assert_eq!((s.row().snapshots, rule()), (vec![at], Some((3600, 86_400))));
        assert!(matches!(s.row().want, VolumeWant::Image { take: 0, .. }));
        let second = snapshot(&s).await;
        assert!(second > at && s.row().snapshots.len() == 2);
        s.w.plug(i);
        sleep_ms(60_000).await;

        // To keep less loses some, so a person has to say yes.
        s.w.approver().await;
        s.w.apply(&with(", snapshots: {every: 1h, keep: 2h}", "")).await;
        sleep_ms(60_000).await;
        assert_eq!(rule(), Some((3600, 86_400)), "nobody has signed");
        let all = s.w.core().db.view().rows::<OpRow>("");
        let op = all.into_iter().find(|o| o.object == volume && waits(o)).expect("a request to sign");
        s.w.sign(op.id.as_str()).await.unwrap();
        s.w.until(100, "the rule is there", || rule() == Some((3600, 7200))).await;
        s.w.fine();
    });
}
#[test]
fn a_new_image_begins_with_a_snapshot_on_the_machine_that_has_it() {
    paused(async {
        let s = Shop::service(34, 4).await;
        let data = s.w.object("Volume/data").id;
        let at = snapshot(&s).await;
        s.w.apply(&with("", &begins("two", at))).await;
        s.w.ready(200, "Volume/two").await;
        let two = s.w.object("Volume/two").id;
        let row = |id: &Id| s.w.core().db.view().row::<VolumeRow>(id.as_str()).unwrap();
        assert_eq!(s.storage.lock().unwrap().begun, [(two.clone(), data.clone(), at)]);
        assert_eq!(row(&two).node, row(&data).node);
        // It has its content now, and moves like any other.
        let i = s.at();
        let q =
            ClusterRequest::Drain { name: format!("n{}", i + 1), reason: "work".into(), for_ms: 3_600_000 };
        s.w.ask(q).await.unwrap();
        s.w.until(400, "both are elsewhere", || {
            let l = s.storage.lock().unwrap();
            [&two, &data].into_iter().all(|v| l.images[v].0.as_ref().is_some_and(|n| *n != s.node(i).id))
        })
        .await;
        assert_eq!(s.storage.lock().unwrap().begun.len(), 1);
        assert!(s.cuts().is_empty());
        s.w.fine();
    });
}
/// The machine with the snapshot is lost before the new volume is complete.
#[test]
fn a_new_image_follows_its_snapshot_and_never_begins_empty() {
    paused(async {
        let mut s = Shop::service(35, 4).await;
        let at = snapshot(&s).await;
        let (i, data) = (s.at(), s.w.object("Volume/data").id);
        s.w.unplug(i);
        s.w.apply(&with("", &begins("two", at))).await;
        s.w.until(600, "the first one has moved", || s.at() != i && s.writes().is_some()).await;
        s.w.ready(600, "Volume/two").await;
        let two = s.w.object("Volume/two").id;
        assert_eq!(s.storage.lock().unwrap().begun, [(two.clone(), data, at)]);
        let r = s.w.core().db.view().row::<VolumeRow>(two.as_str()).unwrap();
        assert_ne!(r.node, s.node(i).id);
        s.w.fine();
    });
}
#[test]
fn a_snapshot_of_another_class_is_refused_in_the_plan() {
    paused(async {
        let s = Shop::service(36, 3).await;
        let at = snapshot(&s).await;
        let local = begins("two", at).replace("class: ceph, ", "");
        let e =
            format!("{:?}", s.w.core().apply(&files(&with("", &local)), "targets/dev").await.unwrap_err());
        assert!(e.contains("another `class`"), "{e}");
    });
}

/// The core as it was, with the machines as they are now.
async fn back(s: &mut Shop, old: VolumeRow) {
    let db = s.w.core().db.clone();
    let mut tx = db.tx("test");
    tx.put(VolumeRow { rev: s.row().rev, ..old });
    db.commit(tx).await.unwrap();
    s.w.stop();
    s.w.start();
}
fn grown(size: u64) -> String {
    let data = DATA.replace("size: 1Gi", &format!("size: {size}Gi"));
    LOGIN.to_owned() + &data + &program("Service", "app", "a", USES)
}
#[test]
fn an_image_grows_after_a_restore() {
    paused(async {
        let mut s = Shop::service(34, 3).await;
        let (old, i) = (s.row(), s.at());
        let bytes = |s: &Shop| match s.row().want {
            VolumeWant::Image { bytes, .. } => bytes >> 30,
            _ => 0,
        };
        for size in 2..5 {
            s.w.apply(&grown(size)).await;
            s.w.until(300, "it grows", || bytes(&s) == size && s.w.object("Volume/data").is_ready()).await;
        }
        let machine = s.row().order;
        assert!(machine > old.order + 2);
        back(&mut s, old).await;
        s.w.until(300, "it grows again", || bytes(&s) == 4 && s.w.object("Volume/data").is_ready()).await;
        let order = s.row().order;
        assert!(order > machine);
        s.w.pass(1_200_000).await;
        assert_eq!((s.row().order, s.at(), s.writes(), s.cuts()), (order, i, Some(i), vec![]));
        // And it can go elsewhere again.
        s.w.ask(drain(i)).await.unwrap();
        s.w.until(300, "it runs elsewhere", || s.w.on("Service/app").iter().any(|n| *n != i)).await;
        assert_eq!((s.writes(), s.cuts()), (Some(s.at()), vec![]));
        s.w.fine();
    });
}
/// It went to another machine since the backup. This core names the first one, which does not have it any more.
#[test]
fn an_image_that_moved_since_the_backup_is_a_question() {
    paused(async {
        let mut s = Shop::service(35, 3).await;
        let (old, i) = (s.row(), s.at());
        s.w.ask(drain(i)).await.unwrap();
        s.w.until(300, "it runs elsewhere", || s.w.on("Service/app").iter().any(|n| *n != i)).await;
        s.w.ready(200, "Service/app").await;
        let has = s.writes();
        s.w.ask(ClusterRequest::Undrain { name: format!("n{}", i + 1) }).await.unwrap();
        back(&mut s, old).await;
        let asked = |s: &Shop| {
            let mut all = s.w.core().db.view().rows::<OpRow>("").into_iter().filter(waits);
            all.find(|o| matches!(&o.kind, OpKind::Question { code, .. } if code == "NewerOrder"))
        };
        s.w.until(300, "a person is asked", || asked(&s).is_some()).await;
        s.w.pass(1_200_000).await;
        assert_eq!((s.writes(), s.cuts()), (has, vec![]), "nobody took it meanwhile");
        let c = s.w.object("Volume/data").condition("Ready").cloned().unwrap();
        assert!(!c.fix.contains("by itself"), "{c:?}");
        let question = asked(&s).unwrap().id.to_string();
        s.w.core().ask(Request::Answer { question, choice: "take-it".into() }).await.unwrap();
        s.w.until(300, "it is here", || s.writes() == Some(i)).await;
        s.w.ready(200, "Volume/data").await;
    });
}
