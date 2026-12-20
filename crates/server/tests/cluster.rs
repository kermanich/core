//! Real programs on this machine that form one store: growing, killing, freezing, and what a person
//! sees meanwhile.
use kermanich_model::Id;
use kermanich_proto::{
    Fault,
    client::{Reply, Request},
    cluster::{ClusterReply, ClusterRequest, JoinMember, MemberToken, MemberView},
    node::{FromNode, Hello, PROTOCOL_MAX, Pulse, ToNode},
    secrets,
    tls::{Dialer, PublicKey, Purpose, SecretKey},
    wire::{self, Link},
};
use kermanich_store::{
    Place, Room,
    net::{Answer, Ask, Envelope, Status, Tls, Wires},
};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicU16, Ordering},
    time::{Duration, Instant},
};
use tokio::time::{sleep, timeout};

struct Core {
    name: String,
    dir: PathBuf,
    child: Option<Child>,
}
impl Core {
    fn new(root: &str, i: u16) -> Core {
        let dir = std::env::temp_dir().join(format!("{root}{}", std::process::id())).join(i.to_string());
        let _ = fs::remove_dir_all(&dir);
        for d in ["run", "data", "etc"] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        fs::write(dir.join("etc/installation.yaml"), "installation: test\n").unwrap();
        // Chosen by the process, so that two runs do not meet. One port below is for nodes and people.
        static NEXT: AtomicU16 = AtomicU16::new(0);
        let n = NEXT.fetch_add(2, Ordering::Relaxed);
        let port = 20_001 + (std::process::id() % 1_000) as u16 * 40 + n;
        let name = format!("m{i}");
        let text = format!("name: {name}\naddress: 127.0.0.1:{port}\n");
        fs::write(dir.join("etc/member.yaml"), text).unwrap();
        Core { name, dir, child: None }
    }
    fn start(&mut self) {
        let log = fs::OpenOptions::new().create(true).append(true).open(self.dir.join("log")).unwrap();
        let mut c = Command::new(env!("CARGO_BIN_EXE_kermanich-core"));
        for (k, d) in [("KERMANICH_RUN", "run"), ("KERMANICH_DATA", "data"), ("KERMANICH_ETC", "etc")] {
            c.env(k, self.dir.join(d));
        }
        self.child = Some(c.stderr(log).stdout(Stdio::null()).spawn().unwrap());
    }
    fn signal(&self, s: &str) {
        let pid = self.child.as_ref().unwrap().id().to_string();
        assert!(Command::new("kill").args([s, &pid]).status().unwrap().success());
    }
    fn kill(&mut self) {
        let mut c = self.child.take().unwrap();
        c.kill().unwrap();
        c.wait().unwrap();
    }
    async fn ask(&self, q: Request, limit: Duration) -> Result<Reply, Fault> {
        let p = self.dir.join("run/client.sock");
        let late = || Err(Fault::new("Timeout", "no answer"));
        timeout(limit, wire::call(&p, &q)).await.unwrap_or_else(|_| late())
    }
    async fn cluster(&self, q: ClusterRequest) -> Result<ClusterReply, Fault> {
        match self.ask(Request::Cluster(q), Duration::from_secs(12)).await? {
            Reply::Cluster(r) => Ok(r),
            r => panic!("{r:?}"),
        }
    }
    async fn members(&self) -> Vec<MemberView> {
        match self.cluster(ClusterRequest::Members).await {
            Ok(ClusterReply::Members(m)) => m,
            _ => vec![],
        }
    }
    /// A label is the register that the test writes and reads.
    async fn write(&self, n: u64) -> Result<(), Fault> {
        let set = BTreeMap::from([("n".to_owned(), n.to_string())]);
        let q = ClusterRequest::Label { name: "n1".into(), set, remove: vec![] };
        self.cluster(q).await.map(|_| ())
    }
    async fn read(&self) -> Result<u64, Fault> {
        let ClusterReply::Nodes(n) = self.cluster(ClusterRequest::Nodes).await? else { panic!() };
        Ok(n[0].labels.get("n").map_or(0, |n| n.parse().unwrap()))
    }
    fn log(&self) -> String {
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
async fn until(what: &str, seconds: u64, mut f: impl AsyncFnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(seconds);
    while !f().await {
        assert!(Instant::now() < end, "not within {seconds} s: {what}");
        sleep(Duration::from_millis(50)).await;
    }
}
fn hello(name: &str, number: u8, key: Option<PublicKey>) -> Hello {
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
    }
}
async fn welcome(link: &mut Link<FromNode, ToNode>) -> u64 {
    loop {
        match timeout(Duration::from_secs(10), link.inn.recv()).await.unwrap() {
            Some(ToNode::Welcome { term, .. }) => return term,
            Some(ToNode::Cores(_)) => {}
            x => panic!("{x:?}"),
        }
    }
}

/// One machine with a node `n1` that has said hello once.
async fn one(root: &str) -> Core {
    let mut a = Core::new(root, 1);
    a.start();
    let sock = a.dir.join("run/node.sock");
    until("a leader", 20, async || !a.members().await.is_empty()).await;
    let mut link: Link<FromNode, ToNode> = Link::new(tokio::net::UnixStream::connect(&sock).await.unwrap());
    link.out.send(FromNode::Hello(hello("n1", 0, None))).await.unwrap();
    welcome(&mut link).await;
    until("the first write", 20, async || a.write(1).await.is_ok()).await;
    a
}
fn key_of(c: &Core) -> PublicKey {
    SecretKey::load_or_create(&c.dir.join("data/member.key")).unwrap().public()
}
async fn grow(a: &Core, i: u16, root: &str) -> Core {
    let mut b = Core::new(root, i);
    let ClusterReply::Token(t) = a.cluster(ClusterRequest::AddMember { name: b.name.clone() }).await.unwrap()
    else {
        panic!()
    };
    fs::write(b.dir.join("etc/join"), t).unwrap();
    b.start();
    b
}
async fn three(root: &str) -> Vec<Core> {
    let a = one(root).await;
    let b = grow(&a, 2, root).await;
    let c = grow(&a, 3, root).await;
    until("three voters", 90, async || a.members().await.iter().filter(|m| m.votes).count() == 3).await;
    vec![a, b, c]
}

#[tokio::test(flavor = "multi_thread")]
async fn grows_survives_and_loses_nothing() {
    let mut all = three("kca").await;
    let mut rng =
        fastrand::Rng::with_seed(std::env::var("SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1));
    let rounds: u32 = std::env::var("ROUNDS").ok().and_then(|s| s.parse().ok()).unwrap_or(12);
    let (mut n, mut confirmed, mut slowest) = (1, 1, Duration::ZERO);
    for round in 0..rounds {
        let i = rng.usize(..3);
        let what = rng.usize(..4);
        match what {
            0 => all[i].kill(),
            1 => all[i].signal("-STOP"),
            2 => {
                all[i].signal("-TERM");
                let mut c = all[i].child.take().unwrap();
                tokio::task::spawn_blocking(move || c.wait()).await.unwrap().unwrap();
            }
            _ => {}
        }
        let since = Instant::now();
        let end = since + Duration::from_secs(4);
        let mut first = None;
        while Instant::now() < end || first.is_none() {
            let j = rng.usize(..3);
            if j == i && what < 3 {
                continue;
            }
            assert!(since.elapsed() < Duration::from_secs(40), "round {round}: nobody can write any more");
            n += 1;
            match all[j].write(n).await {
                Ok(()) => {
                    confirmed = n;
                    first.get_or_insert(since.elapsed());
                }
                Err(f) => {
                    let fine = ["Interrupted", "NoLeader", "NotLeader", "Unclear", "Timeout"];
                    assert!(fine.contains(&f.code.as_str()), "round {round}: {f:?}");
                }
            }
            let got = all[j].read().await;
            assert!(
                got.as_ref().map_or(true, |g| *g >= confirmed),
                "round {round}: {got:?} after {confirmed}"
            );
        }
        slowest = slowest.max(first.unwrap());
        eprintln!(
            "round {round}: m{} {}, first write after {:?}",
            i + 1,
            ["killed", "frozen", "stopped", "-"][what],
            first.unwrap()
        );
        match what {
            0 | 2 => all[i].start(),
            1 => all[i].signal("-CONT"),
            _ => {}
        }
        until("all members are back", 40, async || {
            let m = all[(i + 1) % 3].members().await;
            let newest = m.iter().filter_map(|m| m.applied).map(|a| a.0).max().unwrap_or_default();
            m.len() == 3 && m.iter().all(|m| m.applied.is_some_and(|a| a.1 < 2000 && a.0 + 20 >= newest))
        })
        .await;
    }
    for c in &all {
        let got = c.read().await.unwrap();
        assert!(got >= confirmed, "{} has {got} after {confirmed}", c.name);
    }
    until("the same content everywhere", 30, async || {
        let mut found = vec![];
        for c in &all {
            match c.cluster(ClusterRequest::Content).await {
                Ok(ClusterReply::Content { revision, hash, .. }) => found.push((revision, hash)),
                r => panic!("{r:?}"),
            }
        }
        found.windows(2).all(|w| w[0] == w[1])
    })
    .await;
    eprintln!("{confirmed} confirmed writes, the longest time without one was {slowest:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn two_of_three_gone() {
    let mut all = three("kcb").await;
    all[0].write(7).await.unwrap();
    let m2 = all[0].members().await.into_iter().find(|m| m.name == "m2").unwrap().id;
    // Two of them are enough for a confirmed write, and the third follows a moment later.
    sleep(Duration::from_secs(1)).await;
    all[0].kill();
    all[1].kill();
    // Reading works on what is left, and changing says why it does not.
    until("an answer without a leader", 30, async || all[2].read().await.is_ok_and(|n| n == 7)).await;
    let f = all[2].write(8).await.unwrap_err();
    assert_eq!(f.code, "NoLeader", "{f:?}");
    // What it shows does not look as if it were true now.
    let started = Instant::now();
    let Reply::Status(s) = all[2].ask(Request::Status, Duration::from_secs(5)).await.unwrap() else {
        panic!()
    };
    assert!(started.elapsed() < Duration::from_millis(1700), "the command line waits 1.8 s");
    assert_eq!(s.get("settled"), Some(&false.into()));
    assert!(format!("{s:?}").contains("no core leads"), "{s:?}");
    let m = all[2].members().await;
    assert_eq!((m.len(), m.iter().any(|m| m.leads)), (3, false));
    all[0].start();
    until("a majority again", 30, async || all[2].write(9).await.is_ok()).await;
    // A member that is gone for good is replaced. Its name is free again afterwards.
    let f = all[0].cluster(ClusterRequest::RetireMember { name: "m2".into() }).await.unwrap_err();
    assert!(f.text.contains("only 1, 3 or 5"), "{f:?}");
    let d = grow(&all[0], 4, "kcb").await;
    until("the fourth one has caught up", 40, async || {
        all[0].members().await.iter().any(|m| m.name == "m4" && m.applied.is_some_and(|a| a.1 < 2000))
    })
    .await;
    // Refused as long as the fourth one could not take its place at once.
    until("the second one is out", 40, async || {
        all[0].cluster(ClusterRequest::RetireMember { name: "m2".into() }).await.is_ok()
    })
    .await;
    let names = |m: Vec<MemberView>| {
        let mut n: Vec<String> = m.into_iter().filter(|m| m.votes).map(|m| m.name).collect();
        n.sort();
        n
    };
    assert_eq!(names(all[0].members().await), ["m1", "m3", "m4"]);
    d.write(10).await.unwrap();
    // Its key opens nothing any more, neither the store nor the way in.
    let members = all[0].members().await;
    let to = members.iter().find(|m| m.name == "m1").unwrap();
    let place = Place { name: to.name.clone(), address: to.address.clone(), key: PublicKey([0; 32]) };
    let says = async |c: &Core, from: u64| {
        let key = SecretKey::load_or_create(&c.dir.join("data/member.key")).unwrap();
        let place = Place { key: key_of(&all[0]), ..place.clone() };
        let status = Status { id: from, applied: 0, room: Room::Enough, digests: vec![], places: vec![] };
        let e = Envelope { from, to: to.id, history: None, ask: Ask::Status(status) };
        Tls::new(&key).unwrap().ask(&place, e).await.unwrap()
    };
    let m3 = members.iter().find(|m| m.name == "m3").unwrap().id;
    assert!(matches!(says(&all[2], m3).await, Answer::Status(_)));
    for from in [m2, 99] {
        assert!(matches!(says(&all[1], from).await, Answer::Refused(_)));
    }
    let token = fs::read_to_string(all[1].dir.join("etc/join")).unwrap();
    let old = JoinMember {
        secret: MemberToken::read(&token).unwrap().secret,
        id: 99,
        name: "m2".into(),
        address: "127.0.0.1:1".into(),
        key: key_of(&all[1]),
    };
    let f = all[0].cluster(ClusterRequest::JoinMember(Box::new(old))).await.unwrap_err();
    assert_eq!(f.code, "BadToken", "{f:?}");

    // It comes back and has no say, and nobody follows it.
    all[1].start();
    sleep(Duration::from_secs(4)).await;
    assert!(d.read().await.unwrap() >= 10);
    assert_eq!(names(d.members().await), ["m1", "m3", "m4"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_joins_over_the_network_and_follows_the_leader() {
    let all = three("kcc").await;
    let key = SecretKey::fresh();
    let ClusterReply::Token(t) =
        all[1].cluster(ClusterRequest::AddNode { name: "n2".into(), labels: BTreeMap::new() }).await.unwrap()
    else {
        panic!()
    };
    let t = kermanich_proto::node::JoinToken::read(&t).unwrap();
    assert_eq!(t.cores.len(), 3);
    let dial = Dialer::new(&key).unwrap();
    let connect = async |at: &kermanich_proto::node::CoreAt| -> Link<FromNode, ToNode> {
        let s = dial.dial(&at.address.to_string(), &[at.key], Purpose::Node).await.unwrap();
        Link::new(s)
    };
    let lead = async || {
        let m = all[0].members().await;
        let m = m.into_iter().find(|m| m.leads).unwrap();
        (t.cores.iter().find(|c| c.address.port() + 1 == port(&m.address)).unwrap().clone(), m.name)
    };
    fn port(a: &str) -> u16 {
        a.rsplit(':').next().unwrap().parse().unwrap()
    }
    let (at, lead_name) = lead().await;
    let mut link = connect(&at).await;
    let q = kermanich_proto::node::JoinRequest {
        secret: t.secret.clone(),
        name: "n2".into(),
        facts: hello("n2", 9, Some(key.public())),
        routes: vec!["0.0.0.0/0".into(), "10.0.0.0/8".into()],
    };
    link.out.send(FromNode::Join(Box::new(q))).await.unwrap();
    use kermanich_proto::node::JoinAnswer::{Accepted, Pending};
    let got = link.inn.recv().await;
    let Some(ToNode::Joining(Pending { fingerprint })) = got else { panic!("{got:?}") };
    assert_eq!(fingerprint, key.public().fingerprint());
    let wrong = ClusterRequest::AcceptNode { name: "n2".into(), fingerprint: "SHA256:00".into() };
    assert_eq!(all[2].cluster(wrong).await.unwrap_err().code, "WrongKey");
    all[2].cluster(ClusterRequest::AcceptNode { name: "n2".into(), fingerprint }).await.unwrap();
    let got = link.inn.recv().await;
    let Some(ToNode::Joining(Accepted(mine))) = got else { panic!("{got:?}") };
    assert_eq!(mine.address.octets(), [100, 64, 1, 1]);

    let h = Hello { node: mine.node.clone(), address: mine.address, ..hello("n2", 1, Some(key.public())) };
    let mut link = connect(&at).await;
    link.out.send(FromNode::Hello(h.clone())).await.unwrap();
    let term = welcome(&mut link).await;
    link.out.send(FromNode::Holding(vec![])).await.unwrap();
    link.out.send(FromNode::Pulse(Pulse::default())).await.unwrap();
    let state = async || {
        let ClusterReply::Nodes(n) = all[0].cluster(ClusterRequest::Nodes).await.unwrap() else { panic!() };
        n.into_iter().find(|n| n.name == "n2").map(|n| n.state).unwrap_or_default()
    };
    until("ready", 10, async || state().await == "ready").await;

    // The way to the courier is open for what concerns this node, and for nothing else.
    let leads = all.iter().find(|c| c.name == lead_name).unwrap();
    let courier = tokio::net::UnixListener::bind(leads.dir.join("run/courier.sock")).unwrap();
    tokio::spawn(wire::serve(courier, |_, _: secrets::Request, _| async {
        Ok(secrets::Reply::Exists(true))
    }));
    let ask = async |q: secrets::Request| -> Result<secrets::Reply, Fault> {
        let s = dial.dial(&at.address.to_string(), &[at.key], Purpose::Courier).await.unwrap();
        wire::call_over(s, &q).await
    };
    let (copy, other) = (Id::from_parts(1, 5), Id::from_parts(1, 6));
    let envelope = |node: &Id| secrets::Request::Envelope { copy: copy.clone(), node: node.clone() };
    ask(envelope(&mine.node)).await.unwrap();
    for q in [
        envelope(&other),
        secrets::Request::Forget { what: vec![], permit: "p".into() },
        secrets::Request::RetireMember { address: "127.0.0.1".into() },
        secrets::Request::Health,
    ] {
        assert_eq!(ask(q).await.unwrap_err().code, "NotAllowed");
    }

    // Another key cannot be this node.
    let thief = Dialer::new(&SecretKey::fresh()).unwrap();
    let s = thief.dial(&at.address.to_string(), &[at.key], Purpose::Node).await.unwrap();
    let mut bad: Link<FromNode, ToNode> = Link::new(s);
    bad.out.send(FromNode::Hello(h.clone())).await.unwrap();
    let got = bad.inn.recv().await;
    assert!(matches!(got, Some(ToNode::Refused { .. })), "{got:?}");

    // The leader steps back: the node is told at once where to go, and finds a higher term there.
    all[0].cluster(ClusterRequest::HandOver).await.unwrap();
    let told = loop {
        match timeout(Duration::from_secs(5), link.inn.recv()).await.unwrap() {
            Some(ToNode::NotLeader { leader }) => break leader,
            Some(_) => {}
            None => break None,
        }
    };
    until("another leader", 10, async || lead().await.0 != at).await;
    let (new, _) = lead().await;
    assert!(told.is_none_or(|t| t == new));
    let mut link = connect(&new).await;
    link.out.send(FromNode::Hello(h)).await.unwrap();
    assert!(welcome(&mut link).await > term);
}

/// Anybody who reaches the port can make a key. That must not cost the core more than a little.
#[tokio::test(flavor = "multi_thread")]
async fn strangers_get_little() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut c = Core::new("kcs", 1);
    c.start();
    until("it leads", 20, async || c.members().await.iter().any(|m| m.leads)).await;
    let q = ClusterRequest::AddNode { name: "n2".into(), labels: BTreeMap::new() };
    let ClusterReply::Token(t) = c.cluster(q).await.unwrap() else { panic!() };
    let core = kermanich_proto::node::JoinToken::read(&t).unwrap().cores.remove(0);
    let (at, key) = (core.address.to_string(), core.key);
    let dial = async |what| Dialer::new(&SecretKey::fresh()).unwrap().dial(&at, &[key], what).await;
    for what in [Purpose::Node, Purpose::Person] {
        // It only says how much is to come. Too much for a stranger, so nobody waits for the rest.
        let mut s = dial(what).await.unwrap();
        s.write_all(&(wire::FIRST_FRAME as u32 + 1).to_be_bytes()).await.unwrap();
        let ended = timeout(Duration::from_secs(5), s.read_to_end(&mut vec![])).await;
        let _ = ended.expect("a large message ends it at once");
        // It says nothing at all.
        let mut s = dial(what).await.unwrap();
        let begin = Instant::now();
        let _ = timeout(Duration::from_secs(20), s.read_to_end(&mut vec![])).await.expect("silence ends it");
        assert!(begin.elapsed() > Duration::from_secs(5), "a slow line has its time");
    }
    // Many at once from one address: the first ones are heard, the others are not.
    let mut open = vec![];
    for _ in 0..40 {
        open.push(dial(Purpose::Node).await);
    }
    let good = open.iter().filter(|s| s.is_ok()).count();
    assert!((20..=32).contains(&good), "{good}");
    drop(open);
    until("room again", 10, async || dial(Purpose::Node).await.is_ok()).await;
    // And the core has served its own people all the time.
    assert!(c.members().await.iter().any(|m| m.leads));
}
