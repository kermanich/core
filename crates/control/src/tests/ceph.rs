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
const LOGIN: &str = "---\nkind: Secret\nname: ceph\nspec: {source: {import: {keys: [key]}}}\n";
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
struct Shop {
    w: World4,
    storage: Arc<Mutex<FakeCeph>>,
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
    async fn service(seed: u64, count: u8) -> Shop {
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
        s.w.until(600, "a question", || s.w.why("Volume/data").contains("later order")).await;
        assert!(s.cuts().is_empty() && s.writes() == Some(other));
        let q = s.w.core().db.view();
        let id = q.rows::<OpRow>("").into_iter().find(|o| o.object == volume && waits(o)).unwrap().id;
        let answer = Request::Answer { question: id.to_string(), choice: "take-it".into() };
        s.w.core().ask(answer).await.unwrap();
        s.w.until(200, "it is taken", || s.writes() == Some(s.at())).await;
        assert_eq!(s.cuts(), [TakeOver::ShutOut]);
        assert!(matches!(&s.row().want, VolumeWant::Image { is, .. } if is.monitors == ["10.0.0.8"]));
    });
}
#[test]
fn a_plan_says_what_the_class_cannot_do() {
    paused(async {
        let s = Shop::service(29, 3).await;
        for (more, why) in [
            (", snapshots: {every: 1h, keep: 1d}", "are not made for the class ceph"),
            (", ceph: {cluster: other}", "no Ceph cluster `other`"),
        ] {
            let text = format!("---\nkind: Volume\nname: two\nspec: {{class: ceph, size: 1Gi{more}}}\n");
            let all = LOGIN.to_owned() + DATA + &program("Service", "app", "a", USES) + &text;
            let e = format!("{:?}", s.w.core().apply(&files(&all), "targets/dev").await.unwrap_err());
            assert!(e.contains(why), "{e}");
        }
    });
}
