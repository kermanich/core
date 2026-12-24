//! What was allowed before a restore is asked again. The backup here is a copy of the whole store.
use super::{
    capture::Lab,
    ceph::{LOGIN, Shop},
    cluster::{World4, program},
    *,
};
use crate::{
    backup::hold,
    ci::JobRow,
    db::{OpKind, OpRow, Row, VolumeRow, Work},
    nodes::{self, TokenRow},
    signin::SessionRow,
    world::sleep_ms,
};
use kermanich_model::State;
use kermanich_proto::{
    change::Phase,
    cluster::{BackupView, ClusterRequest},
    env::Stage,
    node::{VolumeIs, VolumeWant},
};
use kermanich_store::MemoryStore;

const REST: &str = "kind: Config\nname: rest\nspec: {values: {A: b}}\n";
const DISK: &str = "---\nkind: Volume\nname: files\nspec: {size: 1Gi}\n";
const HOUR: u64 = 3_600_000;

fn open(op: &OpRow) -> bool {
    op.kind == OpKind::Permit { at: None }
}
type Signed = (Vec<u8>, String);
impl World4 {
    fn ops(&self) -> Vec<OpRow> {
        self.core().db.view().rows("")
    }
    async fn signed(&self, id: &str) -> Signed {
        let Reply::Approval(b) = self.core().ask(Request::Approval { id: id.into() }).await.unwrap() else {
            panic!()
        };
        let signature = kermanich_sign::sign(&b, kermanich_proto::approval::NAMESPACE, &approver_key());
        (b, signature)
    }
    async fn send(&self, (content, signature): &Signed) -> Result<Reply, Fault> {
        let q = Request::Approve { content: content.clone(), signature: signature.clone() };
        self.core().ask(q).await
    }
    /// The question that comes, with this step.
    async fn asks(&self, step: &str) -> OpRow {
        self.until(300, step, || self.ops().iter().any(|o| open(o) && o.step == step)).await;
        self.ops().into_iter().find(|o| open(o) && o.step == step).unwrap()
    }
    /// Nothing works any more, and people can still ask and sign.
    fn rests(&mut self) {
        self.core.as_mut().unwrap().tasks.abort_all();
    }
    fn backup(&self) -> MemoryStore {
        self.m.store.copy()
    }
    /// `kermanich setup --restore`, and a person lets it work at once.
    async fn restore(&mut self, backup: &MemoryStore) {
        self.stop();
        self.m.store = backup.copy();
        let db = Db::new(Arc::new(self.m.store.clone()), self.m.world.clone());
        hold(&db, &from("b")).await.unwrap();
        self.start();
        sleep_ms(3_000).await;
        let release = ClusterRequest::Release { reason: "it burnt".into(), dead: vec![] };
        self.core().ask(Request::Cluster(release)).await.unwrap();
    }
    fn want(&self, volume: &Id) -> Option<VolumeWant> {
        self.core().db.view().row::<VolumeRow>(volume.as_str()).map(|r| r.want)
    }
}
fn from(name: &str) -> BackupView {
    BackupView { name: name.into(), member: "n1".into(), ..BackupView::default() }
}
/// A volume that the files do not name any more, and the question about it.
async fn begin(seed: u64) -> (World4, Id, OpRow) {
    let w = World4::new(seed, 1).await;
    w.approver().await;
    w.apply(&(REST.to_owned() + DISK)).await;
    w.ready(120, "Volume/files").await;
    w.apply(REST).await;
    let op = w.asks("trash").await;
    let id = w.object("Volume/files").id;
    (w, id, op)
}

/// Signed, backed up, taken back, and restored within the hour of the signature.
#[test]
fn a_signature_from_before_a_restore_deletes_nothing() {
    paused(async {
        let (mut w, volume, op) = begin(71).await;
        w.rests();
        let one = w.signed(&op.id).await;
        w.send(&one).await.unwrap();
        assert!(matches!(w.ops()[..], [OpRow { kind: OpKind::Permit { at: Some(_) }, used: false, .. }]));
        let backup = w.backup();
        w.apply(&(REST.to_owned() + DISK)).await;
        assert!(w.ops().is_empty(), "it was taken back");

        w.restore(&backup).await;
        sleep_ms(2 * HOUR).await;
        let kept = |w: &World4| {
            assert_eq!(w.object("Volume/files").state, State::Wanted);
            assert!(matches!(w.want(&volume), Some(VolumeWant::Exists { .. })));
        };
        kept(&w);
        let asked = w.asks("trash").await;
        assert!(asked.id == op.id && asked.signed_by.is_empty(), "{asked:?}");
        let status = format!("{:?}", w.core().status().await);
        assert!(status.contains(op.id.as_str()), "{status}");
        // Whoever has the old signature cannot send it again.
        assert!(w.send(&one).await.is_err());
        kept(&w);
        w.sign(&op.id).await.unwrap();
        w.until(120, "it goes", || w.want(&volume) == Some(VolumeWant::Trashed)).await;
        w.fine();
    });
}
/// Started after the backup, so the restored core does not know it. Nobody but a person stops it, and until then it keeps
/// its disk.
#[test]
fn a_program_from_after_the_backup_keeps_its_disk_until_a_person_stops_it() {
    paused(async {
        let mut w = World4::new(83, 1).await;
        w.approver().await;
        w.apply(&(REST.to_owned() + DISK)).await;
        w.ready(120, "Volume/files").await;
        let (backup, volume) = (w.backup(), w.object("Volume/files").id);
        w.apply(
            &(REST.to_owned()
                + DISK
                + &program(
                    "Service",
                    "web",
                    "web",
                    "  copies: 1\n  uses: [{ref: Volume/files, at: /data}]\n",
                )),
        )
        .await;
        w.ready(300, "Service/web").await;

        w.restore(&backup).await;
        w.apply(REST).await;
        let op = w.asks("trash").await;
        w.sign(&op.id).await.unwrap();
        sleep_ms(2 * HOUR).await;
        let there = |w: &World4| w.nodes[0].0.see(|s| s.copies.keys().cloned().collect::<Vec<_>>());
        let one = there(&w);
        assert_eq!(one.len(), 1, "it runs on");
        let hint = format!("kermanich-node stop-copy {}", one[0]);
        let r = w.core().db.view().row::<VolumeRow>(volume.as_str()).unwrap();
        assert!(r.text.contains(&hint), "{r:?}");
        let c = w.object("Volume/files").condition("Ready").unwrap().clone();
        assert!(c.text.ends_with("so it is left alone.") && c.fix.contains(&hint), "{c:?}");
        let status = format!("{:?}", w.core().status().await);
        assert!(
            status.contains("kermanich-node stop-copy <id>") && status.contains(one[0].as_str()),
            "{status}"
        );

        let now = w.core().db.world.now();
        {
            let mut s = w.nodes[0].0.state.lock().unwrap();
            // The core cannot know that somebody writes there. The machine does, and refuses.
            let wrong = std::mem::take(&mut s.wrong);
            assert!(wrong.iter().all(|w| w == "a volume was taken from a running program"), "{wrong:?}");
            s.stop_by_hand(&one[0], now);
        }
        w.until(300, "the disk is in the trash", || {
            let r = w.core().db.view().row::<VolumeRow>(volume.as_str());
            r.is_none_or(|r| r.state == Some((r.order, VolumeIs::Trashed)))
        })
        .await;
        assert!(there(&w).is_empty());
        sleep_ms(60_000).await;
        let status = format!("{:?}", w.core().status().await);
        assert!(!status.contains("stop-copy"), "{status}");
        w.fine();
    });
}
/// The backup is from before the signature. It has not heard that the signature was used.
#[test]
fn a_signature_that_was_used_counts_no_second_time() {
    paused(async {
        let (mut w, volume, op) = begin(72).await;
        w.rests();
        let backup = w.backup();
        sleep_ms(1_000).await;
        let one = w.signed(&op.id).await;
        w.send(&one).await.unwrap();
        w.apply(&(REST.to_owned() + DISK)).await;
        sleep_ms(60_000).await;
        w.restore(&backup).await;
        let f = w.send(&one).await.unwrap_err();
        assert!(f.text.contains("the time in it is not possible"), "{f:?}");
        sleep_ms(HOUR).await;
        assert!(matches!(w.want(&volume), Some(VolumeWant::Exists { .. })));
        w.sign(&op.id).await.unwrap();
        w.until(120, "it goes", || w.want(&volume) == Some(VolumeWant::Trashed)).await;
    });
}
/// The delete has begun, and none of its steps has happened yet.
#[test]
fn a_delete_that_had_begun_asks_again() {
    paused(async {
        let (mut w, volume, op) = begin(73).await;
        let base = w.backup();
        let mut begun = 0;
        // The core ends after each of its writes in turn, until the disk is on its way into the trash.
        let mut writes = 0;
        loop {
            writes += 1;
            assert!(writes < 40, "{:?}", w.ops());
            w.restore(&base).await;
            let one = w.signed(&op.id).await;
            w.core().fuse.left.store(writes, std::sync::atomic::Ordering::SeqCst);
            // Whoever waits for a core that has ended hears nothing.
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), w.send(&one)).await;
            sleep_ms(20_000).await;
            if w.want(&volume) == Some(VolumeWant::Trashed) {
                break;
            }
            begun += u32::from(w.object("Volume/files").state == State::Retiring);
            let backup = w.backup();
            w.restore(&backup).await;
            sleep_ms(HOUR / 2).await;
            assert!(
                matches!(w.want(&volume), Some(VolumeWant::Exists { .. })),
                "{writes}: {:?}",
                w.want(&volume)
            );
            w.asks("trash").await;
        }
        assert!(begun > 0);
        w.restore(&base).await;
        w.sign(&op.id).await.unwrap();
        w.until(120, "it goes", || w.want(&volume) == Some(VolumeWant::Trashed)).await;
        w.fine();
    });
}
/// The machine was off when it was told to destroy the disk. It hears the order from the restored core.
#[test]
fn an_order_to_destroy_does_not_outlive_a_restore() {
    paused(async {
        let (mut w, volume, op) = begin(74).await;
        w.sign(&op.id).await.unwrap();
        let is = |w: &World4| w.nodes[0].0.see(|s| s.volumes[&volume].1);
        w.until(120, "in the trash", || is(&w) == VolumeIs::Trashed).await;
        w.pass(7 * 24 * HOUR).await;
        let op = w.asks("destroy").await;
        w.cut(0);
        w.sign(&op.id).await.unwrap();
        w.until(60, "the order", || w.want(&volume) == Some(VolumeWant::Destroyed)).await;
        assert_eq!(is(&w), VolumeIs::Trashed);
        let backup = w.backup();
        w.restore(&backup).await;
        sleep_ms(2 * HOUR).await;
        assert_eq!((is(&w), w.want(&volume)), (VolumeIs::Trashed, Some(VolumeWant::Trashed)));
        let op = w.asks("destroy").await;
        w.sign(&op.id).await.unwrap();
        w.until(120, "it goes", || is(&w) == VolumeIs::Destroyed).await;
        w.until(120, "nothing is left", || w.core().db.view().object(&volume).is_none()).await;
        w.fine();
    });
}
/// The machine was off, and by the time it came back somebody had taken the delete back. The restored core knows only the
/// order to destroy the disk.
#[test]
fn a_machine_that_knows_better_keeps_the_disk() {
    paused(async {
        let (mut w, volume, op) = begin(78).await;
        w.sign(&op.id).await.unwrap();
        let is = |w: &World4| w.nodes[0].0.see(|s| s.volumes[&volume].1);
        w.until(120, "in the trash", || is(&w) == VolumeIs::Trashed).await;
        w.pass(7 * 24 * HOUR).await;
        let op = w.asks("destroy").await;
        w.cut(0);
        w.sign(&op.id).await.unwrap();
        w.until(60, "the order", || w.want(&volume) == Some(VolumeWant::Destroyed)).await;
        let backup = w.backup();
        w.apply(&(REST.to_owned() + DISK)).await;
        w.until(60, "wanted", || matches!(w.want(&volume), Some(VolumeWant::Exists { .. }))).await;
        w.connect(0);
        w.until(120, "it is back", || is(&w) == VolumeIs::Ready).await;
        w.restore(&backup).await;
        sleep_ms(2 * HOUR).await;
        assert_eq!(is(&w), VolumeIs::Ready);
        w.fine();
    });
}
#[test]
fn an_order_to_delete_an_image_does_not_outlive_a_restore() {
    paused(async {
        let mut s = Shop::service(75, 3).await;
        s.w.approver().await;
        let volume = s.w.object("Volume/data").id;
        s.w.apply(LOGIN).await;
        for step in ["trash", "destroy"] {
            // The brake for many deletes asks about the program as well.
            let its = |w: &World4| w.ops().into_iter().find(|o| open(o) && o.object == volume);
            for _ in 0..10_000 {
                if its(&s.w).is_some_and(|o| o.step == step) {
                    break;
                }
                for op in s.w.ops().into_iter().filter(|o| open(o) && o.object != volume) {
                    s.w.sign(&op.id).await.unwrap();
                }
                sleep_ms(500).await;
            }
            let op = its(&s.w).unwrap();
            assert_eq!(op.step, step);
            if step == "destroy" {
                (0..3).for_each(|i| s.w.cut(i));
            }
            s.w.sign(&op.id).await.unwrap();
        }
        let gone = |w: &World4| matches!(w.want(&volume), Some(VolumeWant::ImageGone { .. }));
        s.w.until(10, "the order", || gone(&s.w)).await;
        let there = |s: &Shop| s.storage.lock().unwrap().images.len();
        assert_eq!(there(&s), 1);
        let backup = s.w.backup();
        s.w.restore(&backup).await;
        sleep_ms(2 * HOUR).await;
        assert_eq!((there(&s), s.w.want(&volume)), (1, Some(VolumeWant::Released)));
        let op = s.w.asks("destroy").await;
        s.w.sign(&op.id).await.unwrap();
        s.w.until(400, "it goes", || there(&s) == 0).await;
        s.w.fine();
    });
}
#[test]
fn an_order_to_destroy_a_capture_does_not_outlive_a_restore() {
    paused(async {
        let mut l = Lab::new(76).await;
        l.begin("ann", "seeded", &[], false).await.unwrap();
        l.w.until(120, "the capture", || l.is(Stage::Done)).await;
        l.w.approver().await;
        let disks: Vec<Id> = l.rows().remove(0).disks.into_iter().map(|d| d.is).collect();
        l.drop("seeded").await;
        let op = l.w.asks("destroy").await;
        (0..3).for_each(|i| l.w.cut(i));
        l.w.sign(&op.id).await.unwrap();
        let ordered = |w: &World4| disks.iter().all(|d| w.want(d) == Some(VolumeWant::Destroyed));
        l.w.until(10, "the order", || ordered(&l.w)).await;
        let there = |w: &World4| {
            let on = |d: &Id| w.nodes.iter().any(|n| n.0.see(|s| s.content.contains_key(d)));
            disks.iter().filter(|d| on(d)).count()
        };
        assert_eq!(there(&l.w), disks.len());
        let backup = l.w.backup();
        l.w.restore(&backup).await;
        sleep_ms(2 * HOUR).await;
        assert_eq!(there(&l.w), disks.len());
        let op = l.w.asks("destroy").await;
        l.w.sign(&op.id).await.unwrap();
        l.w.until(120, "it goes", || there(&l.w) == 0 && l.rows().is_empty()).await;
        l.w.fine();
    });
}

async fn put<T: Row>(db: &Db, all: Vec<T>) {
    let mut tx = db.tx("test");
    all.into_iter().for_each(|r| tx.put(r));
    db.commit(tx).await.unwrap();
}
/// One signature for a whole plan. The backup is from after it, and nothing has gone yet; or from before it, and
/// everything went in the old installation.
#[test]
fn a_signature_for_a_plan_does_not_outlive_a_restore() {
    paused(async {
        for used in [false, true] {
            let mut w = World4::new(79, 1).await;
            w.approver().await;
            let one = |n| format!("---\nkind: Config\nname: c{n}\nspec: {{values: {{A: b}}}}\n");
            let many: String = (0..12).map(one).collect();
            w.apply(&(REST.to_owned() + &many)).await;
            w.ready(120, "Config/c11").await;
            w.apply(REST).await;
            let there = |w: &World4| {
                let all = w.core().db.view().of_kind("Config");
                all.iter().filter(|o| o.state == State::Wanted).count()
            };
            assert_eq!(there(&w), 13);
            let plans = crate::operations::plans_that_wait(&w.core().db.view());
            let id = format!("plan-{}", plans.into_keys().next().unwrap());
            let before = w.backup();
            sleep_ms(1_000).await;
            let old = w.signed(&id).await;
            let backup = if used {
                w.send(&old).await.unwrap();
                w.until(1_200, "they go", || there(&w) == 1).await;
                before
            } else {
                w.rests();
                w.send(&old).await.unwrap();
                w.backup()
            };

            w.restore(&backup).await;
            assert!(w.send(&old).await.is_err(), "it counts no second time");
            sleep_ms(2 * HOUR).await;
            assert_eq!(there(&w), 13, "nothing goes without a new signature");
            let new = w.signed(&id).await;
            w.send(&new).await.unwrap();
            w.until(1_200, "they go", || there(&w) == 1).await;
            w.fine();
        }
    });
}
/// Every kind of row, once for each case. What says nothing about a loss stays as it is.
#[test]
fn what_a_restore_takes_back() {
    paused(async {
        let m = Machine::new(77);
        let db = Db::new(Arc::new(m.store.clone()), m.world.clone());
        db.upgrade().await.unwrap();
        sleep_ms(1_000).await;
        let now = m.world.now();
        let given = OpKind::Permit { at: Some(now) };
        let asked = |question: &str, answer: Option<&str>| OpKind::Question {
            code: "DataMissing".into(),
            question: question.into(),
            answers: vec!["create-empty".into(), "look-again".into()],
            answer: answer.map(str::to_owned),
        };
        let one = |id: &str, kind: &OpKind| OpRow {
            rev: 0,
            id: id.into(),
            object: Id::from_parts(1, 1),
            label: "Volume/files".into(),
            step: "trash".into(),
            plan: "p".into(),
            loses: vec![],
            reason: String::new(),
            kind: kind.clone(),
            created: now,
            operation: false,
            asked: Default::default(),
            input: Value::Null,
            phase: Phase::Planned,
            ended: 0,
            result: String::new(),
            lost: vec![],
            signed_by: if *kind == given { vec!["ann".into()] } else { vec![] },
            used: false,
        };
        let half = OpKind::Permit { at: None };
        let all = vec![
            one("a-given", &given),
            OpRow { signed_by: vec!["ann".into()], ..one("b-one-of-two", &half) },
            OpRow { operation: true, phase: Phase::Running, ..one("c-runs", &given) },
            one("d-answered", &asked("empty?", Some("create-empty"))),
            one("e-ahead", &asked("", Some("create-empty"))),
            OpRow { used: true, ..one("f-used", &given) },
            one("g-plain", &OpKind::Plain),
            one("h-asked", &asked("empty?", None)),
        ];
        put(&db, all.clone()).await;
        let work = Work { waits: None, over: "too many".into(), ..Work::new(Id::from_parts(1, 1)) };
        put(&db, vec![work]).await;
        let (key, until) = ("k".to_owned(), now + HOUR);
        let s = SessionRow { rev: 0, key, person: "ann".into(), computer: None, since: now, until };
        put(&db, vec![s]).await;
        let (key, rule, token, what) = ("k".into(), "shop".into(), "7".into(), String::new());
        put(&db, vec![JobRow { rev: 0, key, rule, token, what, since: now, until }]).await;
        let mut tx = db.tx("root");
        nodes::token(&db.view(), &mut tx, "m2", BTreeMap::new(), false, None).unwrap();
        db.commit(tx).await.unwrap();
        sleep_ms(1_000).await;

        hold(&db, &from("b")).await.unwrap();
        let at = m.world.now();
        let is = |id: &str| db.view().row::<OpRow>(id);
        for id in ["a-given", "b-one-of-two"] {
            let op = is(id).unwrap();
            assert!(open(&op) && op.signed_by.is_empty() && op.created >= at, "{op:?}");
        }
        assert!(is("a-given").unwrap().created < is("b-one-of-two").unwrap().created, "the same order");
        let runs = is("c-runs").unwrap();
        assert!(runs.used && runs.phase == Phase::Running, "{runs:?}");
        assert_eq!(is("d-answered").unwrap().kind, asked("empty?", None));
        assert!(is("e-ahead").is_none());
        for old in &all[5..] {
            assert_eq!(OpRow { rev: 0, ..is(&old.id).unwrap() }, *old);
        }
        let v = db.view();
        assert_eq!(v.work(&Id::from_parts(1, 1)).over, "too many", "the brake holds");
        assert!(v.rows::<SessionRow>("").is_empty());
        assert!(v.rows::<JobRow>("")[0].until <= at && v.rows::<JobRow>("")[0].token == "7");
        assert!(v.rows::<TokenRow>("")[0].until <= at);

        // It died before the file of the restore was gone. Then a person has signed, and nothing is taken back twice.
        put(&db, vec![OpRow { rev: is("a-given").unwrap().rev, ..one("a-given", &given) }]).await;
        hold(&db, &from("b")).await.unwrap();
        assert_eq!(is("a-given").unwrap().kind, given);
        // A backup of an installation that was held itself.
        hold(&db, &from("c")).await.unwrap();
        assert!(open(&is("a-given").unwrap()));
        assert_eq!(crate::backup::held(&db.view()).unwrap().from.name, "c");
    });
}
/// Two rules for one restore: this one keeps the disk, and `newer` hears from the machine that it is gone already.
#[test]
fn a_disk_that_went_after_the_backup_is_not_signed_for_twice() {
    paused(async {
        let (mut w, volume, op) = begin(79).await;
        w.sign(&op.id).await.unwrap();
        let is = |w: &World4| w.nodes[0].0.see(|s| s.volumes[&volume].1);
        w.until(120, "in the trash", || is(&w) == VolumeIs::Trashed).await;
        w.pass(7 * 24 * HOUR).await;
        let op = w.asks("destroy").await;
        w.cut(0);
        w.sign(&op.id).await.unwrap();
        w.until(60, "the order", || w.want(&volume) == Some(VolumeWant::Destroyed)).await;
        let backup = w.backup();
        // Taken back, deleted again and signed for again. So the machine knows later orders than the backup.
        w.apply(&(REST.to_owned() + DISK)).await;
        w.until(60, "wanted", || matches!(w.want(&volume), Some(VolumeWant::Exists { .. }))).await;
        w.connect(0);
        w.until(120, "it is back", || is(&w) == VolumeIs::Ready).await;
        w.apply(REST).await;
        let op = w.asks("trash").await;
        w.sign(&op.id).await.unwrap();
        w.until(120, "in the trash", || is(&w) == VolumeIs::Trashed).await;
        w.pass(7 * 24 * HOUR).await;
        let op = w.asks("destroy").await;
        w.sign(&op.id).await.unwrap();
        w.until(120, "it goes", || is(&w) == VolumeIs::Destroyed).await;
        w.restore(&backup).await;
        w.until(7200, "nothing is left", || w.core().db.view().object(&volume).is_none()).await;
        assert!(w.ops().iter().all(|op| op.ended > 0 || op.object != volume), "{:?}", w.ops());
        w.fine();
    });
}
