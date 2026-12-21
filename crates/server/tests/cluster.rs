//! Real programs on this machine that form one store: growing, killing, freezing, and what a person
//! sees meanwhile.
mod cores;
use cores::*;
use kermanich_model::Id;
use kermanich_proto::{
    Fault,
    client::{Reply, Request},
    cluster::{ClusterReply, ClusterRequest, JoinMember, MemberToken, MemberView},
    node::{FromNode, Hello, Pulse, ToNode},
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
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::time::{sleep, timeout};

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

/// Several clients at once, through all members, while these are killed and frozen. Judged only by what the
/// clients saw.
#[tokio::test(flavor = "multi_thread")]
async fn clients_see_one_order() {
    use register::{Op, Saw};
    let mut all = three("kcr").await;
    let (since, over) = (Instant::now(), Arc::new(AtomicBool::new(false)));
    let next = Arc::new(AtomicU64::new(2));
    let clients: Vec<_> = (0..6)
        .map(|me| {
            let doors: Vec<Core> = all.iter().map(Core::door).collect();
            let (over, next) = (over.clone(), next.clone());
            tokio::spawn(async move {
                let mut ops = vec![];
                let mut rng = fastrand::Rng::with_seed(me);
                while !over.load(Ordering::SeqCst) {
                    let door = &doors[rng.usize(..3)];
                    let begin = since.elapsed().as_nanos() as u64;
                    let saw = if rng.u8(..3) == 0 {
                        let n = next.fetch_add(1, Ordering::SeqCst);
                        Some(Saw::Wrote(n, door.write(n).await.is_ok()))
                    } else {
                        door.confirmed().await.map(Saw::Read)
                    };
                    let end = since.elapsed().as_nanos() as u64;
                    ops.extend(saw.map(|saw| Op { begin, end, saw }));
                }
                ops
            })
        })
        .collect();
    let mut rng =
        fastrand::Rng::with_seed(std::env::var("SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1));
    for _ in 0..8 {
        let i = rng.usize(..3);
        if rng.bool() {
            all[i].kill();
            sleep(Duration::from_millis(rng.u64(100..3000))).await;
            all[i].start();
        } else {
            all[i].signal("-STOP");
            sleep(Duration::from_millis(rng.u64(100..4000))).await;
            all[i].signal("-CONT");
        }
        sleep(Duration::from_millis(rng.u64(0..3000))).await;
    }
    over.store(true, Ordering::SeqCst);
    let mut ops = vec![];
    for c in clients {
        ops.extend(c.await.unwrap());
    }
    let reads = ops.iter().filter(|o| matches!(o.saw, Saw::Read(_))).count();
    eprintln!("{reads} reads, {} writes", ops.len() - reads);
    assert!(reads > 100 && ops.len() - reads > 100);
    register::check(1, &ops).unwrap();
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
        let status = Status {
            id: from,
            applied: 0,
            room: Room::Enough,
            digests: vec![],
            places: vec![],
            program: Default::default(),
        };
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
        program: Default::default(),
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
    let member = format!("127.0.0.1:{}", core.address.port() + 1);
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
    // The port of the members: one question, and it says little.
    let place = |key| Place { name: "m1".into(), address: member.clone(), key };
    let m = Dialer::new(&SecretKey::fresh()).unwrap();
    let mut s = m.dial(&member, &[key], Purpose::Member).await.unwrap();
    s.write_all(&(wire::FIRST_FRAME as u32 + 1).to_be_bytes()).await.unwrap();
    let ended = timeout(Duration::from_secs(3), s.read_to_end(&mut vec![])).await;
    let _ = ended.expect("a large message ends it at once");
    let status = || {
        let program = Default::default();
        let s = Status { id: 9, applied: 0, room: Room::Enough, digests: vec![], places: vec![], program };
        Envelope { from: 9, to: 0, history: None, ask: Ask::Status(s) }
    };
    let wires = Tls::new(&SecretKey::fresh()).unwrap();
    assert!(matches!(wires.ask(&place(key), status()).await, Ok(Answer::Refused(_))), "it hears why");
    let mut open = vec![];
    for _ in 0..40 {
        open.push(m.dial(&member, &[key], Purpose::Member).await);
    }
    let good = open.iter().filter(|s| s.is_ok()).count();
    assert!((20..=32).contains(&good), "{good}");
    drop(open);
    // Somebody whose key is known and who may do nothing does not get more than that.
    let person = SecretKey::fresh();
    let add = ClusterRequest::AddKey { person: "bob".into(), key: person.public() };
    c.cluster(add).await.unwrap();
    let mut s = Dialer::new(&person).unwrap().dial(&at, &[key], Purpose::Person).await.unwrap();
    s.write_all(&(wire::FIRST_FRAME as u32 + 1).to_be_bytes()).await.unwrap();
    let ended = timeout(Duration::from_secs(3), s.read_to_end(&mut vec![])).await;
    let _ = ended.expect("a large message ends it at once");
    let p = Dialer::new(&person).unwrap();
    let mut open = vec![];
    for _ in 0..80 {
        // A connection that is refused ends a moment after it was made.
        open.push(p.dial(&at, &[key], Purpose::Person).await);
    }
    sleep(Duration::from_secs(1)).await;
    let mut alive = 0;
    for s in open.iter_mut().flatten() {
        alive += usize::from(timeout(Duration::from_millis(20), s.read_u8()).await.is_err());
    }
    assert!((30..=64).contains(&alive), "{alive}");
    drop(open);
    // And the core has served its own people all the time.
    assert!(c.members().await.iter().any(|m| m.leads));
}

/// The data was on a disk that is not there any more. A new store would lead and build everything again.
#[tokio::test(flavor = "multi_thread")]
async fn an_empty_folder_does_not_become_a_store() {
    let mut c = Core::new("kce", 1);
    c.start();
    until("it leads", 20, async || c.members().await.iter().any(|m| m.leads)).await;
    c.kill();
    fs::rename(c.dir.join("data"), c.dir.join("lost")).unwrap();
    fs::create_dir(c.dir.join("data")).unwrap();
    c.start();
    let mut end = None;
    until("it refuses", 20, async || {
        end = c.child.as_mut().unwrap().try_wait().unwrap();
        end.is_some()
    })
    .await;
    assert!(!end.unwrap().success());
    let said = fs::read_to_string(c.dir.join("log")).unwrap();
    assert!(said.contains("Is its disk mounted?"), "{said}");
    for f in ["log", "state.redb", "member"] {
        assert!(!c.dir.join("data").join(f).exists(), "{f}");
    }
    fs::remove_dir_all(c.dir.join("data")).unwrap();
    fs::rename(c.dir.join("lost"), c.dir.join("data")).unwrap();
    c.start();
    until("it leads again", 20, async || c.members().await.iter().any(|m| m.leads)).await;
}

/// Redb panics when the length of its file changes while it opens it. The core ends on every panic, but this one
/// only means that the state is built again from the log.
#[tokio::test(flavor = "multi_thread")]
async fn a_panic_in_redb_does_not_keep_the_core_down() {
    let mut c = Core::new("kcp", 1);
    c.start();
    until("it leads", 20, async || c.members().await.iter().any(|m| m.leads)).await;
    let (stop, path) = (Arc::new(AtomicBool::new(false)), c.dir.join("data/state.redb"));
    let shakes = std::thread::spawn({
        let stop = stop.clone();
        move || {
            while !stop.load(Ordering::SeqCst) {
                // Only a longer file, so nothing that is in it goes.
                if let Ok(f) = fs::OpenOptions::new().write(true).open(&path)
                    && let Ok(m) = f.metadata()
                {
                    let _ = f.set_len(m.len() + 4096);
                    let _ = f.set_len(m.len());
                }
            }
        }
    });
    let log = c.dir.join("log");
    let panicked = || fs::read_to_string(&log).unwrap().contains("page_manager.rs");
    let mut tries = 0;
    while !panicked() {
        tries += 1;
        assert!(tries < 100, "redb did not panic in {tries} starts");
        c.kill();
        c.start();
        let end = Instant::now() + Duration::from_millis(400);
        while !panicked() && Instant::now() < end {
            sleep(Duration::from_millis(5)).await;
        }
    }
    sleep(Duration::from_millis(500)).await;
    stop.store(true, Ordering::SeqCst);
    shakes.join().unwrap();
    let ended = c.child.as_mut().unwrap().try_wait().unwrap();
    assert_ne!(ended.and_then(|e| e.code()), Some(101), "the panic ended the core");
    c.kill();
    c.start();
    until("it leads again", 20, async || c.members().await.iter().any(|m| m.leads)).await;
}
