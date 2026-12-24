//! Several nodes: loss and return, drain, numbered copies, one copy per node, who may talk to whom.
use super::{node::FakeNode, *};
use crate::{
    builtin::place,
    db::{CopyRow, NodeRow, Tx, View, VolumeRow},
    loss::{self, Known, judge},
    nodes::{self, MachineRow, NodeState},
    world::sleep_ms,
};
use kermanich_model::{Id, Object, State};
use kermanich_proto::{
    cluster::{ClusterReply, ClusterRequest, JoinMember, NodeView},
    engine::{Again, Call, Effect, Outcome, Perform},
    network::End,
    node::{Hello, JoinAnswer, JoinRequest, JoinToken, Phase, Pool},
    signin,
    tls::{PublicKey, SecretKey},
    version::Program,
};

pub(super) const HEAD: &str = "target: 01k9x3m7q2v8r4t6w0y1z5abcd\ninstallation: e2e\nnamespace: /x\n";
pub(super) fn files(objects: &str) -> Tree {
    Tree::from([
        ("targets/dev/target.yaml".into(), HEAD.into()),
        ("targets/dev/all.yaml".into(), objects.into()),
    ])
}
/// `about` goes to the end of the spec, at its first level.
pub(super) fn program(kind: &str, name: &str, tag: &str, about: &str) -> String {
    format!(
        "---
kind: {kind}
name: {name}
spec:
  pod:
    containers:
      main:
        image: r.example/{tag}@sha256:{}
        args: [{tag}]
        ports: {{web: 80}}
        resources: {{cpu: 100m, memory: 100Mi}}
        checks: {{ready: {{http: /, port: web}}}}
  ports: [{{name: web, port: 80, to: web}}]
{about}",
        "a".repeat(64)
    )
}

pub(super) struct World4 {
    pub m: Machine,
    pub core: Option<Core>,
    pub nodes: Vec<(FakeNode, JoinSet<()>, JoinSet<()>)>,
    pub net: Arc<Mutex<BTreeSet<Id>>>,
    pub wrong: Arc<Mutex<Vec<String>>>,
    _checker: JoinSet<()>,
}
impl World4 {
    pub async fn new(seed: u64, count: u8) -> World4 {
        World4::of(Machine::new(seed), count).await
    }
    pub async fn of(m: Machine, count: u8) -> World4 {
        let net = Arc::<Mutex<BTreeSet<Id>>>::default();
        let mut w =
            World4 { m, core: None, nodes: vec![], net, wrong: Arc::default(), _checker: JoinSet::new() };
        w.start();
        for n in 1..=count {
            w.add(n);
        }
        sleep_ms(3_000).await;
        let all: Vec<FakeNode> = w.nodes.iter().map(|n| n.0.clone()).collect();
        let wrong = w.wrong.clone();
        // Never two programs with one name in one namespace, wherever they run.
        w._checker.spawn(async move {
            loop {
                let slow = all.iter().map(|n| n.see(|s| s.step)).max();
                sleep_ms(slow.unwrap_or(0).max(100)).await;
                let mut names: BTreeMap<String, usize> = BTreeMap::new();
                for n in &all {
                    n.see(|s| {
                        for c in
                            s.copies.values().filter(|c| !s.off && c.asks.is_none() && c.phase != Phase::Gone)
                        {
                            if let Some(name) = &c.a.name {
                                let full = format!("{name} of {}", c.a.namespace_path);
                                *names.entry(full).or_default() += 1;
                            }
                        }
                    });
                }
                for (n, _) in names.into_iter().filter(|x| x.1 > 1) {
                    wrong.lock().unwrap().push(format!("two copies of {n} at once"));
                }
            }
        });
        w
    }
    pub fn start(&mut self) {
        self.core = None;
        let mut c = self.m.run();
        let (db, live) = (c.db.clone(), c.links.nodes.clone());
        c.tasks.spawn(async move { drop(loss::watch(db, live).await) });
        self.core = Some(c);
        for i in 0..self.nodes.len() {
            self.connect(i);
        }
    }
    /// The core is off, and with it its side of all connections, which lives in the machines here.
    pub fn stop(&mut self) {
        self.core = None;
        (0..self.nodes.len()).for_each(|i| self.cut(i));
    }
    pub fn add(&mut self, n: u8) {
        let (node, life) = FakeNode::numbered(&self.m, n, Some(self.net.clone()));
        self.nodes.push((node, life, JoinSet::new()));
        self.connect(self.nodes.len() - 1);
    }
    pub fn core(&self) -> &Core {
        self.core.as_ref().unwrap()
    }
    pub fn connect(&mut self, i: usize) {
        self.nodes[i].2 = if self.nodes[i].0.see(|s| s.off) {
            JoinSet::new()
        } else {
            self.nodes[i].0.connect(self.core().links.clone())
        };
    }
    /// The core no longer hears it, and its neighbours do.
    pub fn cut(&mut self, i: usize) {
        self.nodes[i].2 = JoinSet::new();
    }
    pub fn power_off(&mut self, i: usize) {
        self.cut(i);
        self.net.lock().unwrap().remove(&self.nodes[i].0.id);
        self.nodes[i].0.state.lock().unwrap().off = true;
    }
    pub fn power_on(&mut self, i: usize) {
        self.nodes[i].0.boot(self.m.world.now());
        self.net.lock().unwrap().insert(self.nodes[i].0.id.clone());
        self.connect(i);
    }
    pub async fn apply(&self, objects: &str) {
        self.core().apply(&files(objects), "targets/dev").await.unwrap();
    }
    pub async fn until(&self, seconds: u64, what: &str, mut f: impl FnMut() -> bool) {
        for _ in 0..seconds * 2 {
            if f() {
                return;
            }
            sleep_ms(500).await;
        }
        for o in self.core().db.view().all_objects() {
            let c = o.condition("Ready").map(|c| c.text.clone());
            println!("{} {:?} {c:?} {:?}", o.label(), o.state, o.engine_state);
        }
        for c in self.core().db.view().rows::<CopyRow>("") {
            println!("{} on {} {:?} ready={} {:?} {}", c.id, c.node, c.phase, c.ready, c.stop, c.text);
        }
        panic!("{what}: not within {seconds} s");
    }
    /// A long time in which nothing much is expected. The machines go on, with larger steps.
    pub async fn pass(&self, ms: u64) {
        let slow = |step| self.nodes.iter().for_each(|n| n.0.state.lock().unwrap().step = step);
        let step = if self.core.is_some() { 5_000 } else { 60_000 };
        slow(step);
        sleep_ms(ms).await;
        slow(0);
        // The last large step ends.
        sleep_ms(step + 1_000).await;
    }
    pub fn object(&self, label: &str) -> Object {
        self.core().db.view().named(&target_id(), label).unwrap_or_else(|| panic!("no {label}"))
    }
    pub async fn ready(&self, seconds: u64, label: &str) {
        self.until(seconds, label, || {
            let v = self.core().db.view();
            v.named(&target_id(), label).is_some_and(|o| o.is_ready())
        })
        .await;
    }
    /// Why it is not ready.
    pub fn why(&self, label: &str) -> String {
        self.object(label).condition("Ready").map(|c| c.text.clone()).unwrap_or_default()
    }
    /// On which node, by index, the running copies of a workload are.
    pub fn on(&self, label: &str) -> Vec<usize> {
        let mut out = vec![];
        for (i, n) in self.nodes.iter().enumerate() {
            let here = n
                .0
                .see(|s| if s.off { 0 } else { s.copies.values().filter(|c| c.a.workload == label).count() });
            out.extend(std::iter::repeat_n(i, here));
        }
        out
    }
    pub fn state(&self, i: usize) -> NodeState {
        self.core().db.view().row::<MachineRow>(self.nodes[i].0.id.as_str()).unwrap().state
    }
    pub async fn ask(&self, q: ClusterRequest) -> Result<Vec<NodeView>, Fault> {
        match self.core().ask(Request::Cluster(q)).await? {
            Reply::Cluster(ClusterReply::Nodes(n)) => Ok(n),
            x => panic!("{x:?}"),
        }
    }
    pub fn fine(&self) {
        assert_eq!(*self.wrong.lock().unwrap(), Vec::<String>::new());
        for n in &self.nodes {
            n.0.see(|s| assert_eq!(s.wrong, Vec::<String>::new()));
        }
        // What the scheduler remembers is what the rows say.
        let (db, v) = (&self.core().db, self.core().db.view());
        let mut sums: BTreeMap<Id, (u64, u64, u64)> = BTreeMap::new();
        for c in v.rows::<CopyRow>("").into_iter().filter(|c| !c.is_over()) {
            let s = sums.entry(c.node).or_default();
            *s = (s.0 + c.cpu_milli, s.1 + c.memory, s.2 + 1);
        }
        assert_eq!(db.loads().sums(), sums);
        for m in nodes::machines(&v) {
            assert_eq!(v.placed(&m.node).len() as u64, sums.get(&m.node).map_or(0, |s| s.2));
        }
    }
}

// ---- when a node counts as lost ----

const NOW: u64 = 10_000_000;
/// Nodes by the seconds since their last pulse.
pub(super) fn known(quiet: &[u64]) -> Vec<Known> {
    let one = |(i, q): (usize, &u64)| Known {
        node: Id::from_parts(START, i as u128),
        state: NodeState::Ready,
        heard: true,
        last: NOW - q * 1000,
        seen: Some(false),
        open: false,
        zone: String::new(),
        unseen_by: BTreeSet::new(),
    };
    quiet.iter().enumerate().map(one).collect()
}
fn states(k: &[Known]) -> Vec<NodeState> {
    let j = judge(k, NOW);
    k.iter().map(|k| j.iter().find(|j| j.0 == k.node).map_or(k.state, |j| j.1)).collect()
}
#[test]
fn when_a_node_is_lost() {
    use NodeState::*;
    assert_eq!(states(&known(&[1, 14, 16])), [Ready, Ready, Silent]);
    assert_eq!(states(&known(&[1, 1, 31])), [Ready, Ready, Lost]);
    // A neighbour sees it, or nobody could be asked.
    let mut k = known(&[1, 1, 31]);
    k[2].seen = Some(true);
    assert_eq!(states(&k)[2], Unreachable);
    k[2].seen = None;
    assert_eq!(states(&k)[2], Silent);
    // More than a third went together. Much later it is two faults and not one.
    assert_eq!(states(&known(&[1, 31, 33])), [Ready, Silent, Silent]);
    assert_eq!(states(&known(&[1, 1, 1, 1, 40, 50])), [Ready, Ready, Ready, Ready, Lost, Silent]);
    assert_eq!(states(&known(&[1, 40, 400]))[1..], [Lost, Silent]);
    // One at a time, or a tenth of all.
    let mut k = known(&[1, 1, 31]);
    k.push(Known { state: Lost, open: true, last: NOW - 900_000, ..k[2].clone() });
    k.extend(known(&[1, 1]));
    assert_eq!(states(&k)[2], Silent);
    k[3].open = false;
    assert_eq!(states(&k)[2], Lost);
    let mut k = known(&[1; 40]);
    k[..6].iter_mut().for_each(|k| k.last = NOW - 31_000);
    assert_eq!(states(&k).iter().filter(|s| **s == Lost).count(), 4);
    // One of three zones with three machines each: exactly a third, so they are replaced in turn.
    let mut k = known(&[31, 31, 31, 1, 1, 1, 1, 1, 1]);
    assert_eq!(states(&k)[..3], [Lost, Silent, Silent]);
    (k[0].state, k[0].open) = (Lost, false);
    assert_eq!(states(&k)[..3], [Lost, Lost, Silent]);
    // Lost is only over when it speaks itself.
    let mut k = known(&[1, 1, 100]);
    k[2].state = Lost;
    assert_eq!(states(&k)[2], Lost);
    k[2].last = NOW;
    assert_eq!(states(&k)[2], Ready);
    k[2].heard = false;
    assert_eq!(states(&k)[2], Lost, "only the wait for it has begun again");
}

const WEB: &str = "  copies: 3\n";
const DB: &str = "  copies: 3\n  volumes: {data: {size: 1Gi, mount: /data}}\n";

#[test]
fn a_node_dies_and_comes_back() {
    paused(async {
        let mut w = World4::new(1, 3).await;
        w.apply(&(program("Service", "web", "web", WEB) + &program("StatefulService", "db", "db", DB))).await;
        w.ready(120, "Service/web").await;
        w.ready(120, "StatefulService/db").await;
        assert_eq!((w.on("Service/web"), w.on("StatefulService/db")), (vec![0, 1, 2], vec![0, 1, 2]));
        w.power_off(1);
        let begin = w.m.world.now();
        w.until(50, "lost", || w.state(1) == NodeState::Lost).await;
        assert!(w.m.world.now() - begin >= 25_000);
        w.until(20, "replaced", || w.on("Service/web").len() == 3).await;
        assert!(!w.on("Service/web").contains(&1));
        // A disk lies there, so nothing takes its place, however long it takes.
        sleep_ms(1_200_000).await;
        assert_eq!(w.on("StatefulService/db"), [0, 2]);
        assert!(
            w.why("StatefulService/db").contains("its node n2 is lost"),
            "{}",
            w.why("StatefulService/db")
        );
        w.ready(1, "Service/web").await;

        // Its copy with a disk goes on if the machine was only out of reach.
        let db = w.core().db.view().copies(&w.object("StatefulService/db").id);
        assert!(db.iter().all(|c| c.stop.is_none()) && db.iter().any(|c| !c.ready), "{db:?}");
        w.power_on(1);
        w.until(30, "back", || w.state(1) == NodeState::Ready).await;
        w.ready(60, "StatefulService/db").await;
        assert_eq!(w.on("StatefulService/db"), [0, 1, 2]);
        // The copy that was replaced is stopped there.
        w.until(60, "three again", || w.on("Service/web").len() == 3).await;
        w.fine();
    });
}

/// Found with a real cluster: it waited for ever for the copy on the dead machine.
#[test]
fn one_version_only_is_replaced_and_a_job_says_what_it_needs() {
    paused(async {
        let mut w = World4::new(4, 3).await;
        w.apply(
            &(program("Service", "one", "web", "  oneVersionOnly: true\n")
                + &program("Job", "long", "web", "  runOnce: a\n  guarantee: neverTwiceAtOnce\n")
                    .replace("args: [web]", "args: [sleep, \"3000\"]")
                    .replace("  ports: [{name: web, port: 80, to: web}]\n", "")),
        )
        .await;
        w.ready(120, "Service/one").await;
        let i = w.on("Service/one")[0];
        w.power_off(i);
        w.until(60, "lost", || w.state(i) == NodeState::Lost).await;
        w.until(30, "replaced", || w.on("Service/one").iter().any(|n| *n != i)).await;
        w.ready(60, "Service/one").await;
        w.power_on(i);
        w.until(60, "back", || w.state(i) == NodeState::Ready).await;
        w.until(60, "one again", || w.on("Service/one").len() == 1).await;

        w.until(120, "the job runs", || w.on("Job/long").len() == 1).await;
        let j = w.on("Job/long")[0];
        w.power_off(j);
        w.until(150, "lost", || w.state(j) == NodeState::Lost).await;
        sleep_ms(5_000).await;
        assert!(w.why("Job/long").contains("confirm-dead"), "{}", w.why("Job/long"));
        let name = format!("n{}", j + 1);
        w.ask(ClusterRequest::ConfirmDead { name, boot: "b".into(), reason: "burnt".into() }).await.unwrap();
        w.until(120, "a second attempt", || w.on("Job/long").iter().any(|n| *n != j)).await;
    });
}

/// Labels say where a machine is. They must not keep it from being replaced.
#[test]
fn a_zone_with_one_machine_can_be_lost() {
    paused(async {
        let mut w = World4::new(21, 3).await;
        for (i, zone) in ["a", "b", "c"].iter().enumerate() {
            let set = BTreeMap::from([("zone".to_owned(), (*zone).to_owned())]);
            let name = format!("n{}", i + 1);
            w.ask(ClusterRequest::Label { name, set, remove: vec![] }).await.unwrap();
        }
        w.apply(&program("Service", "web", "web", WEB)).await;
        w.ready(120, "Service/web").await;
        w.power_off(1);
        w.until(60, "lost", || w.state(1) == NodeState::Lost).await;
        w.until(60, "three again", || w.on("Service/web").len() == 3).await;
    });
}
/// `big` has no room any more after the first loss and will never be whole again.
#[test]
fn a_service_that_stays_broken_holds_up_no_other_loss() {
    paused(async {
        let mut w = World4::new(22, 5).await;
        let big = program("Service", "big", "web", "  copies: 5\n").replace("100Mi", "6Gi");
        w.apply(&(big + &program("Service", "web", "web", "  copies: 5\n"))).await;
        w.ready(200, "Service/web").await;
        w.ready(200, "Service/big").await;
        w.power_off(0);
        w.until(60, "lost", || w.state(0) == NodeState::Lost).await;
        sleep_ms(200_000).await;
        w.power_off(1);
        // The first is still being replaced, as far as anybody knows.
        sleep_ms(200_000).await;
        assert_eq!(w.state(1), NodeState::Silent);
        w.until(300, "lost as well", || w.state(1) == NodeState::Lost).await;
        w.until(60, "five again", || w.on("Service/web").len() == 5).await;
    });
}
/// Number 0 cannot start where its disk is. The others do not wait for it.
#[test]
fn a_number_that_cannot_start_holds_up_no_other() {
    paused(async {
        let w = World4::new(23, 3).await;
        w.apply(&program("StatefulService", "db", "db", DB)).await;
        w.ready(200, "StatefulService/db").await;
        let o = w.object("StatefulService/db");
        let copies = w.core().db.view().copies(&o.id);
        let of = |n: u32| copies.iter().find(|c| c.slot.as_ref().unwrap().number == n).unwrap();
        let name = w.core().db.view().row::<MachineRow>(of(0).node.as_str()).unwrap().name;
        w.ask(ClusterRequest::Drain { name, reason: "x".into(), for_ms: 3_600_000 }).await.unwrap();
        let db = &w.core().db;
        let mut tx = db.tx("test");
        place::stop(&db.view(), &mut tx, &[of(0).id.clone(), of(2).id.clone()], "test");
        db.commit(tx).await.unwrap();
        sleep_ms(90_000).await;
        let i = |n: u32| w.nodes.iter().position(|x| x.0.id == of(n).node).unwrap();
        let mut two = vec![i(1), i(2)];
        two.sort_unstable();
        assert_eq!(w.on("StatefulService/db"), two, "{}", w.why("StatefulService/db"));
        assert!(
            w.why("StatefulService/db").contains("number 0 cannot start"),
            "{}",
            w.why("StatefulService/db")
        );
    });
}
#[test]
fn one_full_node_stops_no_other() {
    paused(async {
        let mut w = World4::new(24, 1).await;
        w.apply(&program("Service", "big", "web", "  copies: 1\n").replace("100Mi", "6Gi")).await;
        w.ready(100, "Service/big").await;
        w.add(2);
        w.add(3);
        sleep_ms(3_000).await;
        let big = program("Service", "big", "web", "  copies: 1\n").replace("100Mi", "6Gi");
        let agent = |m: &str, more: &str| {
            big.clone() + &program("NodeService", "agent", "agent", more).replace("100Mi", m)
        };
        // It starts everywhere else.
        w.apply(&agent("3Gi", "")).await;
        w.until(60, "two", || w.on("NodeService/agent") == [1, 2]).await;
        sleep_ms(60_000).await;
        let why = w.why("NodeService/agent");
        assert!(why.contains("no room on n1") && why.contains("a copy needs"), "{why}");
        // And an update gets to the others, also when there is no room beside the old copy.
        w.apply(&agent("100Mi", "")).await;
        w.ready(400, "NodeService/agent").await;
        w.until(60, "one on each", || w.on("NodeService/agent") == [0, 1, 2]).await;
        w.apply(&agent("3Gi", "")).await;
        let version = |i: usize| {
            let all = w.core().db.view().copies(&w.object("NodeService/agent").id);
            let c = all.into_iter().find(|c| c.node == w.nodes[i].0.id && c.stop.is_none());
            c.map(|c| c.memory >> 20)
        };
        w.until(400, "the others", || {
            [version(0), version(1), version(2)] == [Some(100), Some(3072), Some(3072)]
        })
        .await;
    });
}
/// The default guarantee: what was lost with its machine runs again on another one.
#[test]
fn a_job_on_a_lost_machine_goes_on_elsewhere() {
    paused(async {
        let mut w = World4::new(25, 3).await;
        let job = |name: &str, more: &str| {
            program("Job", name, "web", more)
                .replace("args: [web]", "args: [sleep, \"300\"]")
                .replace("  ports: [{name: web, port: 80, to: web}]\n", "")
        };
        let never = "  deadline: 10m\n  guarantee: neverTwiceAtOnce\n  schedule: {cron: \"*/15 * * * *\"}\n";
        w.apply(&(job("again", "  runOnce: a\n") + &job("never", never))).await;
        w.until(60, "it runs", || w.on("Job/again").len() == 1).await;
        let i = w.on("Job/again")[0];
        w.power_off(i);
        w.until(150, "elsewhere", || w.on("Job/again").iter().any(|n| *n != i)).await;
        w.until(400, "it ends", || w.object("Job/again").is_ready()).await;
        w.power_on(i);
        w.until(60, "back", || w.state(i) == NodeState::Ready).await;
        w.until(60, "ended there", || w.on("Job/again").iter().all(|n| *n != i)).await;

        // The other one never runs twice at once. Its schedule goes on after the deadline.
        w.until(1_000, "it runs", || w.on("Job/never").len() == 1).await;
        let i = w.on("Job/never")[0];
        w.power_off(i);
        w.until(150, "lost", || w.state(i) == NodeState::Lost).await;
        sleep_ms(120_000).await;
        assert_eq!(w.on("Job/never"), Vec::<usize>::new());
        assert!(w.why("Job/never").contains("confirm-dead"), "{}", w.why("Job/never"));
        w.until(1_000, "the next one", || w.on("Job/never").len() == 1).await;
    });
}

/// Found on AWS: a machine that came as a replacement stayed nearly empty for five minutes.
#[test]
fn a_new_machine_is_used_at_once() {
    paused(async {
        let mut w = World4::new(5, 3).await;
        w.power_off(2);
        w.until(90, "lost", || w.state(2) == NodeState::Lost).await;
        w.apply(&program("Service", "big", "web", WEB).replace("100Mi", "6Gi")).await;
        w.until(60, "two fit", || w.on("Service/big").len() == 2).await;
        sleep_ms(3_600_000).await;
        assert!(w.why("Service/big").contains("no room"), "{}", w.why("Service/big"));
        w.power_on(2);
        w.until(45, "the third", || w.on("Service/big").len() == 3).await;
    });
}

/// What an old picture of the world must not do.
#[test]
fn nothing_moves_without_a_proof() {
    paused(async {
        let mut w = World4::new(2, 3).await;
        w.apply(&program("Service", "web", "web", WEB)).await;
        w.ready(120, "Service/web").await;
        let started = |w: &World4| w.nodes.iter().map(|n| n.0.see(|s| s.started)).sum::<usize>();
        assert_eq!(started(&w), 3);
        // The core alone is cut off from a node.
        w.cut(2);
        w.until(60, "unreachable", || w.state(2) == NodeState::Unreachable).await;
        sleep_ms(600_000).await;
        w.connect(2);
        w.until(30, "back", || w.state(2) == NodeState::Ready).await;
        assert_eq!(started(&w), 3);
        // Two at once: the fault is probably ours.
        w.power_off(1);
        w.power_off(2);
        sleep_ms(600_000).await;
        assert_eq!((w.state(1), w.state(2)), (NodeState::Silent, NodeState::Silent));
        assert_eq!(started(&w), 3);
        w.power_on(1);
        w.power_on(2);
        w.until(30, "back", || [1, 2].iter().all(|i| w.state(*i) == NodeState::Ready)).await;
        sleep_ms(60_000).await;
        assert_eq!(started(&w), 3);

        // A new leader waits until everybody has found it, then finds out about the dead one.
        w.power_off(0);
        w.start();
        sleep_ms(58_000).await;
        assert_eq!(w.state(0), NodeState::Ready);
        w.until(60, "lost", || w.state(0) == NodeState::Lost).await;
        w.until(30, "replaced", || w.on("Service/web") == [1, 1, 2] || w.on("Service/web") == [1, 2, 2])
            .await;
        w.fine();
    });
}

#[test]
fn a_dead_machine_needs_the_word_of_a_person() {
    paused(async {
        let mut w = World4::new(3, 4).await;
        w.apply(&program("StatefulService", "db", "db", DB)).await;
        w.ready(120, "StatefulService/db").await;
        let used = w.on("StatefulService/db");
        let (i, name) = (used[1], format!("n{}", used[1] + 1));
        let dead = |boot: &str| ClusterRequest::ConfirmDead {
            name: name.clone(),
            boot: boot.into(),
            reason: "burnt".into(),
        };
        assert_eq!(w.ask(dead("b")).await.unwrap_err().code, "NotLost");
        let about = || ClusterRequest::AboutNode { name: name.clone() };
        let replace = || Request::Operate {
            namespace: "/x".into(),
            label: "StatefulService/db".into(),
            operation: "replace".into(),
        };
        w.power_off(i);
        w.until(60, "lost", || w.state(i) == NodeState::Lost).await;
        sleep_ms(5_000).await;
        // What a person sees before they say it.
        let q = Request::Cluster(about());
        let Ok(Reply::Cluster(ClusterReply::About(a))) = w.core().ask(q).await else { panic!() };
        assert_eq!(
            (a.node.name.as_str(), a.node.state.as_str(), a.node.boot.as_str()),
            (&*name, "lost", "b")
        );
        assert!(a.heard.is_some_and(|h| h < a.now && a.now - h < 120_000), "{a:?}");
        assert_eq!(a.seen, Some(false), "the neighbours were asked");
        assert!(a.copies.iter().any(|c| c.contains("db")) && a.disks.len() == 1, "{a:?}");
        assert_eq!(w.ask(dead("other")).await.unwrap_err().code, "OtherBoot");
        w.ask(dead("b")).await.unwrap();
        // Even now its disk is elsewhere, so an empty one does not just take its place.
        sleep_ms(600_000).await;
        assert_eq!(w.on("StatefulService/db").len(), 2);
        assert!(w.why("StatefulService/db").contains("They cannot move"), "{}", w.why("StatefulService/db"));
        w.core().ask(replace()).await.unwrap();
        sleep_ms(30_000).await;
        assert_eq!(w.on("StatefulService/db").len(), 2, "it waits for a permit");
        let ops = w.core().db.view().rows::<crate::db::OpRow>("");
        let op = ops.iter().find(|o| o.step == "replace").expect("asks for a permit");
        w.core().approve(&op.id).await.unwrap();
        w.ready(120, "StatefulService/db").await;
        let s = w.object("StatefulService/db").status;
        let numbers = |k: &str| {
            s.get(k).unwrap().as_list().unwrap().iter().filter_map(Value::as_int).collect::<Vec<_>>()
        };
        assert_eq!((numbers("numbers").len(), numbers("retired").len()), (3, 1));
        assert!(numbers("numbers").contains(&3) && numbers("retired")[0] < 3, "a new number for a new disk");
        // It was not dead after all. What it wrote is still there, and it gets no orders to go on.
        w.power_on(i);
        w.until(60, "it is told to stop", || {
            w.on("StatefulService/db").iter().filter(|x| **x == i).count() == 0
        })
        .await;
        let v = w.core().db.view();
        let kept = v.children(&w.object("StatefulService/db").id);
        assert_eq!(kept.iter().filter(|c| c.kind == "Volume" && c.state == State::Wanted).count(), 4);
        w.fine();
    });
}

/// A machine that burnt down cannot say that its disk is destroyed.
#[test]
fn a_dead_machine_can_be_forgotten() {
    paused(async {
        let mut w = World4::new(5, 4).await;
        let web = program("Service", "web", "web", WEB);
        w.apply(
            &(web.clone()
                + &program("StatefulService", "db", "db", &DB.replace("1Gi,", "1Gi, keepAfterDelete: 30m,"))),
        )
        .await;
        w.ready(120, "StatefulService/db").await;
        let i = w.on("StatefulService/db")[0];
        let name = format!("n{}", i + 1);
        w.power_off(i);
        w.until(60, "lost", || w.state(i) == NodeState::Lost).await;
        w.apply(&web).await;
        let permit = async |w: &World4| {
            let wants = |o: &crate::db::OpRow| matches!(o.kind, crate::db::OpKind::Permit { at: None });
            for o in w.core().db.view().rows::<crate::db::OpRow>("").iter().filter(|o| wants(o)) {
                w.core().approve(&o.id).await.unwrap();
            }
        };
        let disks = |w: &World4| {
            w.core()
                .db
                .view()
                .rows::<crate::db::VolumeRow>("")
                .iter()
                .filter_map(|r| w.nodes.iter().position(|n| n.0.id == r.node))
                .collect::<Vec<_>>()
        };
        let remove = || ClusterRequest::RemoveNode { name: name.clone() };
        // Nobody has said that the machine is off, so its copy may still write.
        for _ in 0..4 {
            sleep_ms(20 * 60_000).await;
            permit(&w).await;
        }
        assert!(disks(&w).contains(&i), "{:?}", disks(&w));
        assert_eq!(w.ask(remove()).await.unwrap_err().code, "NotEmpty");
        w.ask(ClusterRequest::ConfirmDead { name: name.clone(), boot: "b".into(), reason: "burnt".into() })
            .await
            .unwrap();
        for _ in 0..4 {
            sleep_ms(20 * 60_000).await;
            permit(&w).await;
        }
        w.until(600, "the deletion ends", || disks(&w).is_empty()).await;
        w.ask(remove()).await.unwrap();
        w.fine();
    });
}

/// The same while the StatefulService goes on: the disk of a number that was given up is no reason to keep a dead
/// machine for ever, and nothing is given up without a signature.
#[test]
fn a_dead_machine_can_be_forgotten_after_replace() {
    paused(async {
        let mut w = World4::new(5, 4).await;
        w.apply(&program("StatefulService", "db", "db", &DB.replace("1Gi,", "1Gi, keepAfterDelete: 30m,")))
            .await;
        w.ready(120, "StatefulService/db").await;
        let i = w.on("StatefulService/db")[0];
        let name = format!("n{}", i + 1);
        w.power_off(i);
        w.until(60, "lost", || w.state(i) == NodeState::Lost).await;
        w.ask(ClusterRequest::ConfirmDead { name: name.clone(), boot: "b".into(), reason: "burnt".into() })
            .await
            .unwrap();
        let operate = Request::Operate {
            namespace: "/x".into(),
            label: "StatefulService/db".into(),
            operation: "replace".into(),
        };
        w.core().ask(operate).await.unwrap();
        sleep_ms(30_000).await;
        let permits = |w: &World4| {
            let open = |o: &crate::db::OpRow| matches!(o.kind, crate::db::OpKind::Permit { at: None });
            let all = w.core().db.view().rows::<crate::db::OpRow>("");
            all.into_iter().filter(open).collect::<Vec<_>>()
        };
        let sign = async |w: &World4, step: &str| {
            let all = permits(w);
            assert_eq!(all.iter().map(|o| o.step.as_str()).collect::<Vec<_>>(), [step]);
            w.core().approve(&all[0].id).await.unwrap();
        };
        let disks = |w: &World4| {
            let on = |r: &crate::db::VolumeRow| w.nodes[i].0.id == r.node;
            w.core().db.view().rows::<crate::db::VolumeRow>("").iter().filter(|r| on(r)).count()
        };
        let remove = || ClusterRequest::RemoveNode { name: name.clone() };
        sign(&w, "replace").await;
        w.ready(120, "StatefulService/db").await;
        // Without a word of a person the disk stays in the books, however long it takes.
        sleep_ms(45 * 60_000).await;
        assert_eq!(disks(&w), 1);
        assert_eq!(w.ask(remove()).await.unwrap_err().code, "NotEmpty");
        sign(&w, "trash").await;
        sleep_ms(20 * 60_000).await;
        assert_eq!(disks(&w), 1, "it is kept for 30 minutes");
        assert_eq!(w.ask(remove()).await.unwrap_err().code, "NotEmpty");
        sleep_ms(20 * 60_000).await;
        sign(&w, "destroy").await;
        w.until(600, "the disk is out of the books", || disks(&w) == 0).await;
        w.ask(remove()).await.unwrap();
        // The others were not touched, and no empty disk takes the place of the old number.
        sleep_ms(10 * 60_000).await;
        w.ready(10, "StatefulService/db").await;
        let v = w.core().db.view();
        assert_eq!(
            v.children(&w.object("StatefulService/db").id).iter().filter(|c| c.kind == "Volume").count(),
            3
        );
        assert!(permits(&w).is_empty());
        w.fine();
    });
}

#[test]
fn numbered_copies_change_one_after_the_other() {
    paused(async {
        let w = World4::new(4, 3).await;
        let set = |tag: &str, more: &str| program("StatefulService", "db", tag, &(more.to_owned() + DB));
        w.apply(&set("db", "  start: oneByOne\n")).await;
        w.ready(200, "StatefulService/db").await;
        // Who is up, looked at all the time.
        let least = Arc::new(Mutex::new(3));
        let all: Vec<FakeNode> = w.nodes.iter().map(|n| n.0.clone()).collect();
        let (l, mut watcher) = (least.clone(), JoinSet::new());
        watcher.spawn(async move {
            loop {
                sleep_ms(100).await;
                let up = all.iter().map(|n| n.ready("StatefulService/db").len()).sum::<usize>();
                let mut l = l.lock().unwrap();
                *l = up.min(*l);
            }
        });
        let before = w.object("StatefulService/db").status;
        let copies = || w.core().db.view().copies(&w.object("StatefulService/db").id);
        let begin = w.m.world.now();
        w.apply(&set("db2", "")).await;
        sleep_ms(10_000).await;
        w.ready(400, "StatefulService/db").await;
        assert!(w.m.world.now() - begin > 60_000, "each one has to stay ready for a while");
        assert_eq!(*least.lock().unwrap(), 2);
        let after = w.object("StatefulService/db").status;
        assert_eq!(before.get("addresses"), after.get("addresses"));
        let now = after.get("version").unwrap().as_text().unwrap().to_owned();
        assert!(copies().iter().all(|c| c.version == now));
        assert_ne!(before.get("version"), after.get("version"));

        // A version that does not work stops at the first copy. The corrected one replaces it.
        w.apply(&set("broken", "")).await;
        sleep_ms(900_000).await;
        assert_eq!(w.object("StatefulService/db").condition("Ready").unwrap().reason, "UpdateStopped");
        assert_eq!(*least.lock().unwrap(), 2);
        w.apply(&set("db3", "")).await;
        sleep_ms(10_000).await;
        w.ready(400, "StatefulService/db").await;
        assert_eq!(*least.lock().unwrap(), 2);

        // Fewer, and more again: the old disk stays and is not used again.
        let some = |n: u32| program("StatefulService", "db", "db3", &DB.replace('3', &n.to_string()));
        w.apply(&some(2)).await;
        w.until(60, "two", || w.on("StatefulService/db").len() == 2).await;
        w.apply(&some(3)).await;
        w.until(60, "three", || w.on("StatefulService/db").len() == 3).await;
        let mut numbers: Vec<u32> = copies().iter().map(|c| c.slot.as_ref().unwrap().number).collect();
        numbers.sort();
        assert_eq!(numbers, [0, 1, 3]);
        w.fine();

        // Gone as a whole, with its copies first. The disks wait for a person.
        watcher.abort_all();
        w.apply(&program("Service", "other", "o", "")).await;
        sleep_ms(120_000).await;
        let ops = w.core().db.view().rows::<crate::db::OpRow>("");
        let waits = |o: &crate::db::OpRow| o.kind == crate::db::OpKind::Permit { at: None };
        for op in ops.into_iter().filter(waits) {
            w.core().approve(&op.id).await.unwrap();
        }
        w.until(120, "stopped", || w.on("StatefulService/db").is_empty()).await;
    });
}

#[test]
fn a_node_is_emptied_without_a_gap() {
    paused(async {
        let mut w = World4::new(5, 3).await;
        let daemon = program("NodeService", "agent", "agent", "");
        w.apply(
            &(program("Service", "web", "web", WEB)
                + &daemon
                + &program("StatefulService", "q", "q", "  copies: 3\n")),
        )
        .await;
        for l in ["Service/web", "NodeService/agent", "StatefulService/q"] {
            w.ready(120, l).await;
        }
        assert_eq!(w.on("NodeService/agent"), [0, 1, 2]);
        let least = Arc::new(Mutex::new(3));
        let all: Vec<FakeNode> = w.nodes.iter().map(|n| n.0.clone()).collect();
        let (l, mut watcher) = (least.clone(), JoinSet::new());
        watcher.spawn(async move {
            loop {
                sleep_ms(100).await;
                let up = all.iter().map(|n| n.ready("Service/web").len()).sum::<usize>();
                let mut l = l.lock().unwrap();
                *l = up.min(*l);
            }
        });
        let drain = ClusterRequest::Drain { name: "n2".into(), reason: "new disk".into(), for_ms: 3_600_000 };
        w.ask(drain).await.unwrap();
        w.until(300, "empty", || {
            ["Service/web", "NodeService/agent", "StatefulService/q"].iter().all(|l| !w.on(l).contains(&1))
        })
        .await;
        assert_eq!(*least.lock().unwrap(), 3, "three served at every moment");
        let n = w.ask(ClusterRequest::Nodes).await.unwrap();
        assert_eq!(n.iter().find(|n| n.name == "n2").unwrap().state, "drained");
        for l in ["Service/web", "NodeService/agent", "StatefulService/q"] {
            w.ready(60, l).await;
        }
        w.ask(ClusterRequest::Undrain { name: "n2".into() }).await.unwrap();
        w.until(60, "back", || w.on("NodeService/agent") == [0, 1, 2]).await;
        // Removing needs it empty.
        assert_eq!(
            w.ask(ClusterRequest::RemoveNode { name: "n2".into() }).await.unwrap_err().code,
            "NotEmpty"
        );
        // A new machine gets its copy by itself.
        w.add(4);
        w.until(60, "new node", || w.on("NodeService/agent") == [0, 1, 2, 3]).await;
        // Only where the labels fit.
        let some = program("NodeService", "agent", "agent", "  nodes: {labels: {disk: fast}}\n");
        let set = BTreeMap::from([("disk".to_owned(), "fast".to_owned())]);
        w.ask(ClusterRequest::Label { name: "n3".into(), set, remove: vec![] }).await.unwrap();
        w.apply(
            &(program("Service", "web", "web", WEB)
                + &some
                + &program("StatefulService", "q", "q", "  copies: 3\n")),
        )
        .await;
        w.until(60, "labelled", || w.on("NodeService/agent") == [2]).await;
        w.fine();
    });
}

#[test]
fn a_version_that_fails_changes_one_node_only() {
    paused(async {
        let w = World4::new(6, 3).await;
        w.apply(&program("NodeService", "agent", "agent", "")).await;
        w.ready(120, "NodeService/agent").await;
        w.apply(&program("NodeService", "agent", "broken", "")).await;
        sleep_ms(600_000).await;
        let ready: usize = w.nodes.iter().map(|n| n.0.ready("NodeService/agent").len()).sum();
        assert_eq!(ready, 3, "the old copies stay until the new one works");
        assert_eq!(w.on("NodeService/agent").len(), 4);
        assert_eq!(w.object("NodeService/agent").condition("Ready").unwrap().reason, "RolloutStopped");
        w.apply(&program("NodeService", "agent", "good", "")).await;
        sleep_ms(5_000).await;
        w.ready(400, "NodeService/agent").await;
        w.until(5, "the old ones end", || w.on("NodeService/agent") == [0, 1, 2]).await;
        w.fine();
    });
}

/// `only`, `container` and `readOnly` of `uses`: what is not named does not get into the copy.
#[test]
fn a_program_gets_no_more_than_its_uses_say() {
    paused(async {
        let w = World4::new(9, 1).await;
        let side = format!(
            "      side: {{image: r.example/side@sha256:{}, role: sidecar, resources: {{cpu: 10m, memory: 10Mi}}}}\n",
            "b".repeat(64)
        );
        let more = "  oneVersionOnly: true
  uses:
    - {ref: Volume/data, at: /data, readOnly: true, container: side}
    - {ref: Volume/photos, at: /photos, readOnly: true, container: side}
    - {ref: Secret/keys, as: K, only: [one], container: main}
---
kind: Volume
name: data
spec: {size: 1Gi}
---
kind: Volume
name: photos
spec: {mode: shared, nfs: {server: files.example.com, path: /srv/photos}}
---
kind: Secret
name: keys
spec:
  source: {generate: {keys: {one: {password: 20}, two: {password: 20}}}}
  access: [{to: Service/a}]
";
        let a =
            program("Service", "a", "a", more).replacen("  ports: [{name", &(side + "  ports: [{name"), 1);
        w.apply(&a).await;
        w.ready(120, "Service/a").await;
        w.nodes[0].0.see(|s| {
            let a = &s.copies.values().next().unwrap().a;
            let mounts: Vec<_> =
                a.volumes.iter().map(|m| (m.container.as_str(), m.path.as_str(), m.read_only)).collect();
            assert_eq!(mounts, [("side", "/data", true)]);
            let shared: Vec<_> =
                a.shared.iter().map(|m| (m.container.as_str(), m.path.as_str(), m.read_only)).collect();
            assert_eq!(shared, [("side", "/photos", true)]);
            assert_eq!(a.containers.len(), 2);
            for c in &a.containers {
                let keys: Vec<_> =
                    c.env.iter().map(|e| e.0.as_str()).filter(|k| k.starts_with("K_")).collect();
                assert_eq!(keys, if c.name == "main" { vec!["K_ONE"] } else { vec![] }, "{}", c.name);
            }
        });
        w.fine();
    });
}
#[test]
fn who_may_talk_to_whom() {
    paused(async {
        let w = World4::new(7, 2).await;
        w.core().open_network().await;
        let all = program("Service", "a", "a", "  uses: [{ref: Service/b, as: B}]\n")
            + &program("Service", "b", "b", "")
            + &program("StatefulService", "c", "c", "  copies: 2\n");
        w.apply(&all).await;
        for l in ["Service/a", "Service/b", "StatefulService/c"] {
            w.ready(120, l).await;
        }
        let net = |i: usize| w.nodes[i].0.see(|s| s.network.clone().unwrap());
        sleep_ms(2_000).await;
        for i in [0, 1] {
            let n = net(i);
            assert!(!n.enforce && n.allows.is_empty());
            assert_eq!((n.peers.len(), n.copies.len()), (1, 4));
            assert_eq!(n.peers[0].address.octets(), [100, 64, 2 - i as u8, 1]);
            assert_eq!(n.names.len(), 2);
            assert_eq!(n.names[0].name, "c-0.c.x.e2e.internal");
        }
        // Lasting addresses lead to the node where the copy runs.
        let lasting: usize = net(0).peers[0].lasting.len() + net(1).peers[0].lasting.len();
        assert_eq!(lasting, 2);
        let policy = "---
kind: NetworkPolicy
name: outside
spec:
  allow:
    - {from: {addresses: [10.0.0.0/8]}, to: Service/a, port: 80, why: office}
    - {from: Service/b, to: StatefulService/c, port: 80, why: old, until: 2026-01-01}
    - {from: StatefulService/c, to: Service/a, port: 53, protocol: udp, why: names}
";
        w.apply(&(all.clone() + policy)).await;
        w.ready(60, "NetworkPolicy/outside").await;
        sleep_ms(2_000).await;
        let n = net(1);
        let id = |l: &str| End::Workload(w.object(l).id);
        assert!(n.enforce);
        let may = |a: End, b: End| n.allows.iter().find(|x| x.from == a && x.to == b && x.port == Some(80));
        assert!(may(id("Service/a"), id("Service/b")).unwrap().because.contains("uses.0"));
        assert!(may(id("Service/b"), id("Service/a")).is_none());
        assert!(may(id("Service/b"), id("StatefulService/c")).is_none(), "this rule has ended");
        assert!(may(End::Addresses("10.0.0.0/8".into()), id("Service/a")).is_some_and(|x| !x.udp));
        let names: Vec<_> = n.allows.iter().filter(|x| x.port == Some(53)).map(|x| x.udp).collect();
        assert_eq!(names, [true], "one line opens one protocol");
        let own =
            n.allows.iter().any(|x| x.from == id("StatefulService/c") && x.to == x.from && x.port.is_none());
        assert!(own, "copies of one program reach each other");
        let name = |n: &str, to: &str| {
            format!("---\nkind: Domain\nname: {n}\nspec: {{dnsName: A.corp.example, to: {to}}}\n")
        };
        w.apply(&(all.clone() + policy + &name("first", "Service/a"))).await;
        w.ready(60, "Domain/first").await;
        sleep_ms(1_000).await;
        w.apply(&(all.clone() + policy + &name("first", "Service/a") + &name("second", "Service/b"))).await;
        sleep_ms(60_000).await;
        assert!(!w.object("Domain/second").is_ready(), "two want one name");
        let alias: Vec<_> = net(0).names.into_iter().filter(|n| n.name == "a.corp.example").collect();
        assert_eq!(alias.len(), 1);
        let a = w.object("Service/a").status.get("address").and_then(Value::as_text).unwrap().to_owned();
        assert_eq!(alias[0].addresses[0].to_string(), a);
        // People can ask for the same.
        let ask = async |from: &str, to: &str| {
            let q = Request::Reach { namespace: "/x".into(), from: from.into(), to: to.into() };
            match w.core().ask(q).await.unwrap() {
                Reply::Why(l) => l[0].what.clone(),
                r => panic!("{r:?}"),
            }
        };
        assert_eq!(ask("Service/a", "Service/b").await, "Service/a reaches Service/b");
        assert_eq!(ask("Service/b", "/x/Service/a").await, "Service/b does not reach /x/Service/a");
        // The policy goes, and so does the closed door.
        w.apply(&all).await;
        sleep_ms(60_000).await;
        assert!(net(0).enforce, "three of six objects are much, so it waits for a person");
        for op in w.core().db.view().rows::<crate::db::OpRow>("") {
            w.core().approve(&op.id).await.unwrap();
        }
        w.until(60, "open again", || !net(0).enforce).await;
        w.fine();
    });
}

/// Seen on four machines: the core and the engine that worked were on one, the database on another. The engine gives its
/// orders to a port that is not published, and was refused there for ever.
#[test]
fn an_inner_port_is_for_the_engine_alone() {
    use kermanich_proto::{network::NetworkState, node::CoreAt};
    paused(async {
        let w = World4::new(43, 4).await;
        let a = program("Service", "a", "a", "").replace("{web: 80}", "{web: 80, agent: 8099}");
        let b = program("Service", "b", "b", "  uses: [{ref: Service/a, as: A}]\n");
        w.apply(&(a + &b + &program("Service", "c", "c", ""))).await;
        for l in ["Service/a", "Service/b", "Service/c"] {
            w.ready(120, l).await;
        }
        let ids = ["a", "b", "c"].map(|n| w.object(&format!("Service/{n}")).id);
        let own = |id: &Id| End::Workload(id.clone());
        let (a, b, c) = (own(&ids[0]), own(&ids[1]), own(&ids[2]));
        // `a` is a part of a database now, and `c` is in another namespace.
        let service = w.object("Service/a");
        let db = Object {
            id: Id::fresh(),
            kind: "Postgres".into(),
            name: "orders".into(),
            owner: None,
            spec: Value::Null,
            ..service.clone()
        };
        let far = Id::fresh();
        let mut tx = w.core().db.tx("test");
        tx.save(None, &db);
        tx.save(Some(&service), &Object { owner: Some(db.id.clone()), ..service.clone() });
        let old = w.object("Service/c");
        tx.save(Some(&old), &Object { namespace: far.clone(), ..old.clone() });
        w.core().db.commit(tx).await.unwrap();

        // In this small world machines come over the socket of the core and have no key, which means a core. In a real
        // installation they have one, and say their address.
        let v = w.core().db.view();
        let mut tx = w.core().db.tx("test");
        let mut m: Vec<MachineRow> = nodes::machines(&v);
        assert_eq!(m.len(), 4);
        let ip = |i: usize| std::net::SocketAddr::from(([192, 0, 2, i as u8 + 1], 14600));
        for (i, m) in m.iter_mut().enumerate() {
            m.key = Some(SecretKey::fresh().public());
            tx.put(m.clone());
            let row: NodeRow = v.row(m.node.as_str()).unwrap();
            tx.put(NodeRow { hello: Hello { endpoint: Some(ip(i)), ..row.hello.clone() }, ..row });
        }
        w.core().db.commit(tx).await.unwrap();
        // A member and the agent beside it have different keys, so the address tells.
        let member = |i: usize| CoreAt { key: SecretKey::fresh().public(), address: ip(i) };
        let now = |members: &[CoreAt]| crate::network::picture(&w.core().db.view(), members, "e2e", 0);
        let senders = |s: &NetworkState| {
            let mut l: Vec<_> =
                s.copies.iter().filter(|x| own(&x.workload) == own(&crate::network::cores())).collect();
            l.sort_by_key(|x| x.address);
            l.iter().map(|x| x.address).collect::<Vec<_>>()
        };
        let at = |l: &[usize]| {
            let mut l: Vec<_> = l.iter().map(|i| m[*i].address).collect();
            l.sort();
            l
        };
        let may = |s: &NetworkState, from: &End, port: u16| {
            assert!(s.enforce);
            let any = matches!(from, End::Workload(x) if *x != crate::network::cores());
            let sends = |x: &End| x == from || any && *x == End::AnyWorkload;
            let gets = |x: &End| *x == a || *x == End::AnyWorkload;
            s.allows
                .iter()
                .any(|x| sends(&x.from) && gets(&x.to) && x.port.is_none_or(|p| p == port) && !x.udp)
        };
        let engine = End::Workload(crate::network::cores());
        let everybody = [&b, &c, &End::Nodes, &End::Outside, &End::Edge];
        let closed = |s: &NetworkState| {
            assert!(may(s, &engine, 8099));
            for from in everybody {
                assert!(!may(s, from, 8099), "{from:?} reaches the port of the engine: {:#?}", s.allows);
            }
        };
        let s = now(&[member(0), member(1)]);
        closed(&s);
        assert_eq!(senders(&s), at(&[0, 1]), "only the machines with a core");
        assert!(may(&s, &b, 80) && may(&s, &End::Nodes, 80) && !may(&s, &c, 80));
        // Members come and go. If no list was ever known, the engine must not lose its database.
        assert_eq!(senders(&now(&[member(1), member(2)])), at(&[1, 2]));
        assert_eq!(senders(&now(&[])), at(&[0, 1, 2, 3]));

        // Whatever people write, it opens what is published.
        let to =
            |t: &str| Value::map([("from", Value::from("any")), ("to", t.into()), ("why", "a test".into())]);
        let with = |v: Value, port: i64| {
            let Value::Map(mut m) = v else { panic!() };
            m.insert("port".into(), Value::Int(port));
            Value::Map(m)
        };
        let policy = |n: &str, namespace: &Id, spec: Value| Object {
            id: Id::fresh(),
            kind: "NetworkPolicy".into(),
            name: n.into(),
            namespace: namespace.clone(),
            owner: None,
            spec,
            ..service.clone()
        };
        let from = |f: &str, v: Value| {
            let Value::Map(mut m) = v else { panic!() };
            m.insert("from".into(), f.into());
            Value::Map(m)
        };
        let l = [
            to("Postgres/orders"),
            to("any"),
            with(to("Postgres/orders"), 8099),
            with(to("any"), 8099),
            from("outside", to("Postgres/orders")),
            from("Service/b", to("Service/a")),
        ];
        let rules = policy("p", &service.namespace, Value::map([("allow", Value::List(l.to_vec()))]));
        let root = w.core().db.view().namespace_at("/").map_or_else(|| service.namespace.clone(), |n| n.id);
        let above = policy(
            "all",
            &root,
            Value::map([("allow", Value::List(vec![to("any"), with(to("any"), 8099)]))]),
        );
        let mut tx = w.core().db.tx("test");
        tx.save(None, &rules);
        tx.save(None, &above);
        w.core().db.commit(tx).await.unwrap();
        let s = now(&[member(0), member(1)]);
        closed(&s);
        assert!(may(&s, &c, 80) && may(&s, &End::Outside, 80), "the published one is open as written");
        assert!(s.allows.iter().any(|x| x.to == b && x.port.is_none()), "and other programs as before");

        // It is still there while the database goes, for what the engine has to end in it.
        let mut tx = w.core().db.tx("test");
        let db = w.core().db.view().object(&db.id).unwrap();
        tx.save(Some(&db), &Object { state: State::Retiring, ..db.clone() });
        w.core().db.commit(tx).await.unwrap();
        let s = now(&[member(0)]);
        closed(&s);
        assert!(may(&s, &End::Nodes, 80));
    });
}
/// Without a word from anybody, only what files say is open. A policy that reports opens its own namespace.
#[test]
fn a_new_installation_begins_closed() {
    paused(async {
        let mut w = World4::new(41, 2).await;
        let all = program("Service", "a", "a", "  uses: [{ref: Service/b, as: B}]\n")
            + &program("Service", "b", "b", "")
            + &program("Service", "c", "c", "");
        w.apply(&all).await;
        for l in ["Service/a", "Service/b", "Service/c"] {
            w.ready(120, l).await;
        }
        sleep_ms(2_000).await;
        let may = |w: &World4, a: &End, b: &End| {
            let n = w.nodes[1].0.see(|s| s.network.clone().unwrap());
            assert!(n.enforce);
            let one =
                |e: &End, want: &End| e == want || matches!((e, want), (End::AnyWorkload, End::Workload(_)));
            n.allows.iter().any(|x| one(&x.from, a) && one(&x.to, b))
        };
        let id = |w: &World4, l: &str| End::Workload(w.object(l).id);
        let (a, b, c) = (id(&w, "Service/a"), id(&w, "Service/b"), id(&w, "Service/c"));
        assert!(may(&w, &a, &b));
        assert!(!may(&w, &b, &a) && !may(&w, &a, &c) && !may(&w, &a, &End::Outside));
        assert!(!may(&w, &End::Outside, &a) && !may(&w, &End::Nodes, &a));

        // It is written down: another core knows it too.
        w.start();
        sleep_ms(5_000).await;
        assert!(!may(&w, &a, &c));

        // The proxy of every machine may bring its spans to a service here, and nothing else may.
        let at = w.object("Service/c").status.get("address").and_then(Value::as_text).unwrap().to_owned();
        let spans =
            format!("---\nkind: Telemetry\nname: t\nspec: {{alsoSend: [{{to: \"http://{at}:80\"}}]}}\n");
        w.apply(&(all.clone() + &spans)).await;
        sleep_ms(5_000).await;
        assert!(may(&w, &End::Nodes, &c) && !may(&w, &End::Nodes, &b));

        let open = "---\nkind: NetworkPolicy\nname: open\nspec: {mode: report}\n";
        w.apply(&(all.clone() + open)).await;
        w.ready(60, "NetworkPolicy/open").await;
        sleep_ms(2_000).await;
        assert!(may(&w, &a, &c) && may(&w, &a, &End::Outside));
        // It lifts the default only, never a policy that closes.
        let shut = "---\nkind: NetworkPolicy\nname: shut\nspec: {}\n";
        w.apply(&(all.clone() + open + shut)).await;
        w.ready(60, "NetworkPolicy/shut").await;
        sleep_ms(2_000).await;
        assert!(!may(&w, &a, &c));
        w.apply(&all).await;
        sleep_ms(60_000).await;
        assert!(!may(&w, &a, &c), "closed again without any policy");
        w.fine();
    });
}

// ---- joining ----

#[test]
fn a_token_admits_one_machine_once() {
    paused(async {
        let w = World4::new(8, 1).await;
        w.core().links.nodes.set_cores(vec![kermanich_proto::node::CoreAt {
            address: "10.0.0.1:14610".parse().unwrap(),
            key: SecretKey::fresh().public(),
        }]);
        let add = |name: &str| {
            Request::Cluster(ClusterRequest::AddNode { name: name.into(), labels: BTreeMap::new() })
        };
        let secret = async |name: &str| match w.core().ask(add(name)).await.unwrap() {
            Reply::Cluster(ClusterReply::Token(t)) => JoinToken::read(&t).unwrap().secret,
            x => panic!("{x:?}"),
        };
        let facts = w.core().db.view().rows::<NodeRow>("")[0].hello.clone();
        // The real one has its own.
        let facts = Hello { tunnel_key: String::new(), ..facts };
        let ask = async |secret: &str, key: &SecretKey, route: &str| {
            let q = JoinRequest {
                secret: secret.into(),
                name: "x".into(),
                facts: facts.clone(),
                routes: vec!["0.0.0.0/0".into(), route.into()],
                proof: None,
            };
            let db = &w.core().db;
            let mut tx = db.tx("test");
            let a = nodes::join(&db.view(), &mut tx, &q, &key.public(), "e2e", &[]);
            db.commit(tx).await.unwrap();
            a
        };
        let refused = |a: JoinAnswer| matches!(a, JoinAnswer::Refused { .. });
        let pending = |a: JoinAnswer| matches!(a, JoinAnswer::Pending { .. });
        let (one, two) = (SecretKey::fresh(), SecretKey::fresh());
        let s = secret("n9").await;
        assert!(refused(ask("made up", &one, "10.0.0.0/8").await));
        for route in ["100.64.0.0/10", "100.100.0.0/16", "100.0.0.0/8"] {
            assert!(refused(ask(&s, &one, route).await), "{route}");
        }
        assert!(pending(ask(&s, &one, "10.0.0.0/8").await));
        assert!(pending(ask(&s, &one, "10.0.0.0/8").await), "the same machine may ask again");
        assert!(refused(ask(&s, &two, "10.0.0.0/8").await));
        assert!(refused(ask(&s, &one, "10.0.0.0/8").await), "nobody knows which of the two is the right one");
        let f = one.public().fingerprint();
        let accept =
            |name: &str, f: &str| ClusterRequest::AcceptNode { name: name.into(), fingerprint: f.into() };
        assert_eq!(w.ask(accept("n9", &f)).await.unwrap_err().code, "NotFound");
        // Too late.
        let s = secret("n9").await;
        sleep_ms(16 * 60_000).await;
        assert!(refused(ask(&s, &one, "10.0.0.0/8").await));
        // As it should be.
        let s = secret("n9").await;
        assert!(pending(ask(&s, &one, "10.0.0.0/8").await));
        assert_eq!(w.ask(accept("n9", "SHA256:other")).await.unwrap_err().code, "WrongKey");
        w.ask(accept("n9", &f)).await.unwrap();
        let JoinAnswer::Accepted(a) = ask(&s, &one, "10.0.0.0/8").await else { panic!() };
        assert_eq!((a.name.as_str(), a.address.octets()), ("n9", [100, 64, 2, 1]));
        assert!(refused(ask(&s, &two, "10.0.0.0/8").await));
    });
}

/// A new mainboard, a cleared TPM or a theft: the node keeps its place, and only the key changes.
#[test]
fn a_node_gets_a_new_key_and_stays_what_it_is() {
    paused(async {
        let w = World4::new(13, 2).await;
        w.core().links.nodes.set_cores(vec![kermanich_proto::node::CoreAt {
            address: "10.0.0.1:14610".parse().unwrap(),
            key: SecretKey::fresh().public(),
        }]);
        w.apply(&program("StatefulService", "db", "db", DB)).await;
        w.ready(200, "StatefulService/db").await;
        let db = &w.core().db;
        let row = |name: &str| nodes::machines(&db.view()).into_iter().find(|m| m.name == name).unwrap();
        let before = row("n2");
        let hello = db.view().row::<NodeRow>(before.node.as_str()).unwrap().hello;
        let (old, new, other) = (SecretKey::fresh(), SecretKey::fresh(), SecretKey::fresh());
        let mut tx = db.tx("test");
        tx.put(nodes::MachineRow {
            key: Some(old.public()),
            blocked: Some("two of them".into()),
            ..before.clone()
        });
        db.commit(tx).await.unwrap();
        let replace = |name: &str| Request::Cluster(ClusterRequest::ReplaceKey { name: name.into() });
        let token = async |name: &str| match w.core().ask(replace(name)).await {
            Ok(Reply::Cluster(ClusterReply::Token(t))) => Ok(JoinToken::read(&t).unwrap().secret),
            Ok(x) => panic!("{x:?}"),
            Err(f) => Err(f.code),
        };
        assert_eq!(token("n7").await.unwrap_err(), "NotFound");
        let ask = async |secret: &str, key: &SecretKey| {
            // It still has its tunnel key, and that one is its own.
            let q = JoinRequest {
                secret: secret.into(),
                name: "n2".into(),
                facts: hello.clone(),
                routes: vec![],
                proof: None,
            };
            let mut tx = db.tx("test");
            let a = nodes::join(&db.view(), &mut tx, &q, &key.public(), "e2e", &[]);
            db.commit(tx).await.unwrap();
            a
        };
        let admit = |key: &SecretKey, proven: bool| {
            let k = key.public();
            let h = Hello { key: Some(k), ..hello.clone() };
            nodes::admit(&db.view(), &mut db.tx("test"), &h, proven.then_some(&k))
        };
        let s = token("n2").await.unwrap();
        assert!(matches!(ask(&s, &new).await, JoinAnswer::Pending { .. }));
        assert!(
            admit(&old, true).is_ok() && admit(&new, true).is_err(),
            "nothing changes before a person says so"
        );
        let accept = |f: String| ClusterRequest::AcceptNode { name: "n2".into(), fingerprint: f };
        assert_eq!(w.ask(accept(other.public().fingerprint())).await.unwrap_err().code, "WrongKey");
        w.ask(accept(new.public().fingerprint())).await.unwrap();
        let JoinAnswer::Accepted(a) = ask(&s, &new).await else { panic!() };
        assert_eq!((&a.node, a.address), (&before.node, before.address));
        let after = row("n2");
        assert_eq!((after.key, &after.labels, after.blocked), (Some(new.public()), &before.labels, None));
        assert_eq!(nodes::machines(&db.view()).len(), 2);
        assert!(admit(&old, true).is_err() && admit(&new, true).is_ok(), "the old key opens nothing");
        // What `kermanich uninstall` asks. A machine that is still here must never be told that it is not.
        let known = async |key: &SecretKey, node: Id| {
            let q = signin::Request::Machine { key: key.public(), node };
            let (tx, _rx) = tokio::sync::mpsc::channel(16);
            match w.core().api.answer(crate::signin::COMPUTER, Request::SignIn(q), &tx).await {
                Ok(Reply::SignIn(signin::Reply::Machine { known })) => known,
                x => panic!("{x:?}"),
            }
        };
        assert_eq!(known(&new, Id::fresh()).await.as_deref(), Some("node n2"), "by its key");
        assert_eq!(known(&old, before.node.clone()).await.as_deref(), Some("node n2"), "by its number");
        assert_eq!(known(&old, Id::fresh()).await, None);
        w.core().links.nodes.set_cores(vec![kermanich_proto::node::CoreAt {
            address: "10.0.0.3:14610".parse().unwrap(),
            key: other.public(),
        }]);
        assert_eq!(known(&other, Id::fresh()).await.as_deref(), Some("member"));
        // On the machine itself, over the socket that only root opens, a new key needs no token.
        assert!(admit(&other, false).is_ok());
    });
}

/// Growing from one machine to three is worth nothing if everything stays on the first.
#[test]
fn copies_move_to_new_machines_one_at_a_time() {
    paused(async {
        let mut w = World4::new(11, 1).await;
        w.apply(&(program("Service", "web", "web", WEB) + &program("StatefulService", "db", "db", DB))).await;
        w.ready(200, "Service/web").await;
        w.ready(200, "StatefulService/db").await;
        assert_eq!(w.on("Service/web"), [0, 0, 0]);
        w.add(2);
        w.add(3);
        let all: Vec<FakeNode> = w.nodes.iter().map(|n| n.0.clone()).collect();
        let seen = Arc::new(Mutex::new((3, 0)));
        let (l, mut watcher) = (seen.clone(), JoinSet::new());
        watcher.spawn(async move {
            loop {
                sleep_ms(100).await;
                let up = all.iter().map(|n| n.ready("Service/web").len()).sum::<usize>();
                let mut l = l.lock().unwrap();
                *l = (l.0.min(up), l.1.max(up));
            }
        });
        // Not at once: a machine that has just come may go again.
        sleep_ms(50_000).await;
        assert_eq!(w.on("Service/web"), [0, 0, 0]);
        w.until(400, "spread", || w.on("Service/web") == [0, 1, 2]).await;
        assert_eq!(*seen.lock().unwrap(), (3, 4), "never fewer, and one more at most");
        // Then it is quiet, and what has a disk has not moved.
        let started = || w.nodes.iter().map(|n| n.0.see(|s| s.started)).sum::<usize>();
        let before = started();
        sleep_ms(3_600_000).await;
        assert_eq!((started(), w.on("StatefulService/db")), (before, vec![0, 0, 0]));
        w.fine();
    });
}

#[test]
fn a_member_token_admits_one_key() {
    paused(async {
        let w = World4::new(9, 1).await;
        let db = &w.core().db;
        let mut tx = db.tx("test");
        let secret = nodes::token(&db.view(), &mut tx, "m2", BTreeMap::new(), true, None).unwrap();
        db.commit(tx).await.unwrap();
        let (one, two) = (SecretKey::fresh().public(), SecretKey::fresh().public());
        let join = |v: &View, tx: &mut Tx, name: &str, key: &PublicKey, member| {
            let q = JoinMember {
                secret: secret.clone(),
                id: 7,
                name: name.into(),
                address: "192.0.2.12:14611".into(),
                key: *key,
                program: Program::default(),
                proof: vec![],
            };
            crate::newcomers::join(v, tx, &q, "e2e", true, member)
        };
        let show = async |name: &str, key| {
            let mut tx = db.tx("test");
            let r = join(&db.view(), &mut tx, name, key, false);
            db.commit(tx).await.unwrap();
            r.is_ok()
        };
        assert!(!show("m3", &one).await);
        assert!(show("m2", &one).await && show("m2", &one).await);
        assert!(!show("m2", &two).await, "somebody else has seen the token");
        // It admits a member, not a node.
        let facts = db.view().rows::<NodeRow>("")[0].hello.clone();
        let q = JoinRequest { secret: secret.clone(), name: "m2".into(), facts, routes: vec![], proof: None };
        let a = nodes::join(&db.view(), &mut db.tx("test"), &q, &one, "e2e", &[]);
        assert!(matches!(a, JoinAnswer::Refused { .. }));
        // Later only a member may ask again, and one that was taken out is none.
        sleep_ms(16 * 60_000).await;
        assert!(!show("m2", &one).await);
        let late = |member| join(&db.view(), &mut db.tx("test"), "m2", &one, member).is_ok();
        assert!(late(true));
        let mut tx = db.tx("test");
        nodes::forget_member_tokens(&db.view(), &mut tx, "m2", &one);
        db.commit(tx).await.unwrap();
        assert!(!late(true));
    });
}

/// The controllers look before they ask for a copy. This is what stands behind them when the picture
/// was old.
#[test]
fn a_place_that_is_taken_is_refused() {
    paused(async {
        let w = World4::new(10, 2).await;
        let disk = "---\nkind: Volume\nname: data\nspec: {size: 1Gi}\n";
        let uses = "  uses: [{ref: Volume/data, at: /data}]\n";
        w.apply(
            &(program("StatefulService", "db", "db", "") + disk + &program("Service", "one", "one", uses)),
        )
        .await;
        w.ready(120, "StatefulService/db").await;
        w.ready(120, "Service/one").await;
        let (db, c) = (&w.core().db, &w.core().api.c);
        let again = async |label: &str| {
            let o = w.object(label);
            let old = db.view().copies(&o.id).remove(0);
            let p = Perform {
                subject: crate::driver::subject(
                    &db.view(),
                    &o,
                    &db.view().row::<crate::db::Work>(o.id.as_str()).unwrap(),
                    "e2e",
                    None,
                    db.world.now(),
                ),
                call: Call {
                    step: "copy".into(),
                    effect: Effect::Create,
                    again: Again::Token,
                    target: None,
                    loss: kermanich_model::Loss::Nothing,
                    longest_seconds: 1,
                    request: Value::Null,
                },
                token: Id::from_parts(db.world.now(), 7).to_string(),
                fresh_name: String::new(),
                attempt: 1,
            };
            let s = place::Start {
                version: &old.version,
                count: 1,
                run: None,
                env: vec![],
                deadline_seconds: None,
            };
            match place::start_as(c, &p, s, old.slot.clone(), None, |_, _| Ok(())).await {
                Outcome::Refused { fault, .. } => fault.code,
                o => panic!("{o:?}"),
            }
        };
        assert_eq!(again("StatefulService/db").await, "NumberInUse");
        assert_eq!(again("Service/one").await, "VolumeInUse");
    });
}

// ---- the scheduler at full size ----

/// `cargo test --release -p kermanich-control -- --ignored ten_thousand --nocapture`
#[test]
#[ignore = "measures time, so it wants a release build and a quiet machine"]
fn ten_thousand_copies_on_five_hundred_nodes() {
    let dir = std::env::temp_dir().join(format!("kerm-schedule-{}", std::process::id()));
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    rt.block_on(async {
        use kermanich_store::DiskStore;
        let store = Arc::new(DiskStore::open(&dir, kermanich_store::Options::default()).await.unwrap());
        let term = store.leading().borrow().me.unwrap();
        let mut m = Machine::new(1);
        m.world = World::real();
        let hello = FakeNode::numbered(&m, 1, None).0.hello().clone();
        let db = Db::new(store.clone(), m.world.clone()).at_term(term);
        let mut tx = db.tx("test");
        for n in 0..500u32 {
            let node = Id::from_parts(START, u128::from(n));
            let address = std::net::Ipv4Addr::from(0x6440_0101 + (n << 8));
            let h = kermanich_proto::node::Hello { node, address, name: format!("n{n}"), ..hello.clone() };
            nodes::admit(&db.view(), &mut tx, &h, None).unwrap();
            tx.put(NodeRow { rev: 0, hello: h, booted: 0 });
        }
        db.commit(tx).await.unwrap();
        let objects: String =
            (0..1000).map(|i| program("Service", &format!("s{i}"), "s", "  copies: 10\n")).collect();
        let (nodes, _wakes) = Nodes::new();
        let c = Context {
            db: db.clone(),
            installation: "e2e".into(),
            nodes,
            courier: m.courier.clone(),
            authorities: Default::default(),
            up_since: 0,
        };
        let mut engines = Engines::default();
        builtin::install(&mut engines, &c);
        let planner = Planner::new(db.clone(), Arc::new(engines), "e2e");
        let l = load(&files(&objects), "targets/dev").unwrap();
        planner.apply(&l, &from("targets/dev"), None).await.unwrap();
        let all = db.view().of_kind("Service");
        assert_eq!(all.len(), 1000);
        let begin = std::time::Instant::now();
        let work = Arc::new(Mutex::new(all));
        let mut tasks = JoinSet::new();
        for _ in 0..64 {
            let (c, work) = (c.clone(), work.clone());
            tasks.spawn(async move {
                loop {
                    let Some(o) = work.lock().unwrap().pop() else { return };
                    place_all(&c, &o).await;
                }
            });
        }
        tasks.join_all().await;
        let took = begin.elapsed();
        let v = db.view();
        let copies = v.rows::<CopyRow>("");
        let mut per: BTreeMap<&Id, usize> = BTreeMap::new();
        copies.iter().for_each(|c| *per.entry(&c.node).or_default() += 1);
        let most = per.values().max();
        println!("{} copies on {} nodes in {took:?}, at most {most:?} on one", copies.len(), per.len());
        assert_eq!((copies.len(), per.len()), (10_000, 500));
        assert!(took.as_secs_f64() < 5.0);
        // Ten copies of one service are on ten nodes.
        for o in v.of_kind("Service") {
            let on: BTreeSet<Id> = v.copies(&o.id).into_iter().map(|c| c.node).collect();
            assert_eq!(on.len(), 10);
        }
        store.close().await;
    });
    let _ = std::fs::remove_dir_all(dir);
}
async fn place_all(c: &Context, o: &Object) {
    use kermanich_proto::engine::{Outcome, Perform};
    let v = c.db.view();
    let version = crate::compile::compile(&v, o, "e2e").unwrap().template.version;
    let p = Perform {
        subject: crate::driver::subject(&v, o, &v.work(&o.id), "e2e", None, 0),
        call: kermanich_proto::engine::Call {
            step: "start".into(),
            effect: kermanich_proto::engine::Effect::Create,
            again: kermanich_proto::engine::Again::Harmless,
            target: None,
            loss: kermanich_model::Loss::Nothing,
            longest_seconds: 60,
            request: Value::Null,
        },
        token: c.db.world.id().to_string(),
        fresh_name: String::new(),
        attempt: 1,
    };
    let s = place::Start { version: &version, count: 10, run: None, env: vec![], deadline_seconds: None };
    let r = place::start(c, &p, s, |_, _| Ok(())).await;
    assert!(matches!(r, Outcome::Done { .. }), "{r:?}");
}

#[test]
fn certificates_carry_one_name() {
    paused(async {
        let w = World4::new(8, 1).await;
        let with = |identity: &str| {
            program("Service", "a", "a", "")
                .replace("  pod:\n", &format!("  pod:\n    identity: {identity}\n"))
        };
        let who = || {
            let l = w.core().links.placements.now().copies;
            l.into_iter().map(|c| c.identity).collect::<BTreeSet<_>>()
        };
        w.apply(&(with("{certificate: true}") + &program("Service", "b", "b", ""))).await;
        w.ready(120, "Service/a").await;
        w.ready(120, "Service/b").await;
        // A program that did not ask for one is not in the table at all.
        assert_eq!(who(), [Some(w.object("Service/a").id)].into());
        let shared = with("{certificate: true, as: Identity/shared}");
        w.apply(&shared).await;
        sleep_ms(30_000).await;
        assert_eq!(who(), [Some(w.object("Service/a").id)].into(), "nothing changes before it exists");
        w.apply(&(shared + "---\nkind: Identity\nname: shared\nspec: {}\n")).await;
        w.until(120, "the other name", || who() == [Some(w.object("Identity/shared").id)].into()).await;
    });
}

/// Somebody has taken over one node. It may say what it likes about its own copies, and nothing
/// about those of others.
#[test]
fn a_node_speaks_only_for_its_own_copies() {
    use kermanich_proto::node::{CopyState, CopyUse, FromNode, Pulse};
    paused(async {
        let w = World4::new(3, 4).await;
        w.apply(
            &(program("StatefulService", "db", "db", DB)
                + &program("Service", "web", "web", "  copies: 4\n")),
        )
        .await;
        w.ready(120, "StatefulService/db").await;
        w.ready(120, "Service/web").await;
        let evil = &w.nodes[1].0;
        let all = || w.core().db.view().rows::<CopyRow>("");
        let (mine, others): (Vec<_>, Vec<_>) = all().into_iter().partition(|c| c.node == evil.id);
        assert!(!mine.is_empty() && others.len() >= 3);
        let say = |c: &CopyRow, phase, ready, address: &str, restarts| {
            let (copy, revision) = (c.id.clone(), c.revision + 1_000);
            evil.say(FromNode::Copy(CopyState {
                copy,
                revision,
                phase,
                ready,
                address: Some(address.parse().unwrap()),
                restarts,
                exit_code: None,
                reason: String::new(),
                text: String::new(),
                last_output: String::new(),
                at: 0,
            }));
        };
        let row = |c: &CopyRow| w.core().db.view().copy(&c.id).unwrap();
        for c in &others {
            for (phase, ready) in [(Phase::Running, true), (Phase::Running, false), (Phase::Gone, false)] {
                say(c, phase, ready, "100.64.9.9", 77);
                sleep_ms(1_000).await;
                let now = row(c);
                assert_eq!((now.phase, now.ready, now.address), (c.phase, c.ready, c.address), "{phase:?}");
                assert_ne!(now.restarts, 77);
            }
        }
        // For its own copy it is believed, but not with an address that belongs to somebody else.
        let c = mine.iter().find(|c| c.slot.is_none()).unwrap();
        say(c, Phase::Running, true, &others[0].address.unwrap().to_string(), 77);
        sleep_ms(1_000).await;
        assert_eq!((row(c).restarts, row(c).address), (77, c.address));

        let used = |cpu_usec| CopyUse {
            copy: others[0].id.clone(),
            cpu_usec,
            memory: 3 << 40,
            out_of_memory: 1_000,
            requests: None,
            cpu_pressure: None,
            memory_pressure: None,
        };
        for i in 0..4 {
            evil.say(FromNode::Pulse(Pulse { copies: vec![used(i << 40)], ..Pulse::default() }));
            sleep_ms(5_000).await;
        }
        let usage = w.core().links.nodes.usage.lock().unwrap();
        let points = usage.copies.get(&others[0].id).map(|l| l.points.iter().map(|p| p.memory_kib).max());
        assert!(points.flatten().is_none_or(|m| m < 3 << 30), "the use of a foreign copy");
    });
}

/// Every node writes the tunnel keys of all others into its settings.
#[test]
fn a_node_cannot_take_the_tunnel_of_another() {
    paused(async {
        let w = World4::new(1, 3).await;
        let db = &w.core().db;
        let v = db.view();
        let hello = |i: usize| v.row::<NodeRow>(w.nodes[i].0.id.as_str()).unwrap().hello;
        let other = hello(2).tunnel_key;
        assert!(!other.is_empty() && hello(1).tunnel_key != other);
        let admit = |tunnel_key: String| {
            let h = kermanich_proto::node::Hello { tunnel_key, ..hello(1) };
            nodes::admit(&v, &mut db.tx("test"), &h, h.key.as_ref())
        };
        admit(hello(1).tunnel_key).unwrap();
        let more = format!("{other}\n[Peer]\nPublicKey = {other}\nAllowedIPs = 100.64.0.0/10");
        for bad in [other, more, "key".into()] {
            assert!(admit(bad).unwrap_err().contains("tunnel key"));
        }
    });
}

/// Its disk went with the machine. Nobody makes an empty one by himself, and nobody calls it ready.
#[test]
fn a_disk_on_a_dead_machine_is_asked_about() {
    paused(async {
        let mut w = World4::new(5, 3).await;
        let disk = "---\nkind: Volume\nname: files\nspec: {size: 1Gi}\n";
        let all = program(
            "Service",
            "web",
            "web",
            "  copies: 1\n  oneVersionOnly: true\n  uses: [{ref: Volume/files, at: /data}]\n",
        ) + disk;
        w.apply(&all).await;
        w.ready(120, "Service/web").await;
        let i = w.on("Service/web")[0];
        w.power_off(i);
        w.until(90, "lost", || w.state(i) == NodeState::Lost).await;
        let name = format!("n{}", i + 1);
        w.ask(ClusterRequest::ConfirmDead { name, boot: "b".into(), reason: "burnt".into() }).await.unwrap();
        let asked = || {
            let ops = w.core().db.view().rows::<crate::db::OpRow>("");
            ops.into_iter().find(|o| matches!(&o.kind, crate::db::OpKind::Question { code, answer: None, .. } if code == "DataMissing"))
        };
        w.until(7200, "a question", || asked().is_some()).await;
        assert!(!w.object("Volume/files").is_ready());
        assert!(w.on("Service/web").iter().all(|n| *n == i), "nothing starts with an empty disk by itself");
        let q = asked().unwrap().id;
        w.core().ask(Request::Answer { question: q, choice: "create-empty".into() }).await.unwrap();
        w.ready(300, "Service/web").await;
        assert!(w.on("Service/web").iter().all(|n| *n != i));
        w.fine();
    });
}

/// The disk of a machine dies and the machine lives. An answer of a person makes one empty disk there, and no second.
#[test]
fn an_empty_disk_takes_the_place_of_a_dead_one_on_the_same_machine() {
    use crate::db::{OpKind, OpRow, VolumeRow};
    use kermanich_proto::node::{ANEW, VolumeIs, VolumeWant};
    paused(async {
        let mut w = World4::new(31, 3).await;
        let disk = |size: &str| format!("---\nkind: Volume\nname: files\nspec: {{size: {size}}}\n");
        let web = "  copies: 1\n  oneVersionOnly: true\n  uses: [{ref: Volume/files, at: /data}]\n";
        let all = |size: &str| program("Service", "web", "web", web) + &disk(size);
        w.apply(&all("1Gi")).await;
        w.ready(120, "Service/web").await;
        let i = w.on("Service/web")[0];
        let id = w.object("Volume/files").id;
        let row = |w: &World4| w.core().db.view().row::<VolumeRow>(id.as_str()).unwrap();
        let asked = |w: &World4| {
            let ops = w.core().db.view().rows::<OpRow>("");
            ops.into_iter().find_map(|o| match o.kind {
                OpKind::Question { code, answer: None, answers, question } if code == "DataMissing" => {
                    Some((o.id, answers, question))
                }
                _ => None,
            })
        };
        let answer = async |w: &World4, choice: &str| {
            let question = asked(w).unwrap().0;
            w.core().ask(Request::Answer { question, choice: choice.into() }).await.unwrap();
        };
        // The machine is switched off, gets a new disk with an empty group of the same name, and comes back.
        let change_disk = async |w: &mut World4| {
            w.power_off(i);
            sleep_ms(10_000).await;
            w.nodes[i].0.state.lock().unwrap().lose_disks();
            w.power_on(i);
            w.until(600, "a question", || asked(w).is_some()).await;
            assert_eq!(w.nodes[i].0.see(|s| s.volumes[&id].1), VolumeIs::Missing);
        };
        change_disk(&mut w).await;
        assert_eq!(asked(&w).unwrap().1, ["look-again", "create-empty"]);
        answer(&w, "look-again").await;
        sleep_ms(60_000).await;
        assert!(asked(&w).is_some() && !w.object("Volume/files").is_ready(), "to look again makes nothing");
        answer(&w, "create-empty").await;
        w.ready(300, "Service/web").await;
        assert_eq!(w.on("Service/web"), [i], "on the machine where it was");
        let decision = |w: &World4| match row(w).want {
            VolumeWant::Exists { first, anew, .. } => (first, anew.unwrap()),
            x => panic!("{x:?}"),
        };
        let one = decision(&w);
        assert!(!one.0, "the core has seen that it is there");
        // The same once more. The old answer does not count for it, also not when the size changes meanwhile.
        change_disk(&mut w).await;
        w.apply(&all("2Gi")).await;
        sleep_ms(600_000).await;
        assert!(asked(&w).is_some() && !w.object("Volume/files").is_ready());
        assert_eq!(w.nodes[i].0.see(|s| s.volumes[&id].1), VolumeIs::Missing);
        // Now the agent is one that would not understand the answer. The question changes with it, so whoever has the
        // old one on the screen is refused.
        w.power_off(i);
        sleep_ms(10_000).await;
        w.nodes[i].0.state.lock().unwrap().lacks = vec![ANEW];
        w.power_on(i);
        let knows = |w: &World4| {
            let r = w.core().db.view().row::<crate::db::NodeRow>(w.nodes[i].0.id.as_str()).unwrap();
            r.hello.features.iter().any(|f| f == ANEW)
        };
        w.until(120, "the hello of the old agent", || !knows(&w)).await;
        let (before, before_that) = (row(&w).order, decision(&w));
        w.until(600, "another question", || asked(&w).is_some_and(|a| a.1.len() == 1)).await;
        let (question, answers, text) = asked(&w).unwrap();
        let late = Request::Answer { question, choice: "create-empty".into() };
        assert_eq!(w.core().ask(late).await.unwrap_err().code, "BadAnswer");
        assert!(
            answers == ["look-again"] && text.contains("too old") && text.contains(&format!("on n{}", i + 1)),
            "{text}"
        );
        assert_eq!((row(&w).order, decision(&w)), (before, before_that), "nothing was ordered");
        // It is brought up to date.
        w.power_off(i);
        sleep_ms(10_000).await;
        w.nodes[i].0.state.lock().unwrap().lacks.clear();
        w.power_on(i);
        w.until(120, "the hello of the new agent", || knows(&w)).await;
        answer(&w, "look-again").await;
        w.until(120, "the real question", || asked(&w).is_some_and(|a| a.1.len() == 2)).await;
        // The machine is off when the answer comes, and the size changes before it hears of it.
        w.power_off(i);
        answer(&w, "create-empty").await;
        sleep_ms(3_000).await;
        w.apply(&all("3Gi")).await;
        sleep_ms(10_000).await;
        w.power_on(i);
        w.ready(600, "Service/web").await;
        assert_ne!(decision(&w).1, one.1, "another answer, another decision");
        assert!(asked(&w).is_none());
        // The disk dies under a program that goes on without it. The answer ends that program too.
        let copy = w.nodes[i].0.ready("Service/web")[0].clone();
        w.nodes[i].0.state.lock().unwrap().lose_disks();
        w.until(600, "a question", || asked(&w).is_some()).await;
        assert_eq!(w.nodes[i].0.ready("Service/web"), std::slice::from_ref(&copy));
        answer(&w, "create-empty").await;
        w.until(300, "the old copy ends", || !w.nodes[i].0.see(|s| s.copies.contains_key(&copy))).await;
        w.ready(300, "Service/web").await;
        assert!(asked(&w).is_none() && w.on("Service/web") == [i]);
        w.fine();
    });
}

/// After a restore nobody gets an order, and only named machines count as dead.
#[test]
fn a_restored_core_waits_for_a_person() {
    use kermanich_proto::cluster::BackupView;
    paused(async {
        let mut w = World4::new(5, 3).await;
        let web = program("Service", "web", "web", "  copies: 3\n");
        w.apply(&web).await;
        w.ready(120, "Service/web").await;
        let from = BackupView { name: "b".into(), member: "n1".into(), ..BackupView::default() };
        w.power_off(2);
        crate::backup::hold(&w.core().db, &from).await.unwrap();
        w.start();
        w.apply(&program("Service", "web", "web2", "  copies: 3\n")).await;
        sleep_ms(600_000).await;
        // The driver runs in this test. In the real program the leader does not even start it.
        let new = |w: &World4| -> usize {
            let is = |c: &super::node::OnNode| format!("{:?}", c.a.containers[0].args).contains("web2");
            w.nodes.iter().map(|n| n.0.see(|s| s.copies.values().filter(|c| is(c)).count())).sum()
        };
        assert_eq!(new(&w), 0, "nothing is started");
        assert_eq!(w.on("Service/web").len(), 2, "nothing is stopped");

        let release = |dead: &[&str]| ClusterRequest::Release {
            reason: "the old ones are off".into(),
            dead: dead.iter().map(|d| (*d).to_owned()).collect(),
        };
        for wrong in [&[][..], &["n2"], &["n2", "n3"]] {
            let f = w.core().ask(Request::Cluster(release(wrong))).await.unwrap_err();
            assert!(f.code == "Confirm" && f.text.contains("n3") && !f.text.contains("n2"), "{f:?}");
        }
        w.core().ask(Request::Cluster(release(&["n3"]))).await.unwrap();
        w.ready(600, "Service/web").await;
        assert_eq!(new(&w), 3);
        // The machine was only switched off after all. What it runs is over.
        w.power_on(2);
        sleep_ms(120_000).await;
        assert!(w.nodes[0].0.see(|s| s.changes) > 0, "lists go out as changes");
        w.fine();
    });
}

/// A backup may lack secrets that its store names. A person sees which, before the work goes on.
#[test]
fn a_restored_core_names_the_secrets_that_are_gone() {
    use kermanich_proto::{cluster::BackupView, secrets};
    paused(async {
        let w = World4::new(6, 1).await;
        let made = |n: &str| {
            format!(
                "---\nkind: Secret\nname: {n}\nspec: {{source: {{generate: {{keys: {{k: {{password: 32}}}}}}}}}}\n"
            )
        };
        w.apply(&(made("one") + &made("two"))).await;
        w.ready(120, "Secret/one").await;
        w.ready(120, "Secret/two").await;
        let from = BackupView { name: "b".into(), member: "n1".into(), ..BackupView::default() };
        let db = &w.core().db;
        crate::backup::hold(db, &from).await.unwrap();
        let notes = || crate::backup::notes(&db.view(), 0).join(" | ");
        assert!(notes().contains("not known yet"), "{}", notes());

        let two = w.object("Secret/two");
        let what =
            secrets::VersionRef { namespace: two.namespace.clone(), secret: two.id.clone(), version: 1 };
        w.m.courier.there.lock().unwrap().remove(&what);
        // Whoever cannot tell has not lost anything.
        w.m.courier.standby.store(true, std::sync::atomic::Ordering::SeqCst);
        let look = crate::backup::look_for_secrets(db, &*w.m.courier);
        assert!(tokio::time::timeout(std::time::Duration::from_secs(60), look).await.is_err());
        assert!(notes().contains("not known yet"), "{}", notes());
        w.m.courier.standby.store(false, std::sync::atomic::Ordering::SeqCst);
        crate::backup::look_for_secrets(db, &*w.m.courier).await;
        assert!(
            notes().contains("names 1 secrets") && notes().contains("Secret/two version 1"),
            "{}",
            notes()
        );
        assert!(!notes().contains("Secret/one"), "{}", notes());
    });
}

async fn shut(w: &World4, name: &str) {
    let reason = "only for the control plane".to_owned();
    w.ask(ClusterRequest::CloseNode { name: name.into(), reason }).await.unwrap();
}
#[test]
fn a_closed_machine_gets_no_new_copies() {
    paused(async {
        let mut w = World4::new(11, 3).await;
        shut(&w, "n1").await;
        let all = program("Service", "web", "web", "  copies: 4\n")
            + &program("NodeService", "agent", "web", "")
            + &program("NodeService", "logs", "web", "  nodes: {alsoClosed: true}\n");
        w.apply(&all).await;
        for label in ["Service/web", "NodeService/agent", "NodeService/logs"] {
            w.ready(120, label).await;
        }
        assert!(!w.on("Service/web").contains(&0), "{:?}", w.on("Service/web"));
        assert_eq!((w.on("NodeService/agent"), w.on("NodeService/logs")), (vec![1, 2], vec![0, 1, 2]));
        let said = w.ask(ClusterRequest::Nodes).await.unwrap();
        let n1 = said.iter().find(|n| n.name == "n1").unwrap();
        assert!(n1.state == "closed" && n1.why.contains("only for the control plane"), "{n1:?}");

        // It stays so when the core starts again, also while the others are gone.
        w.start();
        w.power_off(1);
        // It began to wait for each of them anew.
        w.until(180, "lost", || w.state(1) == NodeState::Lost).await;
        w.ready(120, "Service/web").await;
        sleep_ms(30_000).await;
        assert!(w.on("Service/web").iter().all(|n| *n == 2), "{:?}", w.on("Service/web"));

        // The only one left is closed too: the copies there stay, and new ones say what they wait for.
        shut(&w, "n3").await;
        let before = w.on("Service/web").len();
        w.apply(&all.replace("copies: 4", "copies: 5")).await;
        w.until(60, "says why", || w.why("Service/web").contains("is closed for programs")).await;
        assert_eq!(w.on("Service/web").len(), before);
        w.ask(ClusterRequest::OpenNode { name: "n1".into() }).await.unwrap();
        w.until(120, "opened", || w.on("Service/web").contains(&0)).await;
        w.until(60, "its agent", || w.on("NodeService/agent").contains(&0)).await;
        let what: Vec<String> = w.core().db.view().audit().into_iter().map(|a| a.what).collect();
        for (k, n) in [("node closed", 2), ("node opened", 1)] {
            assert_eq!(what.iter().filter(|w| *w == k).count(), n, "{k}");
        }
        w.fine();
    });
}
#[test]
fn copies_that_are_there_stay_until_their_next_version() {
    paused(async {
        let w = World4::new(12, 3).await;
        let all = |tag: &str| {
            program("Service", "web", tag, WEB)
                + &program("StatefulService", "db", tag, DB)
                + &program("NodeService", "agent", tag, "")
        };
        let labels = ["Service/web", "StatefulService/db", "NodeService/agent"];
        w.apply(&all("one")).await;
        for l in labels {
            w.ready(180, l).await;
        }
        shut(&w, "n1").await;
        sleep_ms(120_000).await;
        for l in labels {
            assert_eq!(w.on(l), [0, 1, 2], "{l}");
        }
        w.apply(&all("two")).await;
        // The disk lies there, so this copy has nowhere else to go.
        w.until(300, "new versions", || {
            !w.on("Service/web").contains(&0) && w.on("NodeService/agent") == [1, 2]
        })
        .await;
        for l in labels {
            w.ready(180, l).await;
        }
        assert_eq!((w.on("Service/web").len(), w.on("StatefulService/db")), (3, vec![0, 1, 2]));
        w.fine();
    });
}

/// A permission that was taken back stays open on a node that refused the new rules. People must see that,
/// and the node gets them again although nothing else changes.
#[test]
fn a_node_that_refuses_the_network_is_seen_and_told_again() {
    paused(async {
        let w = World4::new(31, 2).await;
        w.core().open_network().await;
        let refuse = |r| w.nodes[1].0.state.lock().unwrap().refuses = r;
        refuse(Some(0));
        w.apply(&(program("Service", "web", "web", WEB)
            + "---\nkind: NetworkPolicy\nname: p\nspec:\n  allow: [{from: outside, to: Service/web, port: 80, why: test}]\n"))
            .await;
        w.until(60, "refused", || w.nodes[1].0.see(|s| s.refuses.unwrap() > 0)).await;
        w.until(90, "said", || w.why("NetworkPolicy/p").contains("nft says no")).await;
        let status = w.core().status().await.to_json().unwrap().to_string();
        assert!(status.contains("n2 refused the last rules for the network"), "{status}");
        let before = w.nodes[1].0.see(|s| s.refuses.unwrap());
        sleep_ms(600_000).await;
        let more = w.nodes[1].0.see(|s| s.refuses.unwrap()) - before;
        assert!((2..=10).contains(&more), "told again {more} times in ten minutes");
        refuse(None);
        w.until(600, "in force", || w.nodes[1].0.see(|s| s.network.as_ref().is_some_and(|n| n.enforce)))
            .await;
        w.ready(90, "NetworkPolicy/p").await;
        w.fine();
    });
}
#[test]
fn a_blocked_node_hears_nothing_more() {
    paused(async {
        let w = World4::new(32, 2).await;
        let id = w.nodes[1].0.id.clone();
        let there = || w.core().links.nodes.each(|i, _| i.clone()).contains(&id);
        assert!(there());
        let db = &w.core().db;
        let mut tx = db.tx("test");
        let m = db.view().row::<MachineRow>(id.as_str()).unwrap();
        tx.put(MachineRow { blocked: Some("looks taken over".into()), ..m });
        db.commit(tx).await.unwrap();
        w.until(5, "cut off", || !there()).await;
        sleep_ms(60_000).await;
        assert!(!there());
    });
}
#[test]
fn a_tunnel_key_belongs_to_one_machine() {
    paused(async {
        let w = World4::new(33, 2).await;
        let db = &w.core().db;
        let theirs = db.view().rows::<NodeRow>("")[0].hello.clone();
        assert!(!theirs.tunnel_key.is_empty(), "or this shows nothing");
        for (tunnel_key, fine) in
            [(theirs.tunnel_key.clone(), false), ("not a key".into(), false), ("".into(), true)]
        {
            let mut tx = db.tx("test");
            let secret = nodes::token(&db.view(), &mut tx, "n8", BTreeMap::new(), false, None).unwrap();
            db.commit(tx).await.unwrap();
            let facts = Hello { tunnel_key: tunnel_key.clone(), ..theirs.clone() };
            let q = JoinRequest { secret, name: "n8".into(), facts, routes: vec![], proof: None };
            let a = nodes::join(&db.view(), &mut db.tx("test"), &q, &SecretKey::fresh().public(), "e2e", &[]);
            assert_eq!(matches!(a, JoinAnswer::Pending { .. }), fine, "{tunnel_key}");
        }
    });
}
#[test]
fn a_disk_gets_only_what_it_has_room_for() {
    paused(async {
        let w = World4::new(34, 2).await;
        let pool = |i: usize, bytes: u64, promised: u64, used| {
            w.nodes[i].0.state.lock().unwrap().pool =
                Some(Pool { bytes: bytes << 30, promised: promised << 30, used, held: None });
        };
        pool(0, 10, 0, 0);
        pool(1, 100, 0, 0);
        sleep_ms(6_000).await;
        let disk = |n: &str, size| format!("kind: Volume\nname: {n}\nspec:\n  size: {size}Gi\n");
        w.apply(&disk("a", 40)).await;
        w.ready(60, "Volume/a").await;
        let at = |n: &str| w.core().db.view().row::<VolumeRow>(w.object(n).id.as_str()).map(|r| r.node);
        assert_eq!(at("Volume/a"), Some(w.nodes[1].0.id.clone()));
        pool(1, 100, 40, 0);
        sleep_ms(6_000).await;
        w.apply(&(disk("a", 40) + "---\n" + &disk("b", 70))).await;
        w.until(60, "refused", || w.why("Volume/b").contains("disk for volumes")).await;
        assert_eq!(at("Volume/b"), None);
        // There is room, but the disk is nearly full of data.
        pool(1, 1000, 40, 95);
        pool(0, 10, 0, 0);
        sleep_ms(120_000).await;
        assert_eq!(at("Volume/b"), None);
        let status = w.core().status().await.to_json().unwrap().to_string();
        assert!(status.contains("the disk for volumes of n2 is 95 % full"), "{status}");
        pool(1, 1000, 40, 50);
        w.ready(600, "Volume/b").await;
    });
}
#[test]
fn a_damaged_copy_gets_its_assignment_again() {
    paused(async {
        let mut w = World4::new(35, 1).await;
        w.apply(&program("Service", "web", "web", WEB)).await;
        w.ready(120, "Service/web").await;
        let started = w.nodes[0].0.see(|s| s.started);
        {
            let mut s = w.nodes[0].0.state.lock().unwrap();
            s.damaged = s.copies.keys().take(1).cloned().collect();
            assert_eq!(s.damaged.len(), 1);
        }
        w.cut(0);
        w.connect(0);
        w.until(30, "repaired", || w.nodes[0].0.see(|s| s.damaged.is_empty())).await;
        assert_eq!(w.nodes[0].0.see(|s| s.started), started, "nothing else was sent again");
        w.fine();
    });
}

/// Cores of the release before drop the mark when they write the row again, so it waits for the upgrade.
#[test]
fn machines_are_closed_only_after_the_upgrade() {
    paused(async {
        let close = || Request::Cluster(ClusterRequest::CloseNode { name: "n7".into(), reason: "x".into() });
        let mut m = Machine::new(36);
        m.store = kermanich_store::MemoryStore::default();
        let f = m.run().ask(close()).await.unwrap_err();
        assert_eq!(f.code, "UpgradeNotFinished", "{f:?}");
        let f = Machine::new(36).run().ask(close()).await.unwrap_err();
        assert_eq!(f.code, "NotFound", "{f:?}");
    });
}

/// After a full restore onto a new machine with the name of the dead one.
#[tokio::test(start_paused = true)]
async fn a_name_means_the_machine_that_lives() {
    let w = World4::new(71, 3).await;
    let db = &w.core().db;
    let rows = || db.view().rows::<MachineRow>("");
    let id = |name: &str| rows().into_iter().find(|m| m.name == name).unwrap().node;
    let (old, new) = (id("n1"), id("n2"));
    let dead =
        crate::nodes::Dead { boot: "b".into(), by: "ann".into(), reason: "burnt".into(), at: 1, off: false };
    let two = async |is_dead: bool| {
        let mut tx = db.tx("test");
        for m in rows() {
            let m = if m.node == new { MachineRow { name: "n1".into(), ..m } } else { m };
            let gone = is_dead && m.node == old;
            tx.put(MachineRow { dead: if gone { Some(dead.clone()) } else { m.dead.clone() }, ..m });
        }
        db.commit(tx).await.unwrap();
    };
    let label = |name: &str, to: &str| ClusterRequest::Label {
        name: name.into(),
        set: [("place".to_owned(), to.to_owned())].into(),
        remove: vec![],
    };
    let place = |node: &Id| rows().iter().find(|m| m.node == *node).unwrap().labels.get("place").cloned();
    two(false).await;
    let f = w.ask(label("n1", "a")).await.unwrap_err();
    assert!(f.code == "NotClear" && f.text.contains(old.as_str()) && f.text.contains(new.as_str()), "{f:?}");
    assert_eq!((place(&old), place(&new)), (None, None), "nobody guesses");
    two(true).await;
    w.ask(label("n1", "b")).await.unwrap();
    assert_eq!((place(&old), place(&new)), (None, Some("b".into())));
    w.ask(label(old.as_str(), "c")).await.unwrap();
    assert_eq!(place(&old), Some("c".into()), "an ID always means one");
    // This cannot be taken back.
    let remove = |name: &str| ClusterRequest::RemoveNode { name: name.into() };
    let f = w.ask(remove("n1")).await.unwrap_err();
    assert!(f.code == "NotClear" && f.text.contains(&format!("{old} (")) && !f.fix.is_empty(), "{f:?}");
    w.ask(remove(old.as_str())).await.unwrap();
    assert_eq!(
        rows().iter().map(|m| &m.node).filter(|n| **n == old || **n == new).collect::<Vec<_>>(),
        [&new]
    );
    w.ask(label("n1", "d")).await.unwrap();
    // And no third one gets in, however many there are.
    two(false).await;
    let add = ClusterRequest::AddNode { name: "n1".into(), labels: Default::default() };
    assert_eq!(w.ask(add).await.unwrap_err().code, "NameTaken");
}
