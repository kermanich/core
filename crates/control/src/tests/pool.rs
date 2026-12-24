//! `spec15-test-environments.md`, sections 6 to 8.
use super::{
    cluster::{World4, files, program},
    *,
};
use crate::{
    capture::CaptureRow,
    db::{Intent, OpRow, Row, View, VolumeRow},
    gate::TrialFacts,
    mode,
    people::GrantRow,
    pool::{EnvRow, EnvStage, disk},
    world::sleep_ms,
};
use kermanich_model::{Loss, State};
use kermanich_proto::{
    cluster::{ClusterRequest, Role},
    engine::{Again, Call, Effect},
    env::{EnvReply, EnvRequest, EnvView, PatchOf, PoolView, Stage, Taken},
    mode::Says,
    node::{Phase, VolumeWant},
};

const SHOP: [&str; 4] = ["Secret/word", "StatefulService/db", "Volume/files", "Service/web"];

fn shop(more: &str) -> String {
    let uses =
        "[{ref: Volume/files, at: /data}, {ref: StatefulService/db, as: U_}, {ref: Secret/word, as: W_}]";
    let about = format!("  copies: 1\n  oneVersionOnly: true\n  uses: {uses}\n");
    let db = "  copies: 1\n  volumes: {data: {size: 1Gi, mount: /data}}\n";
    let word = "---\nkind: Secret\nname: word\nspec: {source: {generate: {keys: {word: {password: 20}}}}, access: [{to: Service/web}]}\n";
    let files = "---\nkind: Volume\nname: files\nspec: {size: 1Gi}\n";
    word.to_owned()
        + files
        + &program("StatefulService", "db", "db", db)
        + &program("Service", "web", "web", &about)
        + more
}
fn pool(ready: u32, most: u32) -> String {
    format!(
        "---\nkind: TestPool\nname: shop\nspec: {{capture: seeded, ready: {ready}, most: {most}, longest: 30m}}\n"
    )
}

struct Lab {
    w: World4,
}
impl Lab {
    /// The disks have 7 (db) and 5 (files) when they are captured.
    async fn new(seed: u64, ready: u32, most: u32) -> Lab {
        Lab::with(seed, "", &pool(ready, most)).await
    }
    /// `more`: what is captured beside the shop.
    async fn with(seed: u64, more: &str, pool: &str) -> Lab {
        let mut m = Machine::for_tests(seed).await;
        m.engines = vec![("postgres", Arc::new(super::shop::Postgres::default()))];
        let w = World4::of(m, 3).await;
        for n in &w.nodes {
            let plenty = kermanich_proto::node::Pool { bytes: 1 << 40, promised: 0, used: 2, held: None };
            n.0.state.lock().unwrap().pool = Some(plenty);
        }
        w.apply(&shop(more)).await;
        for l in SHOP {
            w.ready(200, l).await;
        }
        for label in ["Route/web", "Postgres/orders"] {
            if more.contains(&format!("kind: {}\n", label.split_once('/').unwrap().0)) {
                w.ready(200, label).await;
            }
        }
        let l = Lab { w };
        let mut tx = l.w.core().db.tx("test");
        for (who, role) in [
            ("test", Role::Owner),
            ("ann", Role::Owner),
            ("bob", Role::Developer),
            ("cid", Role::Developer),
            ("eve", Role::Developer),
        ] {
            let at = if who == "test" { "/" } else { "/x" };
            let (person, namespace, by) = (who.into(), at.into(), "root".into());
            tx.put(GrantRow { rev: 0, person, namespace, role, by, since: 0 });
        }
        l.w.core().db.commit(tx).await.unwrap();
        l.write("/x", 7, 5);
        let q = EnvRequest::Capture {
            namespace: "/x".into(),
            name: "seeded".into(),
            without: vec![],
            plan: false,
        };
        l.ask("ann", q).await.unwrap();
        l.w.until(120, "the capture", || l.captures().iter().any(|r| r.stage == Stage::Done)).await;
        l.write("/x", 100, 100);
        l.w.apply(&shop(&format!("{more}{pool}"))).await;
        l
    }
    fn captures(&self) -> Vec<CaptureRow> {
        self.view().rows("")
    }
    fn view(&self) -> crate::db::View {
        self.w.core().db.view()
    }
    async fn ask(&self, who: &str, q: EnvRequest) -> Result<Reply, Fault> {
        let (tx, _rx) = mpsc::channel(16);
        self.w.core().api.answer(who, Request::Env(q), &tx).await
    }
    async fn taken(&self, who: &str, q: EnvRequest) -> Result<Taken, Fault> {
        match self.ask(who, q).await? {
            Reply::Env(EnvReply::Taken(t)) => Ok(t),
            r => panic!("{r:?}"),
        }
    }
    async fn take(&self, who: &str, request: &str) -> Result<Taken, Fault> {
        let q = EnvRequest::Take {
            namespace: "/x".into(),
            pool: "shop".into(),
            request: request.into(),
            for_ms: 600_000,
        };
        self.taken(who, q).await
    }
    async fn has(&self, who: &str, request: &str) -> EnvView {
        for _ in 0..600 {
            if let Taken::Has(e) = self.take(who, request).await.unwrap() {
                return e;
            }
            sleep_ms(1_000).await;
        }
        self.show();
        panic!("{who} waits for ever");
    }
    async fn give(&self, who: &str, e: &str) {
        self.taken(who, EnvRequest::Reset { environment: e.into(), give: true }).await.unwrap();
    }
    async fn pools(&self) -> PoolView {
        match self.ask("ann", EnvRequest::Pools { namespace: None }).await.unwrap() {
            Reply::Env(EnvReply::Pools(mut l)) => l.remove(0),
            r => panic!("{r:?}"),
        }
    }
    fn envs(&self) -> Vec<EnvRow> {
        let mut l: Vec<EnvRow> = self.view().rows("");
        l.sort_by_key(|e| e.began);
        l
    }
    fn count(&self, s: EnvStage) -> usize {
        self.envs().iter().filter(|e| e.stage == s).count()
    }
    fn show(&self) {
        for e in self.envs() {
            println!("{} {:?} number {} {:?} {}", e.path, e.stage, e.number, e.lease, e.why);
        }
        for o in self.view().all_objects() {
            println!(
                "{} {} {:?} {:?}",
                self.view().path(&o.namespace),
                o.label(),
                o.state,
                o.condition("Ready")
            );
        }
    }
    async fn until(&self, seconds: u64, what: &str, f: impl Fn() -> bool) {
        for _ in 0..seconds * 2 {
            if f() {
                return;
            }
            sleep_ms(500).await;
        }
        self.show();
        panic!("{what}: not within {seconds} s");
    }
    async fn ready(&self, n: usize) {
        self.until(600, "ready", || self.count(EnvStage::Ready) == n).await;
    }
    fn object(&self, path: &str, label: &str) -> Option<kermanich_model::Object> {
        let v = self.view();
        v.named(&v.namespace_at(path)?.id, label)
    }
    fn disk(&self, path: &str, label: &str) -> VolumeRow {
        self.view().row(self.object(path, label).unwrap().id.as_str()).unwrap()
    }
    /// What a program wrote there. Only onto a disk that one has open.
    fn write(&self, path: &str, db: u64, files: u64) {
        for (label, n) in [("Volume/db-data-0", db), ("Volume/files", files)] {
            let r = self.disk(path, label);
            let node = self.w.nodes.iter().find(|n| n.0.id == r.node).unwrap();
            let mut s = node.0.state.lock().unwrap();
            let open = s
                .copies
                .values()
                .any(|c| c.phase == Phase::Running && c.a.volumes.iter().any(|m| m.volume == r.volume));
            assert!(open, "nobody has {label} of {path} open");
            s.content.insert(r.volume, n);
        }
    }
    fn read(&self, path: &str) -> [u64; 2] {
        ["Volume/db-data-0", "Volume/files"].map(|label| {
            let r = self.disk(path, label);
            let node = self.w.nodes.iter().find(|n| n.0.id == r.node).unwrap();
            node.0.see(|s| s.content.get(&r.volume).copied().unwrap_or(0))
        })
    }
    /// How many disks of environments lie on all machines, with bases.
    fn lie_there(&self) -> usize {
        let one = |n: &(super::node::FakeNode, JoinSet<()>, JoinSet<()>)| {
            n.0.see(|s| s.trials.values().map(|t| t.disks.len()).sum::<usize>())
        };
        self.w.nodes.iter().map(one).sum()
    }
    async fn patch(&self, who: &str, e: &str, label: &str, set: &[(&str, Value)]) -> Result<Reply, Fault> {
        let set = set.iter().map(|(p, v)| (p.split('.').map(String::from).collect(), v.clone())).collect();
        let what = PatchOf::Fields { namespace: e.into(), label: label.into(), set };
        self.ask(who, EnvRequest::Patch { what, for_ms: 0, plan: false }).await
    }
    fn unsigned(&self) -> Vec<OpRow> {
        self.view().rows("")
    }
}
const NOW: [u64; 2] = [7, 5];

impl Lab {
    fn mode(&self, m: Says) {
        *self.w.m.courier.mode.lock().unwrap() = Some(m);
    }
    fn env(&self, path: &str) -> Option<EnvRow> {
        self.envs().into_iter().find(|e| e.path == path)
    }
    /// Reset, and nobody has it.
    async fn back(&self, path: &str) {
        self.until(600, "it is back", || {
            self.env(path).is_some_and(|e| e.stage == EnvStage::Ready && e.lease.is_none())
        })
        .await;
    }
    async fn renew(&self, who: &str, path: &str) -> Result<Taken, Fault> {
        self.taken(who, EnvRequest::Renew { environment: path.into(), for_ms: 0 }).await
    }
    /// Adds what is in `more` to the environment, as a test does with files.
    async fn add(&self, who: &str, path: &str, more: &str) -> Result<Reply, Fault> {
        let files = files(&shop(&(pool(1, 2) + more))).into_iter().collect();
        let what = PatchOf::Into { files, target: "targets/dev".into(), environment: path.into() };
        self.ask(who, EnvRequest::Patch { what, for_ms: 0, plan: false }).await
    }
    async fn put<R: Row>(&self, r: R) {
        let mut tx = self.w.core().db.tx("test");
        tx.put(r);
        self.w.core().db.commit(tx).await.unwrap();
    }
}
const EXTRA: &str = "---\nkind: Volume\nname: extra\nspec: {size: 1Gi}\n";
fn code<T: std::fmt::Debug>(r: Result<T, Fault>) -> String {
    r.unwrap_err().code
}

#[test]
fn an_environment_is_as_new_for_everybody_who_takes_it() {
    paused(async {
        let l = Lab::new(1, 1, 2).await;
        l.ready(1).await;
        let e = l.has("ann", "a").await;
        assert_eq!(
            (e.namespace.as_str(), e.holder.as_str(), e.stage.as_str()),
            ("/x/shop-1", "ann", "Ready")
        );
        assert_eq!(l.read(&e.namespace), NOW);
        for label in SHOP {
            assert!(l.object(&e.namespace, label).unwrap().is_ready(), "{label}");
        }
        // The same question again is no second environment, and somebody else has to wait or gets another.
        assert_eq!(l.has("ann", "a").await.namespace, e.namespace);
        let b = l.has("bob", "b").await;
        assert_ne!(b.namespace, e.namespace);
        assert!(
            matches!(l.take("eve", "c").await.unwrap(), Taken::Waits { before: 0, .. }),
            "2 are the most"
        );

        for round in 1..4u64 {
            let before = l.disk(&e.namespace, "Volume/files");
            l.write(&e.namespace, 1_000 + round, 2_000 + round);
            l.patch(
                "ann",
                &e.namespace,
                "Service/web",
                &[
                    ("copies", 1.into()),
                    ("args", Value::List(vec!["other".into()])),
                    ("rollout.watch", "10s".into()),
                ],
            )
            .await
            .unwrap();
            l.until(60, "the patch", || {
                let web = l.object(&e.namespace, "Service/web").unwrap();
                let v = l.view();
                let runs = |c: &crate::db::CopyRow| {
                    v.template(&web.id, &c.version).is_some_and(|t| format!("{t:?}").contains("other"))
                };
                v.copies(&web.id).iter().any(|c| c.serves() && runs(c))
            })
            .await;
            // Later its copies are gone, and nobody could look it up any more.
            let web = l.object(&e.namespace, "Service/web").unwrap();
            let patched = l.view().copies(&web.id).into_iter().find(|c| c.serves()).unwrap().version;
            if round == 2 {
                // Now the patch is what the rollout would go back to.
                let mut stable = false;
                for _ in 0..60 {
                    let web = l.object(&e.namespace, "Service/web").unwrap();
                    let r = l.view().row::<crate::db::RolloutRow>(web.id.as_str()).unwrap();
                    stable = r.run.is_none() && r.stable.is_some();
                    if stable {
                        break;
                    }
                    sleep_ms(5_000).await;
                }
                assert!(stable, "the patch never became the stable version");
            }
            let q = EnvRequest::Reset { environment: e.namespace.clone(), give: false };
            l.taken("ann", q).await.unwrap();
            l.until(300, "as new", || {
                l.envs().iter().any(|x| x.path == e.namespace && x.stage == EnvStage::Ready)
            })
            .await;
            assert_eq!(l.read(&e.namespace), NOW, "what the test wrote is gone");
            let web = l.object(&e.namespace, "Service/web").unwrap();
            assert!(!format!("{:?}", web.spec).contains("other"), "{:?}", web.spec);
            // Neither its copies nor its rollout know the patch any more: nothing could go back to it.
            let v = l.view();
            assert!(!v.copies(&web.id).iter().any(|c| c.serves() && c.version == patched));
            let row = format!("{:?}", v.row::<crate::db::RolloutRow>(web.id.as_str()).unwrap());
            assert!(!row.contains(&patched), "the rollout still knows the patch {patched}: {row}");
            let after = l.disk(&e.namespace, "Volume/files");
            let number = |r: &VolumeRow| match &r.want {
                VolumeWant::Copy { mark, .. } => mark.number,
                w => panic!("{w:?}"),
            };
            assert_eq!(number(&after), number(&before) + 1);
        }
        // For each of the 4 disks the base and one copy. No signature was asked for.
        assert_eq!(l.lie_there(), 2 * 2 * 2);
        assert_eq!(l.unsigned().len(), 0, "{:?}", l.unsigned());
        // What the capture was made of has run all the time, and has its own data.
        assert_eq!(l.read("/x"), [100, 100]);
        l.give("ann", &e.namespace).await;
        l.give("bob", &b.namespace).await;
        l.w.fine();
    });
}

#[test]
fn whoever_waits_gets_the_next_one_and_a_lease_has_an_end() {
    paused(async {
        let l = Lab::new(2, 1, 1).await;
        let e = l.has("ann", "a").await.namespace;
        for (who, before) in [("bob", 0), ("cid", 1)] {
            let t = l.take(who, who).await.unwrap();
            assert!(matches!(t, Taken::Waits { before: b, .. } if b == before), "{who}: {t:?}");
        }
        assert_eq!(l.pools().await.waiting.len(), 2);
        // Nobody else gives it back, renews it or changes it.
        assert_eq!(code(l.renew("bob", &e).await), "NotYours");
        let q = EnvRequest::Reset { environment: e.clone(), give: true };
        assert_eq!(code(l.taken("bob", q).await), "NotYours");
        assert_eq!(code(l.patch("bob", &e, "Service/web", &[("copies", 1.into())]).await), "NotYours");
        l.write(&e, 1, 1);
        l.give("ann", &e).await;
        // Whoever asks no more has gone, and the one behind is next.
        assert_eq!(l.has("cid", "cid").await.namespace, e);
        assert_eq!(l.read(&e), NOW);

        // The test dies. Its time ends, and the next one finds nothing of it.
        l.write(&e, 2, 2);
        sleep_ms(600_000).await;
        l.back(&e).await;
        assert_eq!(l.read(&e), NOW);

        // Renewed again and again, and still not for ever.
        assert_eq!(l.has("eve", "e").await.namespace, e);
        for _ in 0..3 {
            sleep_ms(8 * 60_000).await;
            l.renew("eve", &e).await.unwrap();
        }
        assert_eq!(l.env(&e).unwrap().number, 4);
        sleep_ms(7 * 60_000).await;
        assert!(l.renew("eve", &e).await.is_err(), "30 minutes are over");
        l.back(&e).await;
        assert_eq!(l.unsigned().len(), 0);
        l.w.fine();
    });
}
#[test]
fn a_core_that_dies_in_a_reset_is_followed_by_one_that_ends_it() {
    for seed in 0..6 {
        paused(async move {
            let mut l = Lab::new(100 + seed, 1, 2).await;
            let e = l.has("ann", "a").await.namespace;
            l.write(&e, 1_000, 2_000);
            l.give("ann", &e).await;
            for _ in 0..4 {
                sleep_ms(l.w.m.world.below(2_500)).await;
                l.w.core = None;
                sleep_ms(l.w.m.world.below(2_000)).await;
                l.w.start();
                for i in 0..l.w.nodes.len() {
                    l.w.connect(i);
                }
            }
            l.back(&e).await;
            assert_eq!(l.read(&e), NOW);
            assert_eq!(l.env(&e).unwrap().number, 3, "one reset, and not two");
            assert_eq!(l.unsigned().len(), 0);
            l.w.fine();
        });
    }
}
#[test]
fn a_pool_that_makes_nothing_that_works_stops() {
    paused(async {
        let l = Lab::new(3, 0, 2).await;
        for n in &l.w.nodes {
            n.0.state.lock().unwrap().no_copies = "the disk says no".into();
        }
        l.w.apply(&shop(&pool(1, 2))).await;
        l.until(4_000, "it stops", || l.w.why("TestPool/shop").contains("3 environments in a row")).await;
        assert!(l.w.why("TestPool/shop").contains("the disk says no"), "{}", l.w.why("TestPool/shop"));
        l.until(600, "they leave", || l.envs().is_empty()).await;
        assert_eq!((l.lie_there(), l.unsigned().len()), (0, 0));
        sleep_ms(900_000).await;
        assert!(l.envs().is_empty(), "it goes on trying");
        // Repaired: new files of the pool begin anew.
        for n in &l.w.nodes {
            n.0.state.lock().unwrap().no_copies.clear();
        }
        l.w.apply(&shop(&pool(1, 3))).await;
        l.ready(1).await;
        l.w.fine();
    });
}
/// The disks of a machine that is gone for ever go with it. What was made on it is unfit, and nobody gets it.
#[test]
fn an_environment_on_a_lost_machine_is_thrown_away() {
    paused(async {
        let mut l = Lab::new(4, 1, 2).await;
        let e = l.has("ann", "a").await.namespace;
        let node = l.disk(&e, "Volume/files").node;
        let i = l.w.nodes.iter().position(|n| n.0.id == node).unwrap();
        l.w.power_off(i);
        let name = l.w.nodes[i].0.hello().name.clone();
        l.until(300, "it is lost", || l.w.state(i) == crate::nodes::NodeState::Lost).await;
        l.w.ask(ClusterRequest::ConfirmDead { name, boot: "b".into(), reason: "burnt".into() })
            .await
            .unwrap();
        l.until(4_000, "the environment goes", || l.env(&e).is_none()).await;
        // The volume that was captured lay there too, and asks its question. The environment has none.
        let v = l.view();
        let own = v.namespace_at("/x").unwrap().id;
        let asks: Vec<_> =
            l.unsigned().into_iter().filter(|o| v.object(&o.object).unwrap().namespace != own).collect();
        assert!(asks.is_empty(), "{asks:?}");
        let next = l.take("ann", "again").await.unwrap();
        if !matches!(next, Taken::Waits { .. }) {
            l.show();
            panic!("{next:?}");
        }
        l.w.fine();
    });
}

// ---- deleting ----

/// Every disk that goes here goes past the gate. While the mode is not clear it asks for a signature, and everything
/// else holds. Then each fact is taken away on its own.
#[test]
fn each_fact_that_is_missing_asks_for_a_signature() {
    paused(async {
        let l = Lab::new(5, 1, 1).await;
        let e = l.has("ann", "a").await.namespace;
        l.add("ann", &e, EXTRA).await.unwrap();
        l.until(100, "the new volume", || l.object(&e, "Volume/extra").is_some_and(|o| o.is_ready())).await;
        assert_eq!(l.lie_there(), 2 * 2 + 1);
        l.mode(Says::Production);
        // The pool goes, and with it what nobody has any more.
        l.w.apply(&shop("")).await;
        let i = EnvRequest::Reset { environment: e.clone(), give: true };
        let _ = l.ask("ann", i).await;
        let row = l.env(&e).unwrap();
        l.until(8_000, "it asks", || l.unsigned().len() >= 3).await;
        assert_eq!(l.lie_there(), 2 * 2 + 1, "nothing went");

        let v = l.view();
        let env = v.row::<EnvRow>(row.id.as_str()).unwrap();
        let test = mode::for_tests();
        for label in ["Volume/files", "Volume/db-data-0", "Volume/extra"] {
            let o = l.object(&e, label).unwrap();
            let holds = |f: Option<TrialFacts>| {
                let f = f.unwrap();
                let all = [f.made_by_pool, f.kept.map(|k| !k), f.used_up, f.closed, f.marked, f.origin];
                f.mode.is_some() && all.iter().all(|x| *x == Some(true))
            };
            let is = |v: &View| disk::facts(v, Some(&test), &o, "discard");
            assert!(holds(is(&v)), "{label}: {:?}", is(&v));
            assert!(!holds(disk::facts(&v, None, &o, "discard")), "the mode");
            assert!(disk::facts(&v, Some(&test), &o, "destroy").is_none(), "no other step");
            let r = v.row::<VolumeRow>(o.id.as_str()).unwrap();
            let with = |f: &dyn Fn(&mut VolumeRow)| {
                let mut r = r.clone();
                f(&mut r);
                r
            };
            let copies = |f: &'static dyn Fn(&mut kermanich_proto::disk::CopyIs)| {
                with(&|r| r.copies.iter_mut().flatten().for_each(f))
            };
            let rows = [
                ("no list of the machine", with(&|r| r.copies = None)),
                ("an answer to an earlier order", with(&|r| r.order += 1)),
                ("somebody may have it open", with(&|r| r.closed = None)),
                ("closed for somebody else", with(&|r| r.closed = Some(row.id.clone()))),
                ("the mark of another environment", copies(&|c| c.mark.environment = Id::from_parts(9, 9))),
                ("the mark of another installation", copies(&|c| c.mark.installation = "test-9-9".into())),
                ("another origin", copies(&|c| c.origin = "vol-somebody".into())),
                (
                    "a volume as any other",
                    with(&|r| {
                        r.want = VolumeWant::Exists {
                            bytes: 1 << 30,
                            filesystem: "ext4".into(),
                            first: false,
                            key: None,
                            snapshots: None,
                            take: 0,
                            from: None,
                            backup: None,
                            anew: None,
                        }
                    }),
                ),
            ];
            for (what, changed) in rows {
                let rev = || l.view().row::<VolumeRow>(o.id.as_str()).unwrap().rev;
                l.put(VolumeRow { rev: rev(), ..changed }).await;
                assert!(!holds(is(&l.view())), "{label}: {what}");
                l.put(VolumeRow { rev: rev(), ..r.clone() }).await;
            }
            let now = || l.view().row::<EnvRow>(env.id.as_str()).unwrap().rev;
            l.put(EnvRow { kept: true, rev: now(), ..env.clone() }).await;
            assert!(!holds(is(&l.view())), "{label}: somebody keeps it");
            l.put(EnvRow { stage: EnvStage::Ready, rev: now(), ..env.clone() }).await;
            assert_eq!(holds(is(&l.view())), label == "Volume/extra", "{label}: still in use");
            l.put(EnvRow { rev: now(), ..env.clone() }).await;
            assert!(holds(is(&l.view())), "{label}: as before");
        }
        // All hold again, so they go by themselves, and nobody has to sign what was asked.
        l.mode(Says::Test);
        l.until(1_000, "it is gone", || l.env(&e).is_none() && l.lie_there() == 0).await;
        assert_eq!(l.w.object("Capture/seeded").state, State::Wanted);
        l.w.fine();
    });
}
#[test]
fn a_volume_that_a_patch_adds_goes_alone_only_in_an_environment() {
    paused(async {
        let l = Lab::new(6, 1, 2).await;
        let e = l.has("ann", "a").await.namespace;
        l.add("ann", &e, EXTRA).await.unwrap();
        l.until(100, "the new volume", || l.object(&e, "Volume/extra").is_some_and(|o| o.is_ready())).await;
        // It is taken away by the patch, and by a reset.
        let q = || EnvRequest::DropPatch { namespace: e.clone(), number: None, plan: false };
        l.ask("ann", q()).await.unwrap();
        l.until(200, "it goes", || l.object(&e, "Volume/extra").is_none()).await;
        l.add("ann", &e, EXTRA).await.unwrap();
        l.until(100, "the new volume", || l.object(&e, "Volume/extra").is_some_and(|o| o.is_ready())).await;
        l.give("ann", &e).await;
        l.back(&e).await;
        assert!(l.object(&e, "Volume/extra").is_none());
        assert_eq!(l.unsigned().len(), 0, "{:?}", l.unsigned());

        // The same on an ordinary target.
        let all = files(&shop(&(pool(1, 2) + EXTRA))).into_iter().collect();
        let what = PatchOf::Files { files: all, target: "targets/dev".into() };
        l.ask("ann", EnvRequest::Patch { what, for_ms: 0, plan: false }).await.unwrap();
        l.w.ready(100, "Volume/extra").await;
        l.ask("ann", EnvRequest::DropPatch { namespace: "/x".into(), number: None, plan: false })
            .await
            .unwrap();
        l.until(200, "it asks", || !l.unsigned().is_empty()).await;
        sleep_ms(600_000).await;
        assert!(l.object("/x", "Volume/extra").is_some());
        l.w.fine();
    });
}
/// The database lies on a disk of the environment. Its engine would ask before it drops one, and nobody would answer.
#[test]
fn an_environment_with_a_database_leaves_without_a_question_unless_somebody_keeps_it() {
    paused(async {
        let more = "---\nkind: Postgres\nname: orders\nspec: {}\n";
        let l = Lab::with(8, more, &pool(1, 2)).await;
        let kept = l.has("ann", "a").await.namespace;
        l.taken("ann", EnvRequest::Keep { environment: kept.clone(), why: "bug 812".into() }).await.unwrap();
        let e = l.has("bob", "b").await.namespace;
        let [of_kept, db] = [&kept, &e].map(|e| l.object(e, "Postgres/orders").unwrap());
        assert!(of_kept.is_ready() && db.is_ready());
        // Also when a call was on its way, and nobody can say for an hour how it ended.
        let now = l.w.core().db.world.now();
        l.put(Intent {
            rev: 0,
            object: db.id.clone(),
            call: Call {
                step: "create-database".into(),
                effect: Effect::Create,
                again: Again::Never,
                target: None,
                loss: Loss::Nothing,
                longest_seconds: 60,
                request: Value::Null,
            },
            token: db.id.to_string(),
            fresh_name: "orders-1".into(),
            at: now,
            attempt: 0,
            spec: db.spec.clone(),
            handle: None,
            why: String::new(),
            after: now + 3_600_000,
            corrects: vec![],
            refused: false,
        })
        .await;
        let of_e: Vec<Id> = {
            let v = l.view();
            let at = v.namespace_at(&e).unwrap().id;
            v.in_namespace(&at).into_iter().filter(|o| o.kind == "Volume").map(|o| o.id).collect()
        };
        // The pool goes, and with it every environment that nobody keeps.
        l.w.apply(&shop(more)).await;
        let disks = || {
            let on = |n: &(super::node::FakeNode, JoinSet<()>, JoinSet<()>)| {
                n.0.see(|s| {
                    of_e.iter().filter_map(|id| s.trials.get(id)).map(|t| t.disks.len()).sum::<usize>()
                })
            };
            l.w.nodes.iter().map(on).sum::<usize>()
        };
        assert!(disks() > 0);
        l.until(900, "it is gone", || l.env(&e).is_none() && disks() == 0).await;
        assert_eq!(l.envs().iter().map(|e| e.path.as_str()).collect::<Vec<_>>(), [kept.as_str()]);
        let of_one = l.lie_there();
        assert!(l.view().object(&db.id).is_none() && l.view().row::<Intent>(db.id.as_str()).is_none());
        assert_eq!(l.unsigned().len(), 0, "{:?}", l.unsigned());

        // One that somebody keeps is a namespace as any other, and works on without the pool and after each commit.
        for label in ["Postgres/orders", "Service/web", "Volume/files"] {
            assert!(l.object(&kept, label).unwrap().is_ready(), "{label}");
        }
        // The pool is gone, and whoever kept it still finds it, with what it takes.
        l.until(60, "the pool is gone", || l.object("/x", "TestPool/shop").is_none()).await;
        let one = l.pools().await;
        assert_eq!((one.name.as_str(), one.environments.len()), ("", 1));
        let seen = &one.environments[0];
        assert_eq!((seen.namespace.as_str(), seen.keeper.as_str(), seen.kept), (kept.as_str(), "ann", true));
        assert_eq!(seen.bytes, 12 << 30, "10 GiB of the database, and two with 1");
        l.ask("ann", EnvRequest::DropEnvironment { environment: kept.clone() }).await.unwrap();
        l.until(200, "it asks", || l.unsigned().iter().any(|o| o.step == "drop-database")).await;
        sleep_ms(3_600_000).await;
        assert!(l.view().object(&of_kept.id).is_some());
        assert_eq!(l.lie_there(), of_one, "not a disk of it goes before somebody signs");
        l.w.fine();
    });
}
/// The step that asks is left out only for a database on a copy of this very environment. Everything else, and everything
/// that nobody can say, still asks.
#[test]
fn only_a_database_on_the_disks_of_its_environment_goes_with_them() {
    paused(async {
        let more = "---\nkind: Postgres\nname: orders\nspec: {}\n";
        let outside = "---\nkind: Secret\nname: admin\nspec: {source: {generate: {keys: {username: {password: 20}, \
                       password: {password: 20}}}}, onLoss: reissue, access: [{to: Postgres/crm}]}\n---\nkind: Postgres\n\
                       name: crm\nspec: {class: external, external: {host: db.example.com, database: crm, adminSecret: \
                       Secret/admin}}\n";
        let l = Lab::with(9, more, &pool(1, 2)).await;
        let asked = |label: &str, at: &str| {
            let id = l.object(at, label).map(|o| o.id);
            l.unsigned().iter().any(|o| Some(&o.object) == id.as_ref() && o.step == "drop-database")
        };
        let e = l.has("ann", "a").await.namespace;
        l.add("ann", &e, &format!("{more}{outside}")).await.unwrap();
        l.until(300, "a database of somebody else", || {
            l.object(&e, "Postgres/crm").is_some_and(|o| o.is_ready())
        })
        .await;
        // One of the four places does not say that this is an installation for tests.
        l.mode(Says::Production);
        l.w.apply(&shop(more)).await;
        let give = EnvRequest::Reset { environment: e.clone(), give: true };
        let _ = l.ask("ann", give).await;
        l.until(8_000, "both ask", || asked("Postgres/orders", &e) && asked("Postgres/crm", &e)).await;

        let (v, env) = (l.view(), l.env(&e).unwrap());
        let (orders, crm) = (l.object(&e, "Postgres/orders").unwrap(), l.object(&e, "Postgres/crm").unwrap());
        let goes = |v: &View, o: &kermanich_model::Object| crate::pool::goes_with_its_disks(v, o, false);
        assert!(goes(&v, &orders) && !goes(&v, &crm));
        let disk = l.object(&e, "Volume/pg-data").unwrap();
        let r = v.row::<VolumeRow>(disk.id.as_str()).unwrap();
        let VolumeWant::Copy { mark, .. } = &r.want else { panic!("{:?}", r.want) };
        let other = |f: &dyn Fn(&mut kermanich_proto::disk::Mark)| {
            let mut m = mark.clone();
            f(&mut m);
            VolumeWant::CopyGone { mark: m, from: kermanich_proto::disk::Source::Nothing }
        };
        let wants = [
            ("of another environment", other(&|m| m.environment = Id::from_parts(9, 9))),
            ("of another pool", other(&|m| m.pool = Id::from_parts(9, 9))),
            ("of another installation", other(&|m| m.installation = "test-9-9".into())),
            ("a volume as any other", VolumeWant::Released),
        ];
        for (what, want) in wants {
            let rev = || l.view().row::<VolumeRow>(disk.id.as_str()).unwrap().rev;
            l.put(VolumeRow { rev: rev(), want, ..r.clone() }).await;
            assert!(!goes(&l.view(), &orders), "{what}");
            l.put(VolumeRow { rev: rev(), ..r.clone() }).await;
        }
        let now = || l.view().row::<EnvRow>(env.id.as_str()).unwrap().rev;
        for (what, row) in [
            ("somebody keeps it", EnvRow { kept: true, ..env.clone() }),
            ("it does not leave", EnvRow { stage: EnvStage::Ready, ..env.clone() }),
        ] {
            l.put(EnvRow { rev: now(), ..row }).await;
            assert!(!goes(&l.view(), &orders), "{what}");
        }
        // Nobody knows the environment, or which disks are below the database.
        let drop = async |f: &dyn Fn(&mut crate::db::Tx)| {
            let mut tx = l.w.core().db.tx("test");
            f(&mut tx);
            l.w.core().db.commit(tx).await.unwrap();
        };
        let row = l.view().row::<EnvRow>(env.id.as_str()).unwrap();
        drop(&|tx| tx.drop_row(row.clone())).await;
        assert!(!goes(&l.view(), &orders), "no row of the environment");
        l.put(EnvRow { rev: 0, ..env.clone() }).await;
        let row = l.view().row::<VolumeRow>(disk.id.as_str()).unwrap();
        drop(&|tx| tx.drop_row(row.clone())).await;
        assert!(!goes(&l.view(), &orders), "no row of the disk");
        l.put(VolumeRow { rev: 0, ..r.clone() }).await;
        assert!(goes(&l.view(), &orders), "as before");
        let captured =
            kermanich_model::Object { state: State::Retiring, ..l.object("/x", "Postgres/orders").unwrap() };
        assert!(!goes(&l.view(), &captured), "the one that was captured");

        // All say so again. Ours goes, and the one on the server of somebody else stays, is seen, and asks.
        l.mode(Says::Test);
        l.until(1_000, "ours is gone", || l.view().object(&orders.id).is_none()).await;
        sleep_ms(3_600_000).await;
        assert!(asked("Postgres/crm", &e) && l.env(&e).unwrap().stage == EnvStage::Leaving);
        assert_eq!(l.unsigned().iter().filter(|o| o.step == "drop-database").count(), 1);
        // The captured one asks in a test installation as everywhere.
        l.w.apply(&shop("")).await;
        l.until(200, "it asks", || asked("Postgres/orders", "/x")).await;
        sleep_ms(3_600_000).await;
        assert!(l.object("/x", "Postgres/orders").is_some());
        l.w.fine();
    });
}
#[test]
fn whoever_keeps_one_keeps_its_data_until_somebody_signs() {
    paused(async {
        let l = Lab::new(7, 1, 2).await;
        let e = l.has("ann", "a").await.namespace;
        l.write(&e, 11, 12);
        let q = EnvRequest::Keep { environment: e.clone(), why: "bug 812".into() };
        let own = l.has("bob", "b").await.namespace;
        let of_bob = EnvRequest::Keep { environment: own.clone(), why: String::new() };
        assert_eq!(code(l.taken("bob", of_bob).await), "NotAllowed", "only an operator, also one's own");
        l.give("bob", &own).await;
        l.taken("ann", q).await.unwrap();
        let db = l.object(&e, "StatefulService/db").unwrap();
        assert_eq!(crate::pool::copied_from(&l.view(), &db), None, "it stands for itself now");
        // The pool makes another one, and has nothing to do with this one any more.
        l.until(600, "another one", || l.envs().iter().filter(|e| !e.kept && e.lease.is_none()).count() == 1)
            .await;
        sleep_ms(3_600_000).await;
        assert_eq!(l.read(&e), [11, 12]);
        assert!(l.object(&e, "Service/web").unwrap().is_ready());
        assert_eq!(l.unsigned().len(), 0);
        l.ask("ann", EnvRequest::DropEnvironment { environment: e.clone() }).await.unwrap();
        l.until(200, "it asks", || !l.unsigned().is_empty()).await;
        sleep_ms(600_000).await;
        assert_eq!(l.read(&e), [11, 12], "without a signature");
        l.w.fine();
    });
}
/// Files that are suddenly empty stop nobody who tests.
#[test]
fn a_pool_whose_delete_waits_for_a_signature_goes_on() {
    paused(async {
        let l = Lab::new(14, 1, 3).await;
        let e = l.has("bob", "b").await.namespace;
        l.ready(2).await;
        l.w.apply("kind: Config\nname: rest\nspec: {values: {A: b}}\n").await;
        sleep_ms(120_000).await;
        assert!(!l.unsigned().is_empty(), "somebody is asked");
        l.write(&e, 21, 22);
        l.give("bob", &e).await;
        for n in 0..3 {
            let next = l.has("cid", &format!("c{n}")).await.namespace;
            assert_eq!(l.read(&next), [7, 5], "as it was captured");
            l.give("cid", &next).await;
        }
        assert!(l.object("/x", "TestPool/shop").is_some_and(|o| o.state == State::Wanted));
        l.w.fine();
    });
}
/// What somebody has stays until their time is over, and then the whole pool goes without a signature.
#[test]
fn a_pool_that_is_deleted_waits_for_those_who_have_one() {
    paused(async {
        let l = Lab::new(12, 1, 3).await;
        let e = l.has("bob", "b").await.namespace;
        l.ready(2).await;
        l.w.apply(&shop("")).await;
        l.until(300, "the idle one goes", || l.envs().len() == 1).await;
        assert_eq!(code(l.take("cid", "c").await), "Leaving");
        // Whoever asks again after an answer that was lost still has it.
        assert_eq!(l.has("bob", "b").await.namespace, e);
        l.write(&e, 21, 22);
        sleep_ms(120_000).await;
        assert_eq!(l.read(&e), [21, 22]);
        l.until(1_200, "all of it", || l.envs().is_empty() && l.object("/x", "TestPool/shop").is_none())
            .await;
        assert_eq!((l.lie_there(), l.unsigned().len()), (0, 0));
        assert!(l.view().namespace_at(&e).is_none());
        l.w.fine();
    });
}
/// One of the four places cannot be read. No disk is made and none goes, and all goes on as soon as it can be read again.
#[test]
fn while_the_mode_is_unclear_everything_stays() {
    paused(async {
        let l = Lab::new(13, 1, 2).await;
        let e = l.has("ann", "a").await.namespace;
        l.ready(2).await;
        l.write(&e, 31, 32);
        *l.w.m.courier.mode.lock().unwrap() = None;
        let q = EnvRequest::Reset { environment: e.clone(), give: true };
        l.ask("ann", q).await.unwrap();
        l.w.apply(&shop(&pool(0, 1))).await;
        let before = l.lie_there();
        sleep_ms(3_600_000).await;
        assert_eq!(l.lie_there(), before, "no disk came or went");
        assert_eq!(code(l.take("bob", "b").await), "NotATestInstallation");
        assert!(!l.unsigned().is_empty(), "until then only a signature could throw it away");
        l.mode(Says::Test);
        l.until(1_200, "it goes on", || l.count(EnvStage::Ready) <= 1 && l.lie_there() <= 4).await;
        l.w.fine();
    });
}
/// Whoever may not see a namespace does not hear of its pool, and only a developer takes one.
#[test]
fn who_may_do_what() {
    paused(async {
        let l = Lab::new(14, 1, 2).await;
        for (who, at) in [("vic", "/x"), ("other", "/y")] {
            let (person, namespace, by) = (who.into(), at.into(), "root".into());
            let role = if who == "vic" { Role::Viewer } else { Role::Owner };
            l.put(GrantRow { rev: 0, person, namespace, role, by, since: 0 }).await;
        }
        let e = l.has("bob", "b").await.namespace;
        let pools = |who: &'static str| {
            let l = &l;
            async move {
                match l.ask(who, EnvRequest::Pools { namespace: None }).await.unwrap() {
                    Reply::Env(EnvReply::Pools(p)) => p.len(),
                    r => panic!("{r:?}"),
                }
            }
        };
        assert_eq!((pools("vic").await, pools("other").await), (1, 0));
        for who in ["vic", "other"] {
            assert_eq!(code(l.take(who, "t").await), "NotAllowed", "{who}");
            for give in [true, false] {
                let q = EnvRequest::Reset { environment: e.clone(), give };
                assert!(l.taken(who, q).await.is_err(), "{who}");
            }
            assert!(l.renew(who, &e).await.is_err(), "{who}");
            let q = EnvRequest::DropEnvironment { environment: e.clone() };
            assert_eq!(code(l.ask(who, q).await), "NotAllowed", "{who}");
            assert!(l.patch(who, &e, "Service/web", &[("copies", 1.into())]).await.is_err(), "{who}");
        }
        assert!(l.env(&e).unwrap().lease.is_some_and(|l| l.who == "bob"));
        l.w.fine();
    });
}
/// The rows of section 9: what counts is who has the environment, and not what one may do in the shop.
#[test]
fn a_tester_does_everything_in_what_they_have_and_nothing_elsewhere() {
    paused(async {
        let l = Lab::new(16, 1, 2).await;
        for (who, role) in [("tim", Role::Tester), ("tam", Role::Tester), ("ops", Role::Operator)] {
            let (person, namespace, by) = (who.into(), "/x".into(), "root".into());
            l.put(GrantRow { rev: 0, person, namespace, role, by, since: 0 }).await;
        }
        let e = l.has("tim", "t").await.namespace;
        let may = |who: &str, at: &str| -> String {
            let (n, label) = (|| at.to_owned(), || "Service/web".to_owned());
            let secret = Request::SetSecret { namespace: n(), name: "word".into(), keys: vec![] };
            let all = [
                Request::Exec {
                    namespace: n(),
                    label: label(),
                    container: None,
                    command: vec!["env".into()],
                    input: vec![],
                    copy: None,
                    terminal: None,
                    more: false,
                },
                Request::Connect { namespace: n(), label: label(), port: None, copy: None, look: false },
                Request::Operate { namespace: n(), label: label(), operation: "restart".into() },
                secret,
                Request::Run { namespace: n(), job: "j".into(), parameters: vec![] },
            ];
            let one = |q| match crate::people::check(&l.view(), who, &q) {
                Ok(()) => 'y',
                Err(f) if f.code == "NotYours" => 'o',
                Err(f) if f.code == "NotTaken" => '-',
                Err(f) => {
                    assert_eq!(f.code, "NotAllowed");
                    'n'
                }
            };
            all.into_iter().map(one).collect()
        };
        // exec, connect, restart, a value for a secret, a job
        for (who, here, shop) in [
            ("tim", "yyyyy", "nnnnn"),
            ("tim (key)", "yyyyy", "nnnnn"),
            ("tam", "ooooo", "nnnnn"),
            ("bob", "ooooo", "nnnny"),
            ("ops", "nyyyy", "nyyyy"),
            ("ann", "yyyyy", "yyyyy"),
        ] {
            assert_eq!((may(who, &e).as_str(), may(who, "/x").as_str()), (here, shop), "{who}");
            assert_eq!(may(who, &format!("{e}/below")), here, "{who}");
            assert_eq!(may(who, &format!("{e}0")), shop, "{who}: another name that begins the same");
        }
        let copies = [("copies", Value::from(1))];
        assert_eq!(code(l.patch("tim", "/x", "Service/web", &copies).await), "NotAllowed");
        assert_eq!(code(l.patch("tam", &e, "Service/web", &copies).await), "NotYours");
        let args = [("args", Value::List(vec!["other".into()]))];
        l.patch("tim", &e, "Service/web", &args).await.unwrap();
        l.add("tim", &e, EXTRA).await.unwrap();
        l.w.until(60, "a disk of the test", || l.object(&e, "Volume/extra").is_some_and(|o| o.is_ready()))
            .await;
        // It would take room until somebody signs.
        let q = EnvRequest::Keep { environment: e.clone(), why: "a fault".into() };
        assert_eq!(code(l.ask("tim", q).await), "NotAllowed");

        // The value of the capture, which its programs have. The one of the shop is nobody's business.
        let shown = async |who: &str, at: &str, label: &str, key: &str| {
            let q = EnvRequest::Secret { namespace: at.into(), label: label.into(), key: key.into() };
            match l.ask(who, q).await {
                Ok(Reply::Env(EnvReply::Secret(h))) => String::from_utf8(h.reveal().to_vec()).unwrap(),
                r => code(r),
            }
        };
        let is = l.captures()[0].secrets[0].is.secret.to_string();
        assert_eq!(shown("tim", &e, "Secret/word", "word").await, is);
        assert_eq!(shown("ann", &e, "Secret/word", "word").await, is);
        for (who, at, label, key, why) in [
            ("tam", e.as_str(), "Secret/word", "word", "NotYours"),
            ("ops", &e, "Secret/word", "word", "NotAllowed"),
            ("tim", "/x", "Secret/word", "word", "NotInEnvironment"),
            ("ann", "/x", "Secret/word", "word", "NotInEnvironment"),
            ("tim", &e, "Secret/word", "other", "NotFound"),
            ("tim", &e, "Service/web", "word", "NotFound"),
        ] {
            assert_eq!(shown(who, at, label, key).await, why, "{who} {at} {label} {key}");
        }

        // Somebody takes the role away in the middle of it.
        let g = l.view().rows::<GrantRow>("").into_iter().find(|g| g.person == "tim").unwrap();
        l.put(GrantRow { role: Role::Viewer, ..g.clone() }).await;
        assert_eq!(
            (may("tim", &e).as_str(), code(l.renew("tim", &e).await).as_str()),
            ("nnnnn", "NotAllowed")
        );
        let g = l.view().rows::<GrantRow>("").into_iter().find(|g| g.person == "tim").unwrap();
        l.put(GrantRow { role: Role::Tester, ..g }).await;
        l.give("tim", &e).await;
        assert_eq!((may("tim", &e).as_str(), may("bob", &e).as_str()), ("-----", "-----"), "it is over");
        l.back(&e).await;
        assert!(l.object(&e, "Volume/extra").is_none());
        l.w.fine();
    });
}
/// Two jobs of one rule. Each has an environment of its own, and its key as long as it needs it.
#[test]
fn a_job_of_ci_tests_in_an_environment_of_its_own() {
    use crate::ci::{JobRow, RuleRow};
    use kermanich_proto::{
        ci::{Forge, GITHUB, Rule},
        tls::PublicKey,
    };
    const MINUTE: u64 = 60_000;
    paused(async {
        let l = Lab::new(17, 1, 2).await;
        let is = Rule {
            name: "shop".into(),
            forge: Forge::GitHub,
            issuer: GITHUB.into(),
            project: "acme/shop".into(),
            number: 4711,
            event: Some("pull_request".into()),
            branch: None,
            environment: None,
            protected: false,
            namespaces: vec!["/x".into()],
            role: Role::Tester,
        };
        l.put(RuleRow { rev: 0, name: "shop".into(), is, by: "root".into(), since: 0 }).await;
        let now = || l.w.core().db.world.now();
        // Two keys that are alike in the beginning: once a name had 8 letters of `SHA256:…`, and so one of the hash.
        let old = |k: &PublicKey| k.fingerprint()[..8].to_owned();
        let all: Vec<_> = (0..17).map(|n| PublicKey([n; 32])).collect();
        let pair = |a: &PublicKey| all.iter().find(|b| *b != a && old(b) == old(a)).map(|b| (*a, *b));
        let (first, second) = all.iter().find_map(pair).expect("17 keys and 16 letters");
        let keys = [first, second];
        for (token, key) in ["1", "2"].into_iter().zip(&keys) {
            let (rule, what) = ("shop".into(), String::new());
            let (since, until) = (now(), now() + 15 * MINUTE);
            l.put(JobRow { rev: 0, key: key.fingerprint(), rule, token: token.into(), what, since, until })
                .await;
        }
        let who = |i: usize| crate::people::by_key(&l.view(), &keys[i], now());
        let (one, two) = (who(0).unwrap(), who(1).unwrap());
        // 128 bits, because the name says whose an environment is.
        assert_eq!(one, format!("shop {} (ci)", &keys[0].fingerprint()["SHA256:".len()..][..32]));
        assert_ne!(one, two);
        let e = l.has(&one, "a").await.namespace;
        assert_eq!(code(l.renew(&two, &e).await), "NotYours");
        assert_eq!(code(l.patch(&two, &e, "Service/web", &[("copies", 1.into())]).await), "NotYours");
        for give in [true, false] {
            let q = EnvRequest::Reset { environment: e.clone(), give };
            assert_eq!(code(l.ask(&two, q).await), "NotYours", "give {give}");
        }
        assert!(l.env(&e).unwrap().lease.is_some(), "it is still with the first one");
        assert_eq!(code(l.patch(&one, "/x", "Service/web", &[("copies", 1.into())]).await), "NotAllowed");
        for _ in 0..3 {
            sleep_ms(9 * MINUTE).await;
            let q = EnvRequest::Renew { environment: e.clone(), for_ms: 10 * MINUTE };
            l.taken(&one, q).await.unwrap();
        }
        assert_eq!(who(0).as_ref(), Some(&one), "it has an environment");
        assert_eq!(who(1), None, "its 15 minutes are over, and it had nothing");
        l.give(&one, &e).await;
        // Time for the next file of tests, and not for ever.
        sleep_ms(10 * MINUTE).await;
        assert_eq!(who(0).as_ref(), Some(&one));
        sleep_ms(6 * MINUTE).await;
        assert_eq!(who(0), None);
        l.w.fine();
    });
}
/// A test may break what it holds, and nobody is called for it. The rules of the shop call nobody a second time either.
#[test]
fn nobody_is_woken_for_an_environment() {
    paused(async {
        let api = program("Service", "api", "api", "").replace("to: web}", "to: web, protocol: http}");
        let rule =
            api + "---\nkind: Alert\nname: slow\nspec: {about: Service/api, check: {errorRate: {max: 1%}}}\n";
        let l = Lab::with(15, &rule, &pool(1, 2)).await;
        let e = l.has("ann", "a").await.namespace;
        assert!(l.object("/x", "Alert/slow").is_some() && l.object(&e, "Alert/slow").is_none());
        let bad = program("Service", "bad", "broken", "");
        l.w.apply(&shop(&format!("{rule}{}{bad}", pool(1, 2)))).await;
        l.add("ann", &e, &format!("{rule}{bad}")).await.unwrap();
        for _ in 0..3 {
            sleep_ms(8 * 60_000).await;
            l.renew("ann", &e).await.unwrap();
        }
        assert!(!l.object(&e, "Service/bad").unwrap().is_ready());
        let all: Vec<String> = crate::alerts::list(&l.view()).into_iter().map(|a| a.name).collect();
        assert_eq!(all, ["ready:/x/Service/bad"], "the same in the shop is told");
        l.w.fine();
    });
}
#[test]
fn production_makes_no_environment() {
    paused(async {
        let l = Lab::new(8, 0, 2).await;
        l.mode(Says::Production);
        l.w.apply(&shop(&pool(1, 3))).await;
        sleep_ms(600_000).await;
        assert!(l.envs().is_empty());
        assert_eq!(code(l.take("ann", "a").await), "NotATestInstallation");
        assert_eq!((l.lie_there(), l.unsigned().len()), (0, 0));
    });
    // A real one refuses the files, with the line.
    paused(async {
        let w = World4::new(8, 1).await;
        let files = files(&shop(&pool(1, 3)));
        let e = w.core().apply(&files, "targets/dev").await.unwrap_err();
        assert!(format!("{e:?}").contains("only in an installation for tests"), "{e:?}");
        // The command line asks for the list first, so this is what a person reads there.
        let (tx, _rx) = mpsc::channel(16);
        let q = Request::Env(EnvRequest::Pools { namespace: None });
        assert_eq!(code(w.core().api.answer("ann", q, &tx).await), "NotATestInstallation");
    });
}

// ---- secrets, files and the capture ----

#[test]
fn an_environment_refers_to_the_secrets_of_the_capture() {
    paused(async {
        let l = Lab::new(9, 1, 2).await;
        let e = l.has("ann", "a").await.namespace;
        let is = l.captures()[0].secrets[0].is.clone();
        let word = l.object(&e, "Secret/word").unwrap();
        assert_eq!(crate::courier::reference(&word), Some(is.clone()));
        // An engine hears which object was captured, also for a part of another one, and only here.
        for label in ["StatefulService/db", "Volume/db-data-0"] {
            let (here, there) = (l.object(&e, label).unwrap(), l.object("/x", label).unwrap());
            assert_eq!(crate::pool::copied_from(&l.view(), &here), Some(there.id.clone()), "{label}");
            assert_eq!(crate::pool::copied_from(&l.view(), &there), None, "{label}");
        }
        let (tx, _rx) = mpsc::channel(16);
        let q = Request::SetSecret { namespace: e.clone(), name: "word".into(), keys: vec![] };
        assert_eq!(code(l.w.core().api.answer("ann", q, &tx).await), "InEnvironment");
        // While something needs it, the capture stays, and so do its values.
        let drop = || EnvRequest::DropCapture { namespace: "/x".into(), name: "seeded".into() };
        assert_eq!(code(l.ask("ann", drop()).await), "InUse");
        l.give("ann", &e).await;
        l.w.apply(&shop("")).await;
        l.until(1_000, "all go", || l.envs().is_empty() && l.object("/x", "TestPool/shop").is_none()).await;
        assert!(l.w.m.courier.there.lock().unwrap().contains(&is), "the capture still has it");
        l.ask("ann", drop()).await.unwrap();
        l.w.fine();
    });
}
#[test]
fn routes_get_names_of_their_own_and_schedules_are_off() {
    paused(async {
        const MORE: &str = "---\nkind: Route\nname: web\nspec: {hosts: [shop.example.com], to: Service/web}\n\
            ---\nkind: Job\nname: nightly\nspec: {schedule: {cron: \"* * * * *\"}, pod: {containers: {main: {image: \
            \"registry.example.com/n@sha256:HEX\", args: [once], resources: {cpu: 10m, memory: 16Mi}}}}}\n";
        let more = MORE.replace("HEX", &"a".repeat(64));
        // Two environments cannot both have the name of the shop.
        let l = Lab::with(10, &more, &pool(2, 2)).await;
        l.until(100, "it says so", || {
            l.w.object("TestPool/shop").condition("Ready").is_some_and(|c| c.reason == "NoCapture")
        })
        .await;
        assert_eq!(l.envs().len(), 0);
        let named = pool(2, 2).replace("ready: 2", "ready: 2, hosts: \"{name}-{env}.test.example.com\"");
        l.w.apply(&shop(&format!("{more}{named}"))).await;
        l.ready(2).await;
        let mut hosts = vec![];
        for e in l.envs() {
            let r = l.object(&e.path, "Route/web").unwrap();
            hosts
                .push(r.spec.get("hosts").and_then(Value::as_list).unwrap()[0].as_text().unwrap().to_owned());
            assert!(l.object(&e.path, "Job/nightly").unwrap().spec.get("schedule").is_none());
        }
        hosts.sort();
        assert_eq!(hosts, ["web-shop-1.test.example.com", "web-shop-2.test.example.com"]);
        // The one that was captured keeps both.
        assert!(l.object("/x", "Job/nightly").unwrap().spec.get("schedule").is_some());
        l.w.fine();
    });
}
/// First nobody makes any more, then those go that nobody has, and at last one after the other that somebody has.
#[test]
fn a_full_disk_ends_environments_before_volumes_fail() {
    paused(async {
        let l = Lab::new(11, 1, 4).await;
        let (a, b) = (l.has("ann", "a").await.namespace, l.has("bob", "b").await.namespace);
        l.ready(3).await;
        let node = l.disk("/x", "Volume/files").node;
        let i = l.w.nodes.iter().position(|n| n.0.id == node).unwrap();
        let full = |used| {
            let p = kermanich_proto::node::Pool { bytes: 1 << 40, promised: 0, used, held: None };
            l.w.nodes[i].0.state.lock().unwrap().pool = Some(p);
        };
        full(kermanich_proto::disk::CROWDED);
        sleep_ms(10_000).await;
        let c = l.has("cid", "c").await.namespace;
        sleep_ms(300_000).await;
        assert_eq!(l.envs().len(), 3, "no new one is made");
        let why = || {
            let v = l.view();
            let pool = l.object("/x", "TestPool/shop").unwrap();
            let all = crate::why::why(&v, &pool, l.w.core().db.world.now());
            all.into_iter().find(|w| w.what == "TestPool/shop").unwrap()
        };
        assert!(why().cause.contains("70 % full, so no environment is made"), "{:?}", why());
        assert!(why().next.starts_with("give that machine a larger disk for volumes"), "{:?}", why());
        l.give("cid", &c).await;
        l.ready(3).await;
        full(kermanich_proto::disk::NEARLY_FULL);
        l.until(600, "the idle one goes", || l.envs().len() == 2).await;
        sleep_ms(200_000).await;
        assert!(l.env(&a).is_some() && l.env(&b).is_some(), "whoever has one keeps it");
        // Its time does not end by itself in this test.
        l.taken("bob", EnvRequest::Renew { environment: b.clone(), for_ms: 1_800_000 }).await.unwrap();
        full(kermanich_proto::disk::FULL);
        l.until(60, "the first one ends", || l.env(&a).is_none_or(|e| e.lease.is_none())).await;
        assert!(l.env(&b).unwrap().lease.is_some(), "one at a time");
        let e = l.taken("ann", EnvRequest::Renew { environment: a.clone(), for_ms: 0 }).await.unwrap_err();
        assert!(e.text.contains("85 % full"), "{e:?}");
        full(10);
        l.until(900, "it is made again", || l.count(EnvStage::Ready) == 2).await;
        assert!(l.env(&b).unwrap().lease.is_some());
        assert_eq!(l.unsigned().len(), 0, "{:?}", l.unsigned());
        l.w.fine();
    });
}

/// Each of the two disks counts with 1 GiB for the base, one for the copy, and one more while it is reset.
#[test]
fn no_more_environments_are_made_than_can_be_reset() {
    paused(async {
        let l = Lab::new(12, 1, 4).await;
        let node = l.disk("/x", "Volume/files").node;
        let i = l.w.nodes.iter().position(|n| n.0.id == node).unwrap();
        let on = l.captures()[0].disks.iter().filter(|d| d.node == node).count() as u64;
        let free = |gib: u64| {
            let p = kermanich_proto::node::Pool {
                bytes: 100 << 30,
                promised: (100 - gib) << 30,
                used: 2,
                held: None,
            };
            l.w.nodes[i].0.state.lock().unwrap().pool = Some(p);
        };
        let said = || {
            let why = l.view().named(l.envs()[0].target(), "TestPool/shop");
            let pool = why.or_else(|| l.object("/x", "TestPool/shop")).unwrap();
            format!("{:?}", pool.condition("Ready"))
        };
        l.ready(1).await;
        // As after a restart of the core, when no machine has said anything yet.
        l.w.nodes[i].0.state.lock().unwrap().pool = None;
        sleep_ms(120_000).await;
        let a = l.has("ann", "a").await.namespace;
        for _ in 0..24 {
            assert!(matches!(l.take("bob", "b").await.unwrap(), Taken::Waits { .. }));
            sleep_ms(5_000).await;
        }
        assert_eq!(l.envs().len(), 1, "nobody knows whether there is room");
        assert!(said().contains("has not said yet how much room it has"), "{}", said());
        assert!(said().contains(crate::driver::BY_ITSELF), "nobody has to do anything: {}", said());
        free(3 * on - 1);
        for _ in 0..60 {
            sleep_ms(5_000).await;
            l.take("bob", "b").await.unwrap();
        }
        assert_eq!(l.envs().len(), 1, "there would be no room to reset it");
        let said = said();
        assert!(said.contains(&format!("needs {} MiB", 3 * 1024 * on)), "{said}");
        assert!(said.contains("or make a capture with smaller disks"), "{said}");
        free(3 * on);
        let b = l.has("bob", "b").await.namespace;
        assert_ne!(a, b);
        l.w.fine();
    });
}

/// A machine says only every 100 s what it has promised. Meanwhile the core counts what it has ordered itself.
#[test]
fn an_old_answer_of_the_machine_is_no_room() {
    paused(async {
        let l = Lab::new(13, 1, 4).await;
        let node = l.disk("/x", "Volume/files").node;
        let i = l.w.nodes.iter().position(|n| n.0.id == node).unwrap();
        let on = l.captures()[0].disks.iter().filter(|d| d.node == node).count() as u64;
        // For each disk one GiB for the volume, one for its capture, and three for each of two environments: base, copy and
        // the second copy of a reset. All can be reset at once, so what is left is too little for a third one.
        let p = kermanich_proto::node::Pool { bytes: (10 * on) << 30, promised: 0, used: 2, held: None };
        l.w.nodes[i].0.state.lock().unwrap().pool = Some(p);
        l.has("ann", "a").await;
        l.has("bob", "b").await;
        for _ in 0..60 {
            assert!(matches!(l.take("cid", "c").await.unwrap(), Taken::Waits { .. }));
            sleep_ms(5_000).await;
        }
        assert_eq!(l.envs().len(), 2);
        l.w.fine();
    });
}

/// Environments can stand ready for weeks. See `quiet.rs`.
#[test]
fn a_pool_at_rest_writes_nothing() {
    paused(async {
        let l = Lab::new(18, 2, 3).await;
        l.ready(2).await;
        super::quiet::quiet(&l.w, 10, 3, "two are ready").await;
        l.has("bob", "one").await;
        l.ready(2).await;
        super::quiet::quiet(&l.w, 1, 3, "somebody has one, and two are ready").await;
    });
}
