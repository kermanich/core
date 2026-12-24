//! Real programs on this machine that form one store.
#![allow(dead_code, reason = "each test uses a part")]
#[path = "../child/mod.rs"]
pub mod child;
pub mod register;

use kermanich_model::Id;
use kermanich_proto::{
    Fault,
    client::{Reply, Request},
    cluster::{ClusterReply, ClusterRequest, MemberView},
    node::{FromNode, Hello, PROTOCOL_MAX, ToNode},
    tls::{PublicKey, SecretKey},
    version::Program,
    wire::{self, Link},
};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};
use tokio::time::{sleep, timeout};

pub struct Core {
    pub name: String,
    pub dir: PathBuf,
    pub child: Option<Child>,
    /// Another program than the one that was just built.
    pub program: Option<PathBuf>,
    /// More variables for it.
    pub env: Vec<(String, String)>,
}
impl Core {
    pub fn new(root: &str, i: u16) -> Core {
        let dir = std::env::temp_dir().join(format!("{root}{}", std::process::id())).join(i.to_string());
        let _ = fs::remove_dir_all(&dir);
        for d in ["run", "data", "etc"] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        fs::write(dir.join("data/new-store"), "").unwrap();
        fs::write(dir.join("etc/installation.yaml"), "installation: test\n").unwrap();
        // Chosen by the process, so that two runs do not meet. One port below is for nodes and people.
        // All below 32768: from there on Linux gives ports to outgoing connections, of other tests too.
        static NEXT: AtomicU16 = AtomicU16::new(0);
        let n = NEXT.fetch_add(2, Ordering::Relaxed);
        let port = 20_001 + (std::process::id() % 300) as u16 * 40 + n;
        let name = format!("m{i}");
        let text = format!("name: {name}\naddress: 127.0.0.1:{port}\n");
        fs::write(dir.join("etc/member.yaml"), text).unwrap();
        Core { name, dir, child: None, program: None, env: vec![] }
    }
    /// Asks the same member, and does not own it.
    pub fn door(&self) -> Core {
        Core { name: self.name.clone(), dir: self.dir.clone(), child: None, program: None, env: vec![] }
    }
    pub fn start(&mut self) {
        let log = fs::OpenOptions::new().create(true).append(true).open(self.dir.join("log")).unwrap();
        let mut c =
            Command::new(self.program.clone().unwrap_or_else(|| env!("CARGO_BIN_EXE_kermanich-core").into()));
        for (k, d) in [("KERMANICH_RUN", "run"), ("KERMANICH_DATA", "data"), ("KERMANICH_ETC", "etc")] {
            c.env(k, self.dir.join(d));
        }
        c.envs(self.env.iter().cloned());
        self.child = Some(child::ends_with_us(&mut c).stderr(log).stdout(Stdio::null()).spawn().unwrap());
    }
    pub fn signal(&self, s: &str) {
        let pid = self.child.as_ref().unwrap().id().to_string();
        assert!(Command::new("kill").args([s, &pid]).status().unwrap().success());
    }
    pub fn kill(&mut self) {
        let mut c = self.child.take().unwrap();
        c.kill().unwrap();
        c.wait().unwrap();
    }
    pub async fn ask(&self, q: Request, limit: Duration) -> Result<Reply, Fault> {
        let p = self.dir.join("run/client.sock");
        let late = || Err(Fault::new("Timeout", "no answer"));
        timeout(limit, wire::call(&p, &q)).await.unwrap_or_else(|_| late())
    }
    pub async fn cluster(&self, q: ClusterRequest) -> Result<ClusterReply, Fault> {
        match self.ask(Request::Cluster(q), Duration::from_secs(12)).await? {
            Reply::Cluster(r) => Ok(r),
            r => panic!("{r:?}"),
        }
    }
    pub async fn members(&self) -> Vec<MemberView> {
        match self.cluster(ClusterRequest::Members).await {
            Ok(ClusterReply::Members(m)) => m,
            _ => vec![],
        }
    }
    /// A label is the register that the test writes and reads.
    pub async fn write(&self, n: u64) -> Result<(), Fault> {
        let set = BTreeMap::from([("n".to_owned(), n.to_string())]);
        let q = ClusterRequest::Label { name: "n1".into(), set, remove: vec![] };
        self.cluster(q).await.map(|_| ())
    }
    pub async fn read(&self) -> Result<u64, Fault> {
        let ClusterReply::Nodes(n) = self.cluster(ClusterRequest::Nodes).await? else { panic!() };
        Ok(n[0].labels.get("n").map_or(0, |n| n.parse().unwrap()))
    }
    /// What a leader said. Without one a member answers with what it has, and says that it is old.
    pub async fn confirmed(&self) -> Option<u64> {
        let Ok(ClusterReply::Nodes(n)) = self.cluster(ClusterRequest::Nodes).await else { return None };
        let old = n[0].why.starts_with("no core leads");
        (!old).then(|| n[0].labels.get("n").map_or(0, |n| n.parse().unwrap()))
    }
    pub fn log(&self) -> String {
        fs::read_to_string(self.dir.join("log")).unwrap_or_default()
    }
}
impl Drop for Core {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if std::thread::panicking() {
            eprintln!("--- {} ---\n{}", self.name, self.log());
        }
    }
}
pub async fn until(what: &str, seconds: u64, mut f: impl AsyncFnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(seconds);
    while !f().await {
        assert!(Instant::now() < end, "not within {seconds} s: {what}");
        sleep(Duration::from_millis(50)).await;
    }
}
pub fn hello(name: &str, number: u8, key: Option<PublicKey>) -> Hello {
    Hello {
        node: Id::fresh(),
        name: name.into(),
        boot: "b1".into(),
        agent_version: "t".into(),
        protocol_min: 1,
        protocol_max: PROTOCOL_MAX,
        platform: "linux/arm64".into(),
        kernel: "6.12".into(),
        cpu_milli: 4000,
        memory_bytes: 4 << 30,
        slots: 100,
        address: [100, 64, number, 1].into(),
        key,
        features: vec![],
        tunnel_key: String::new(),
        endpoint: None,
        packet_size: 0,
        whole: None,
        closed: false,
        program: Default::default(),
        hardware: String::new(),
        networks: vec![],
        macs: vec![],
        locked: String::new(),
        mode: String::new(),
        unknown: vec![],
    }
}
pub async fn welcome(link: &mut Link<FromNode, ToNode>) -> u64 {
    loop {
        match timeout(Duration::from_secs(10), link.inn.recv()).await.unwrap() {
            Some(ToNode::Welcome { term, .. }) => return term,
            Some(ToNode::Cores(_)) => {}
            x => panic!("{x:?}"),
        }
    }
}

/// One machine with a node `n1` that has said hello once.
pub async fn one(root: &str) -> Core {
    one_of(root, None).await
}
pub async fn one_of(root: &str, program: Option<&PathBuf>) -> Core {
    let mut a = Core::new(root, 1);
    a.program = program.cloned();
    a.start();
    let sock = a.dir.join("run/node.sock");
    until("a leader", 20, async || !a.members().await.is_empty()).await;
    let mut link: Link<FromNode, ToNode> = Link::new(tokio::net::UnixStream::connect(&sock).await.unwrap());
    // The agent is as old as the core.
    let mut h = hello("n1", 0, None);
    h.program = program.map_or_else(Program::this, |_| Program::default());
    link.out.send(FromNode::Hello(h)).await.unwrap();
    welcome(&mut link).await;
    // The end of the greeting: what it holds.
    link.out.send(FromNode::Holding(vec![])).await.unwrap();
    until("the first write", 20, async || a.write(1).await.is_ok()).await;
    a
}
/// `kermanich upgrade` has replaced the agent of `n1`, and it says hello again.
pub async fn new_agent(all: &[Core]) {
    until("the new agent of n1 is known", 30, async || {
        let c = &all[leader(all).await];
        let Ok(ClusterReply::Nodes(n)) = c.cluster(ClusterRequest::Nodes).await else { return false };
        if n[0].program == Program::this() {
            return true;
        }
        let Ok(s) = tokio::net::UnixStream::connect(c.dir.join("run/node.sock")).await else { return false };
        let mut link: Link<FromNode, ToNode> = Link::new(s);
        let mut h = hello("n1", 0, None);
        (h.node, h.program) = (Id::parse(&n[0].id).unwrap(), Program::this());
        let _ = link.out.send(FromNode::Hello(h)).await;
        // Whoever does not lead says so.
        let _ = timeout(Duration::from_secs(2), link.inn.recv()).await;
        // Its list of copies is a part of the greeting.
        let _ = link.out.send(FromNode::Holding(vec![])).await;
        sleep(Duration::from_millis(200)).await;
        false
    })
    .await;
}
pub fn key_of(c: &Core) -> PublicKey {
    SecretKey::load_or_create(&c.dir.join("data/member.key")).unwrap().public()
}
pub async fn grow(a: &Core, i: u16, root: &str) -> Core {
    grow_of(a, i, root, None).await
}
pub async fn grow_of(a: &Core, i: u16, root: &str, program: Option<&PathBuf>) -> Core {
    let mut b = Core::new(root, i);
    b.program = program.cloned();
    let ClusterReply::Token(t) = a.cluster(ClusterRequest::AddMember { name: b.name.clone() }).await.unwrap()
    else {
        panic!()
    };
    fs::write(b.dir.join("etc/join"), t).unwrap();
    // What the kit brings, besides the keys of the secret store.
    let key = |c: &Core| c.dir.join("data/state.key");
    if key(a).exists() {
        fs::create_dir_all(b.dir.join("data")).unwrap();
        fs::copy(key(a), key(&b)).unwrap();
    }
    b.start();
    b
}
pub async fn three(root: &str) -> Vec<Core> {
    three_of(root, None).await
}
pub async fn three_of(root: &str, program: Option<&PathBuf>) -> Vec<Core> {
    let a = one_of(root, program).await;
    let b = grow_of(&a, 2, root, program).await;
    let c = grow_of(&a, 3, root, program).await;
    until("three voters", 90, async || a.members().await.iter().filter(|m| m.votes).count() == 3).await;
    vec![a, b, c]
}

pub async fn whole(all: &[Core]) {
    until("all members are up to date", 40, async || {
        for c in all {
            let m = c.members().await;
            let newest = m.iter().filter_map(|m| m.applied).map(|a| a.0).max().unwrap_or_default();
            let fit = |a: (u64, u64)| a.1 < 2000 && a.0 + 100 >= newest;
            if m.len() != all.len() || !m.iter().all(|m| m.votes && m.applied.is_some_and(fit)) {
                return false;
            }
        }
        true
    })
    .await;
}

/// Writes without a pause, and knows what was confirmed.
pub struct Load {
    over: Arc<AtomicBool>,
    confirmed: Arc<AtomicU64>,
    /// Milliseconds: the longest time without a confirmed write.
    gap: Arc<AtomicU64>,
    task: tokio::task::JoinHandle<()>,
}
impl Load {
    pub fn on(all: &[Core]) -> Load {
        let (over, confirmed, gap) = <(Arc<AtomicBool>, Arc<AtomicU64>, Arc<AtomicU64>)>::default();
        let (o, c, g) = (over.clone(), confirmed.clone(), gap.clone());
        let doors: Vec<Core> = all.iter().map(Core::door).collect();
        let task = tokio::spawn(async move {
            let (mut n, mut last) = (1000, Instant::now());
            while !o.load(SeqCst) {
                n += 1;
                let d = &doors[n as usize % doors.len()];
                if d.write(n).await.is_ok() {
                    c.store(n, SeqCst);
                    g.fetch_max(last.elapsed().as_millis() as u64, SeqCst);
                    last = Instant::now();
                } else {
                    // A socket that is gone answers at once, and a loop that never waits cannot be ended.
                    sleep(Duration::from_millis(2)).await;
                }
                let known = c.load(SeqCst);
                if let Some(got) = doors[(n as usize + 1) % doors.len()].confirmed().await {
                    assert!(got >= known, "{got} after {known} was confirmed");
                }
            }
        });
        Load { over, confirmed, gap, task }
    }
    pub async fn end(self) -> (u64, u64) {
        self.over.store(true, SeqCst);
        self.task.await.unwrap();
        (self.confirmed.load(SeqCst), self.gap.load(SeqCst))
    }
}
/// Its place in `all`.
pub async fn leader(all: &[Core]) -> usize {
    loop {
        for c in all {
            // The list of a member has an order of its own.
            if let Some(l) = c.members().await.into_iter().find(|m| m.leads) {
                return all.iter().position(|c| c.name == l.name).unwrap();
            }
        }
        sleep(Duration::from_millis(100)).await;
    }
}
