//! `spec15-test-environments.md`, section 5.
//!
//! Programs on three machines pass a rising number along: first into the database, then into a disk elsewhere, then into
//! a third. Whatever a capture holds, no later place may be ahead of an earlier one.
use super::{
    cluster::{World4, files, program},
    node::FakeNode,
    *,
};
use crate::{
    capture::{CaptureRow, ClosedRow},
    db::{OpRow, VolumeRow},
    people::GrantRow,
    world::sleep_ms,
};
use kermanich_proto::{
    cluster::{ClusterReply, ClusterRequest, Counted, Role},
    env::{CaptureView, EnvReply, EnvRequest, Stage},
    node::Phase,
};

/// The programs in the order in which the number reaches them, each on a machine of its own.
const CHAIN: [&str; 3] = ["StatefulService/db", "Service/second", "Service/third"];

/// The first `n` of the chain.
fn shop(n: usize) -> String {
    let with = |n: &str, more: &str| {
        let uses = format!("[{{ref: Volume/{n}, at: /data}}, {{ref: {more}, as: U_}}]");
        let about = format!("  copies: 1\n  oneVersionOnly: true\n  uses: {uses}\n");
        format!("---\nkind: Volume\nname: {n}\nspec: {{size: 1Gi}}\n") + &program("Service", n, n, &about)
    };
    let db = "  copies: 1\n  volumes: {data: {size: 1Gi, mount: /data}}\n";
    let word = "---\nkind: Secret\nname: word\nspec: {source: {generate: {keys: {word: {password: 20}}}}}\n";
    let all = [
        word.to_owned() + &program("StatefulService", "db", "db", db),
        with("second", "StatefulService/db"),
        with("third", "Service/second"),
    ];
    // So much that two of them do not fit on one machine.
    all[..n].concat().replace("cpu: 100m", "cpu: 3000m")
}

pub struct Lab {
    pub w: World4,
    /// Passes the number along as long as the test runs.
    _writer: JoinSet<()>,
}
impl Lab {
    pub async fn new(seed: u64) -> Lab {
        let w = World4::of(Machine::for_tests(seed).await, 3).await;
        // One after the other, so that each disk goes where there is room for its program.
        for (i, label) in CHAIN.iter().enumerate() {
            w.apply(&shop(i + 1)).await;
            w.ready(200, label).await;
        }
        let all: Vec<FakeNode> = w.nodes.iter().map(|n| n.0.clone()).collect();
        let world = w.m.world.clone();
        let mut writer = JoinSet::new();
        writer.spawn(async move {
            let mut last = 0;
            loop {
                sleep_ms(5 + world.below(20)).await;
                let mut from = last + 1;
                for (i, label) in CHAIN.iter().enumerate() {
                    // It may write until the very end, also when it was told to stop.
                    let disk = all.iter().find_map(|n| {
                        n.see(|s| {
                            let c = s.copies.values().find(|c| c.a.workload == *label)?;
                            let runs = matches!(c.phase, Phase::Running | Phase::Leaving);
                            runs.then(|| (n, c.a.volumes[0].volume.clone()))
                        })
                    });
                    let Some((n, disk)) = disk else { break };
                    n.state.lock().unwrap().content.insert(disk, from);
                    if i == 0 {
                        last = from;
                    }
                    // Mostly the next one hears it at once, and sometimes it is behind.
                    from = if world.below(4) == 0 { break } else { from };
                }
            }
        });
        Lab { w, _writer: writer }
    }
    async fn ask(&self, who: &str, q: EnvRequest) -> Result<Reply, Fault> {
        let (tx, _rx) = mpsc::channel(16);
        self.w.core().api.answer(who, Request::Env(q), &tx).await
    }
    pub async fn begin(
        &self,
        who: &str,
        name: &str,
        without: &[&str],
        plan: bool,
    ) -> Result<CaptureView, Fault> {
        let without = without.iter().map(|w| (*w).to_owned()).collect();
        let q = EnvRequest::Capture { namespace: "/x".into(), name: name.into(), without, plan };
        match self.ask(who, q).await? {
            Reply::Env(EnvReply::Captures(mut l)) => Ok(l.remove(0)),
            r => panic!("{r:?}"),
        }
    }
    pub async fn drop(&self, name: &str) -> Reply {
        let q = EnvRequest::DropCapture { namespace: "/x".into(), name: name.into() };
        self.ask("ann", q).await.unwrap()
    }
    pub fn rows(&self) -> Vec<CaptureRow> {
        self.w.core().db.view().rows("")
    }
    pub fn is(&self, stage: Stage) -> bool {
        self.rows().iter().any(|r| r.stage == stage)
    }
    /// What the capture holds, in the order of the chain.
    fn held(&self) -> Vec<Option<u64>> {
        let r = self.rows().remove(0);
        let of = |place: &str| {
            let d = r.disks.iter().find(|d| d.label == place).unwrap_or_else(|| panic!("no {place}: {r:?}"));
            let n = self.w.nodes.iter().find(|n| n.0.id == d.node).unwrap();
            n.0.see(|s| s.content.get(&d.is).copied())
        };
        let db = r.disks.iter().find(|d| d.label.contains("db")).unwrap().label.clone();
        vec![of(&db), of("Volume/second"), of("Volume/third")]
    }
    async fn all_run(&self) {
        for label in CHAIN {
            self.w.ready(300, label).await;
        }
        let v = self.w.core().db.view();
        assert_eq!(v.rows::<ClosedRow>("").len(), 0);
        let closed = |r: &VolumeRow| r.closed_for.is_some() || r.closed.is_some();
        assert!(!v.rows::<VolumeRow>("").iter().any(closed));
    }
}
fn is_one_moment(h: &[Option<u64>]) -> bool {
    h.iter().all(Option::is_some) && h.windows(2).all(|w| w[0] >= w[1])
}

#[test]
fn a_capture_holds_one_moment() {
    let mut behind = 0;
    for seed in 0..12 {
        paused(async {
            let l = Lab::new(100 + seed).await;
            for (i, n) in l.w.nodes.iter().enumerate() {
                let slow = l.w.m.world.below(1 + 3_000 * ((seed + i as u64) % 3));
                n.0.state.lock().unwrap().slow = (slow, l.w.m.world.below(4_000));
            }
            let seen = l.begin("ann", "seeded", &[], true).await.unwrap();
            assert_eq!(
                (seen.stage, seen.disks.len(), l.rows().len()),
                (None, 3, 0),
                "a plan changes nothing"
            );
            assert_eq!(seen.stops, ["Service/third", "Service/second", "StatefulService/db"]);
            l.begin("ann", "seeded", &[], false).await.unwrap();
            let mut ended: Vec<&str> = vec![];
            while l.is(Stage::Stopping) {
                sleep_ms(10).await;
                let runs = |label: &str| {
                    l.w.nodes
                        .iter()
                        .any(|n| n.0.see(|s| s.copies.values().any(|c| c.a.workload == label && !c.stop)))
                };
                ended.extend(CHAIN.iter().filter(|c| !runs(c) && !ended.contains(c)).collect::<Vec<_>>());
            }
            assert_eq!(ended, [CHAIN[2], CHAIN[1], CHAIN[0]], "the database last");
            l.w.until(120, "the capture", || l.is(Stage::Done)).await;
            let held = l.held();
            assert!(is_one_moment(&held), "{held:?}");
            behind += u32::from(held[0] > held[2]);
            l.all_run().await;
            // What runs goes on, and the capture stays as it is.
            sleep_ms(5_000).await;
            assert_eq!(l.held(), held);
            let r = l.rows().remove(0);
            assert_eq!((r.secrets.len(), r.killed.len()), (1, 0), "{r:?}");
            let v = l.w.core().db.view();
            for d in &r.disks {
                let (of, is) =
                    (v.row::<VolumeRow>(d.of.as_str()).unwrap(), v.row::<VolumeRow>(d.is.as_str()).unwrap());
                assert!(of.key.is_some() && is.key.is_some() && of.key != is.key, "a key of its own");
            }
            l.w.fine();
        });
    }
    assert!(behind > 0, "in none of them was anything on its way, so this showed nothing");
}
/// The same with machines that say "gone" and "closed" while the program still writes: so the test above can fail.
#[test]
fn a_machine_that_lies_breaks_the_moment() {
    let mut broken = 0;
    for seed in 0..12 {
        paused(async {
            let l = Lab::new(100 + seed).await;
            for (i, n) in l.w.nodes.iter().enumerate() {
                let mut s = n.0.state.lock().unwrap();
                (s.lies, s.slow) = (true, (0, 500 * (i as u64)));
            }
            l.begin("ann", "seeded", &[], false).await.unwrap();
            l.w.until(120, "the capture", || l.is(Stage::Done)).await;
            broken += u32::from(!is_one_moment(&l.held()));
        });
    }
    assert!(broken > 0);
}
#[test]
fn a_core_that_dies_is_followed_by_one_that_goes_on() {
    for seed in 0..15 {
        paused(async {
            let mut l = Lab::new(200 + seed).await;
            for n in &l.w.nodes {
                n.0.state.lock().unwrap().slow = (l.w.m.world.below(1_500), l.w.m.world.below(1_500));
            }
            l.begin("ann", "seeded", &[], false).await.unwrap();
            for _ in 0..3 {
                sleep_ms(l.w.m.world.below(2_500)).await;
                l.w.core = None;
                sleep_ms(l.w.m.world.below(2_000)).await;
                l.w.start();
            }
            l.w.until(200, "the capture", || l.is(Stage::Done)).await;
            assert!(is_one_moment(&l.held()), "{:?}", l.held());
            l.all_run().await;
            l.w.fine();
        });
    }
}
#[test]
fn what_does_not_work_is_given_up_and_everything_runs_again() {
    // A machine that is silent keeps its disks closed until it hears that it is over.
    paused(async {
        let mut l = Lab::new(1).await;
        l.w.nodes[2].0.state.lock().unwrap().slow = (100_000, 0);
        l.begin("ann", "seeded", &[], false).await.unwrap();
        l.w.until(60, "closing", || l.is(Stage::Closing)).await;
        l.w.cut(2);
        l.w.until(700, "given up", || l.is(Stage::GivenUp)).await;
        assert!(l.rows()[0].why.contains("were not closed within 10 minutes"), "{:?}", l.rows());
        l.w.connect(2);
        l.all_run().await;
        assert!(l.w.object("Capture/seeded").condition("Ready").unwrap().text.contains("given up"));
        // Nothing of it was made, so nothing is lost with it.
        l.drop("seeded").await;
        l.w.until(60, "gone", || l.rows().is_empty()).await;
        l.w.fine();
    });
    // One machine has no room. Programs do not wait 10 minutes for that.
    paused(async {
        let l = Lab::new(2).await;
        l.w.nodes[1].0.state.lock().unwrap().no_captures = "there is no room".into();
        l.begin("ann", "seeded", &[], false).await.unwrap();
        l.w.until(120, "given up", || l.is(Stage::GivenUp)).await;
        assert!(l.rows()[0].why.contains("there is no room"), "{:?}", l.rows());
        l.all_run().await;
        // The two others were made. They are not offered, and without a signature they stay.
        l.drop("seeded").await;
        sleep_ms(60_000).await;
        assert_eq!(l.rows().len(), 1);
        assert_eq!(l.w.core().db.view().rows::<OpRow>("").len(), 1, "it asks");
        // The list shows only what is there of it, and a full machine says how to get the room back.
        let q = EnvRequest::Captures { namespace: None };
        let Reply::Env(EnvReply::Captures(all)) = l.ask("ann", q).await.unwrap() else { panic!() };
        assert_eq!((all[0].disks.len(), all[0].stage), (2, Some(Stage::GivenUp)));
        let v = l.w.core().db.view();
        let says = |n: usize| crate::capture::useless(&v, &l.w.nodes[n].0.id);
        let there: Vec<String> = (0..3).filter_map(says).collect();
        assert!(there.len() == 2 && says(1).is_none(), "{there:?}");
        assert!(
            there[0].contains("up to 1.0 GiB") && there[0].contains("env drop seeded --namespace /x"),
            "{there:?}"
        );
        let id = v.rows::<OpRow>("")[0].id.clone();
        l.w.core().approve(&id).await.unwrap();
        l.w.until(60, "one signature for all parts", || l.rows().is_empty()).await;
        l.w.fine();
    });
    // Somebody ends it.
    paused(async {
        let l = Lab::new(3).await;
        l.w.nodes[0].0.state.lock().unwrap().slow = (30_000, 0);
        l.begin("ann", "seeded", &[], false).await.unwrap();
        sleep_ms(4_000).await;
        l.drop("seeded").await;
        l.w.until(20, "gone", || l.rows().is_empty()).await;
        l.all_run().await;
        l.w.fine();
    });
}
#[test]
fn a_capture_goes_only_with_a_signature() {
    paused(async {
        let l = Lab::new(4).await;
        l.begin("ann", "seeded", &[], false).await.unwrap();
        l.w.until(120, "the capture", || l.is(Stage::Done)).await;
        l.all_run().await;
        let r = l.rows().remove(0);
        // The volume that it was made of goes, and the capture stays.
        let v = l.w.core().db.view();
        assert!(r.disks.iter().all(|d| v.row::<VolumeRow>(d.is.as_str()).unwrap().want
            != kermanich_proto::node::VolumeWant::Destroyed));
        // It has values of its own for the secrets, and not those that a program uses.
        let courier = &l.w.m.courier;
        let [word] = &r.secrets[..] else { panic!("{r:?}") };
        assert_eq!((word.at.as_str(), word.label.as_str()), ("", "Secret/word"));
        assert_eq!(courier.copied.lock().unwrap().get(&word.is), Some(&word.of));
        let has = |v: &kermanich_proto::secrets::VersionRef| courier.there.lock().unwrap().contains(v);
        l.drop("seeded").await;
        sleep_ms(3_600_000).await;
        assert!(l.held().iter().all(Option::is_some), "an hour later it is still there");
        assert!(has(&word.is));
        let ops = l.w.core().db.view().rows::<OpRow>("");
        let [op] = &ops[..] else { panic!("{ops:?}") };
        assert!(op.loses.iter().any(|x| x.contains("Volume/second")), "{op:?}");
        l.w.core().approve(&op.id).await.unwrap();
        l.w.until(60, "gone", || l.rows().is_empty()).await;
        let v = l.w.core().db.view();
        for d in &r.disks {
            assert!(v.row::<VolumeRow>(d.is.as_str()).is_none());
            assert!(l.w.nodes.iter().all(|n| n.0.see(|s| !s.content.contains_key(&d.is))));
            assert!(v.row::<VolumeRow>(d.of.as_str()).is_some());
        }
        let keys = r.disks.iter().filter_map(|d| d.key.as_ref());
        assert!(!has(&word.is) && !keys.clone().any(has) && has(&word.of), "its own go, and no other");
        assert!(v.object(&r.id).is_none());
        l.all_run().await;
        l.w.fine();
    });
}
#[test]
fn a_capture_counts_against_the_limit_until_it_is_gone() {
    paused(async {
        let l = Lab::new(7).await;
        let limit = async |most: Option<u64>| {
            let change = [(Counted::Disk, most)].into();
            let q = Request::Cluster(ClusterRequest::SetLimit { namespace: "/x".into(), change });
            let (tx, _rx) = mpsc::channel(16);
            match l.w.core().api.answer("root", q, &tx).await.unwrap() {
                Reply::Cluster(ClusterReply::Limits(all)) => all[0].taken[&Counted::Disk],
                r => panic!("{r:?}"),
            }
        };
        let disks = limit(Some(u64::MAX)).await;
        assert!(disks > 0);
        limit(Some(2 * disks - 1)).await;
        for plan in [true, false] {
            let f = l.begin("ann", "seeded", &[], plan).await.unwrap_err();
            assert_eq!(f.code, "OverLimit", "{f:?}");
        }
        assert!(l.rows().is_empty());
        limit(Some(2 * disks)).await;
        l.begin("ann", "seeded", &[], false).await.unwrap();
        assert_eq!(limit(Some(2 * disks)).await, 2 * disks, "from the first moment");
        l.w.until(120, "the capture", || l.is(Stage::Done)).await;
        l.all_run().await;
        assert_eq!(l.begin("ann", "second", &[], false).await.unwrap_err().code, "OverLimit");
        l.drop("seeded").await;
        sleep_ms(60_000).await;
        assert_eq!(limit(Some(2 * disks)).await, 2 * disks, "it lies there until somebody signs");
        l.w.core().approve(&l.w.core().db.view().rows::<OpRow>("")[0].id).await.unwrap();
        l.w.until(60, "gone", || l.rows().is_empty()).await;
        assert_eq!(limit(Some(2 * disks)).await, disks);
        l.w.fine();
    });
}
#[test]
fn what_cannot_be_captured_is_named() {
    paused(async {
        let l = Lab::new(5).await;
        let no = async |without: &[&str]| l.begin("ann", "seeded", without, false).await.unwrap_err();
        let more = shop(3)
            + "---\nkind: Volume\nname: photos\nspec: {mode: shared, nfs: {server: nas.example.com, path: /photos}}\n";
        l.w.apply(&more).await;
        l.w.ready(60, "Volume/photos").await;
        let f = no(&[]).await;
        assert!(f.text.contains("Volume/photos") && f.fix == "--without Volume/photos", "{f:?}");
        assert_eq!(no(&["Volume/other"]).await.code, "NotFound");
        let seen = l.begin("ann", "seeded", &["Volume/photos"], true).await.unwrap();
        assert_eq!(seen.without, ["Volume/photos"], "and it says so for ever");
        assert_eq!(l.begin("ann", "No name", &[], true).await.unwrap_err().code, "BadName");

        // Nobody but an operator.
        let mut tx = l.w.core().db.tx("test");
        for (who, role) in [("eve", Role::Developer), ("ann", Role::Owner)] {
            tx.put(GrantRow {
                rev: 0,
                person: who.into(),
                namespace: "/x".into(),
                role,
                by: "root".into(),
                since: 0,
            });
        }
        l.w.core().db.commit(tx).await.unwrap();
        assert_eq!(l.begin("eve", "seeded", &["Volume/photos"], true).await.unwrap_err().code, "NotAllowed");

        // Something that does not work now.
        l.w.nodes
            .iter()
            .for_each(|n| n.0.state.lock().unwrap().falls_over("Service/third", l.w.m.world.now()));
        l.w.until(5, "down", || !l.w.object("Service/third").is_ready()).await;
        let f = no(&["Volume/photos"]).await;
        assert!(f.code == "NotReady" && f.text.contains("Service/third"), "{f:?}");
        l.all_run().await;

        l.begin("ann", "seeded", &["Volume/photos"], false).await.unwrap();
        assert_eq!(no(&["Volume/photos"]).await.code, "Busy");
        // Files may change meanwhile. What they say happens afterwards.
        let config = "---\nkind: Config\nname: words\nspec: {values: {a: one}}\n";
        l.w.core().apply(&files(&(more + config)), "targets/dev").await.unwrap();
        sleep_ms(500).await;
        assert!(l.w.why("Config/words").contains("is captured as seeded"), "{}", l.w.why("Config/words"));
        l.w.until(120, "the capture", || l.is(Stage::Done)).await;
        l.all_run().await;
        l.w.ready(60, "Config/words").await;
        assert_eq!(no(&["Volume/photos"]).await.code, "Exists");
        l.w.fine();
    });
    // A name that leads to one place, and a rule that would call somebody for every environment.
    paused(async {
        let l = Lab { w: World4::of(Machine::for_tests(7).await, 1).await, _writer: JoinSet::new() };
        let once = "kind: Volume\nname: disk\nspec: {size: 1Gi}\n---\nkind: Domain\nname: shop\nspec: {dnsName: shop.corp.example, to: Service/api}\n---\nkind: Alert\nname: down\nspec: {about: Service/api, check: {errorRate: {max: 1%}}}\n";
        let api = program("Service", "api", "api", "").replace("to: web}", "to: web, protocol: http}");
        l.w.apply(&(once.to_owned() + &api)).await;
        l.w.ready(60, "Domain/shop").await;
        l.w.ready(60, "Service/api").await;
        let f = l.begin("ann", "seeded", &[], true).await.unwrap_err();
        assert!(f.text.contains("Domain/shop") && !f.text.contains("Alert"), "{f:?}");
        l.begin("ann", "seeded", &["Domain/shop"], true).await.unwrap();
        l.w.fine();
    });
    paused(async {
        let w = World4::new(6, 1).await;
        w.apply("---\nkind: Volume\nname: disk\nspec: {size: 1Gi}\n").await;
        w.ready(60, "Volume/disk").await;
        let l = Lab { w, _writer: JoinSet::new() };
        assert_eq!(l.begin("ann", "seeded", &[], true).await.unwrap_err().code, "NotATestInstallation");
    });
}
