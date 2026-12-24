//! Real programs on this machine that form one store: growing, killing, freezing, and what a person
//! sees meanwhile.
mod cores;
use cores::*;
use kermanich_model::Id;
use kermanich_proto::{
    Fault,
    client::{Reply, Request},
    cluster::{
        AskAnswer, AskMember, ClusterReply, ClusterRequest, JoinMember, MemberToken, MemberView, Newcomer,
        Role,
    },
    node::{FromNode, Hello, Pulse, ToNode},
    secrets,
    signin::PersonChange,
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
            beside: None,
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
        proof: vec![],
    };
    let f = all[0].cluster(ClusterRequest::JoinMember(Box::new(old))).await.unwrap_err();
    assert_eq!(f.code, "BadToken", "{f:?}");

    // It comes back and has no say, and nobody follows it.
    all[1].start();
    sleep(Duration::from_secs(4)).await;
    assert!(d.read().await.unwrap() >= 10);
    assert_eq!(names(d.members().await), ["m1", "m3", "m4"]);
}

/// A machine that is off refuses nothing: whoever dials it hears nothing for a long time. The one that is left still
/// takes it for the leader, because nobody else can become one.
#[tokio::test(flavor = "multi_thread")]
async fn the_status_does_not_wait_for_a_leader_that_is_off() {
    let mut all = three("kco").await;
    let l = leader(&all).await;
    let (dead, left) = ((l + 1) % 3, (l + 2) % 3);
    all[dead].kill();
    all[l].signal("-STOP");
    sleep(Duration::from_secs(3)).await;
    for _ in 0..6 {
        let started = Instant::now();
        let r = all[left].ask(Request::Status, Duration::from_millis(1700)).await;
        let Ok(Reply::Status(s)) = r else { panic!("after {:?}: {r:?}", started.elapsed()) };
        assert!(format!("{s:?}").contains("no core leads"), "{s:?}");
        sleep(Duration::from_millis(700)).await;
    }
    all[l].signal("-CONT");
    until("two are a majority", 30, async || all[left].write(8).await.is_ok()).await;
}

/// The keys for a new member pass through the core: only to that machine, only after its code, and never into
/// the store.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_member_gets_its_keys_through_a_leader_that_changes() {
    let mut all = three("kch").await;
    let ClusterReply::Token(t) =
        all[1].cluster(ClusterRequest::AddMember { name: "m4".into() }).await.unwrap()
    else {
        panic!()
    };
    let t = MemberToken::read(&t).unwrap();
    assert!(t.asks && t.cores.len() == 3);
    let machine = |key: &SecretKey| Newcomer {
        name: "m4".into(),
        address: "127.0.0.1:19999".into(),
        key: key.public(),
        node: Some(SecretKey::fresh().public()),
        receiving: vec![7; 32],
        program: Default::default(),
    };
    let key = SecretKey::fresh();
    let is = machine(&key);
    let ask = async |key: &SecretKey, is: &Newcomer, done: bool| -> Result<AskAnswer, Fault> {
        let q = AskMember { secret: t.secret.clone(), is: is.clone(), done };
        let q = Request::Cluster(ClusterRequest::AskMember(Box::new(q)));
        let mut last = Fault::new("Unreachable", "nobody answers");
        for at in &t.cores {
            let dial = Dialer::new(key).unwrap();
            let Ok(s) = dial.dial(&at.address.to_string(), &[at.key], Purpose::Person).await else {
                continue;
            };
            match wire::call_over::<_, Reply>(s, &q).await {
                Ok(Reply::Cluster(ClusterReply::Ask(a))) => return Ok(a),
                Ok(r) => panic!("{r:?}"),
                Err(f) if f.code == "BadToken" || f.code == "NotAllowed" => return Err(f),
                Err(f) => last = f,
            }
        }
        Err(last)
    };
    assert_eq!(ask(&key, &is, false).await.unwrap(), AskAnswer::Waiting);
    // Whoever connects has to be the one who asks.
    assert_eq!(ask(&SecretKey::fresh(), &is, false).await.unwrap_err().code, "NotAllowed");
    let asking = async |c: &cores::Core| match c.cluster(ClusterRequest::Asking).await.unwrap() {
        ClusterReply::Asking(l) => l,
        r => panic!("{r:?}"),
    };
    let view = asking(&all[2]).await.remove(0);
    assert!(view.is == is && !view.accepted && !view.given);
    let sealed = kermanich_proto::secrets::Sealed {
        encapsulated: vec![1; 32],
        ciphertext: b"a text that is found nowhere on a disk".to_vec(),
        bound_to: vec![],
    };
    let accept = |code: String| ClusterRequest::AcceptMember {
        name: "m4".into(),
        code,
        keys: Some(Box::new(sealed.clone())),
    };
    let wrong = all[0].cluster(accept("0000-0000-0000-0000".into())).await.unwrap_err();
    assert_eq!(wrong.code, "WrongCode");
    assert_eq!(ask(&key, &is, false).await.unwrap(), AskAnswer::Waiting);
    let code = is.code(&view.installation, &view.token);
    all[0].cluster(accept(code.clone())).await.unwrap();
    let keys = AskAnswer::Accepted(Some(Box::new(sealed.clone())));
    assert_eq!(ask(&key, &is, false).await.unwrap(), keys);
    // Its answer was lost, so it asks again.
    assert_eq!(ask(&key, &is, false).await.unwrap(), keys);

    // The next leader does not have them, says so, and gets them again.
    let lead = all[0].members().await.into_iter().find(|m| m.leads).unwrap().name;
    let i = all.iter().position(|c| c.name == lead).unwrap();
    all[i].kill();
    let other = all[(i + 1) % 3].door();
    until("another leader", 20, async || {
        matches!(other.cluster(ClusterRequest::Asking).await, Ok(ClusterReply::Asking(l))
            if l.len() == 1 && l[0].accepted && !l[0].given)
    })
    .await;
    assert_eq!(ask(&key, &is, false).await.unwrap(), AskAnswer::Waiting);
    other.cluster(accept(code.clone())).await.unwrap();
    assert_eq!(ask(&key, &is, false).await.unwrap(), keys);

    assert_eq!(ask(&key, &is, true).await.unwrap(), AskAnswer::Accepted(None));
    assert!(asking(&other).await[0].done);
    assert_eq!(ask(&key, &is, false).await.unwrap_err().code, "BadToken");
    other.cluster(accept(code)).await.unwrap();
    assert!(!asking(&other).await[0].given, "nothing is kept for a machine that has it");
    // Neither the log nor a snapshot of any member has seen them.
    for c in &all {
        let mut dirs = vec![c.dir.clone()];
        while let Some(d) = dirs.pop() {
            for e in fs::read_dir(d).unwrap().flatten() {
                match e.file_type().unwrap() {
                    t if t.is_dir() => dirs.push(e.path()),
                    t if t.is_file() => {
                        let b = fs::read(e.path()).unwrap();
                        let has = b.windows(sealed.ciphertext.len()).any(|w| w == sealed.ciphertext);
                        assert!(!has, "{}", e.path().display());
                    }
                    _ => {}
                }
            }
        }
    }
}

/// A token without the keys: the machine is not let in, unless a person accepts it.
#[tokio::test(flavor = "multi_thread")]
async fn a_token_alone_makes_no_member() {
    let a = one("kct").await;
    // Its own key instead of the one of the installation.
    let b = {
        let mut b = cores::Core::new("kct", 2);
        let q = ClusterRequest::AddMember { name: "m2".into() };
        let ClusterReply::Token(t) = a.cluster(q).await.unwrap() else { panic!() };
        fs::write(b.dir.join("etc/join"), t).unwrap();
        SecretKey::load_or_create(&b.dir.join("data/state.key")).unwrap();
        b.start();
        b
    };
    until("it is told why", 20, async || b.log().contains("a person has to accept it")).await;
    sleep(Duration::from_secs(3)).await;
    assert_eq!(a.members().await.len(), 1);
    let ClusterReply::Asking(l) = a.cluster(ClusterRequest::Asking).await.unwrap() else { panic!() };
    let code = l[0].is.code(&l[0].installation, &l[0].token);
    a.cluster(ClusterRequest::AcceptMember { name: "m2".into(), code, keys: None }).await.unwrap();
    until("it is in", 20, async || a.members().await.len() == 2).await;
}

/// A machine deletes what it has as a member after this answer, so a wrong no would cost data.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_leader_says_that_somebody_is_out() {
    let mut all = three("kcl").await;
    let keys: Vec<SecretKey> =
        all.iter().map(|c| SecretKey::load_or_create(&c.dir.join("data/member.key")).unwrap()).collect();
    let q = ClusterRequest::AddNode { name: "n2".into(), labels: BTreeMap::new() };
    let ClusterReply::Token(t) = all[0].cluster(q).await.unwrap() else { panic!() };
    let cores = kermanich_proto::node::JoinToken::read(&t).unwrap().cores;
    // `who` asks the member `of` about `about`.
    let ask = async |who: &SecretKey, of: usize, about: PublicKey| -> Result<bool, String> {
        let at = cores.iter().find(|c| c.key == keys[of].public()).unwrap();
        let q = Request::Cluster(ClusterRequest::StillMember { key: about });
        let work = async {
            let dial = Dialer::new(who).unwrap();
            let s = dial.dial(&at.address.to_string(), &[at.key], Purpose::Person).await;
            wire::call_over::<_, Reply>(s.map_err(|e| e.to_string())?, &q).await.map_err(|f| f.code)
        };
        match timeout(Duration::from_secs(30), work).await.map_err(|_| "no answer".to_owned())?? {
            Reply::Cluster(ClusterReply::StillMember(is)) => Ok(is),
            r => Err(format!("{r:?}")),
        }
    };
    for of in 0..3 {
        assert_eq!(ask(&keys[2], of, keys[2].public()).await, Ok(true), "member {of}");
    }
    // A stranger learns about nobody but itself.
    let stranger = SecretKey::fresh();
    assert_eq!(ask(&stranger, 0, keys[1].public()).await, Err("NotAllowed".into()));
    assert_eq!(ask(&stranger, 0, stranger.public()).await, Ok(false));
    // One alone cannot know. It must not say no.
    all[1].kill();
    all[2].kill();
    let r = ask(&keys[2], 0, keys[2].public()).await;
    assert!(!matches!(r, Ok(false)), "{r:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_joins_over_the_network_and_follows_the_leader() {
    let all = three("kcc").await;
    let key = SecretKey::fresh();
    // The leader hears of a new member, and a moment later its links do.
    let mut tries = 0;
    let t = loop {
        let q = ClusterRequest::AddNode { name: "n2".into(), labels: BTreeMap::new() };
        let ClusterReply::Token(t) = all[1].cluster(q).await.unwrap() else { panic!() };
        let t = kermanich_proto::node::JoinToken::read(&t).unwrap();
        if t.cores.len() == 3 {
            break t;
        }
        tries += 1;
        assert!(tries < 40, "{} of 3 addresses", t.cores.len());
        sleep(Duration::from_millis(250)).await;
    };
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
        proof: None,
    };
    link.out.send(FromNode::Join(Box::new(q))).await.unwrap();
    use kermanich_proto::node::JoinAnswer::{Accepted, Pending};
    let got = link.inn.recv().await;
    let Some(ToNode::Joining(Pending { fingerprint, .. })) = got else { panic!("{got:?}") };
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
        secrets::Request::RetireMember { address: "127.0.0.1".into(), up: None },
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
        let s = Status {
            id: 9,
            applied: 0,
            room: Room::Enough,
            digests: vec![],
            places: vec![],
            program,
            beside: None,
        };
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

/// `setup --address` on a machine that was alone, and at once `member add`: the store still has the old place.
#[tokio::test(flavor = "multi_thread")]
async fn a_token_names_a_member_from_the_first_moment() {
    let mut a = cores::Core::new("kfm", 1);
    let yaml = a.dir.join("etc/member.yaml");
    let text = fs::read(&yaml).unwrap();
    fs::remove_file(&yaml).unwrap();
    a.start();
    until("a leader", 20, async || !a.members().await.is_empty()).await;
    let add = |name: &str| ClusterRequest::AddMember { name: name.into() };
    let node = |name: &str| ClusterRequest::AddNode { name: name.into(), labels: BTreeMap::new() };
    for q in [add("m2"), node("n2")] {
        assert_eq!(a.cluster(q).await.unwrap_err().code, "NoAddress");
    }
    a.kill();
    fs::write(&yaml, text).unwrap();
    a.start();
    let mut got = None;
    until("a token", 20, async || {
        got = a.cluster(add("m2")).await.ok();
        got.is_some()
    })
    .await;
    let Some(ClusterReply::Token(t)) = got else { panic!() };
    assert_eq!(kermanich_proto::cluster::MemberToken::read(&t).unwrap().cores.len(), 1);
    let ClusterReply::Token(t) = a.cluster(node("n2")).await.unwrap() else { panic!() };
    assert_eq!(kermanich_proto::node::JoinToken::read(&t).unwrap().cores.len(), 1);
}

/// As a person does it: one machine alone, then with an address, then a second and a third one, each only when the
/// one before it works. All three vote, and one of them can go again.
#[tokio::test(flavor = "multi_thread")]
async fn one_grows_to_three_and_one_leaves() {
    let mut a = cores::Core::new("kgr", 1);
    let yaml = a.dir.join("etc/member.yaml");
    let text = fs::read(&yaml).unwrap();
    fs::remove_file(&yaml).unwrap();
    a.start();
    until("a leader", 20, async || a.members().await.iter().any(|m| m.leads)).await;
    a.signal("-TERM");
    a.child.take().unwrap().wait().unwrap();
    fs::write(&yaml, text).unwrap();
    a.start();
    let near = async |a: &Core, name: &str| {
        let all = a.members().await;
        all.iter().any(|m| m.name == name && m.applied.is_some_and(|x| x.1 < 3000))
    };
    until("its place", 20, async || a.members().await.iter().any(|m| m.name == "m1" && m.leads)).await;
    let b = grow(&a, 2, "kgr").await;
    until("m2 is heard", 40, async || near(&a, "m2").await).await;
    sleep(Duration::from_secs(5)).await;
    assert_eq!(a.members().await.iter().filter(|m| m.votes).count(), 1, "two that vote are worse than one");
    let c = grow(&a, 3, "kgr").await;
    let votes = async || a.members().await.iter().filter(|m| m.votes).count();
    until("all three vote", 40, async || votes().await == 3).await;
    // Two would remain, so somebody else has to come first.
    let retire = async || a.cluster(ClusterRequest::RetireMember { name: "m3".into() }).await;
    let f = retire().await.unwrap_err();
    assert!(f.text.contains("2 voting members would remain"), "{f:?}");
    let d = grow(&a, 4, "kgr").await;
    until("m3 is out", 60, async || retire().await.is_ok() || !near(&a, "m3").await).await;
    until("all three vote again", 40, async || votes().await == 3 && !near(&a, "m3").await).await;
    drop((b, c, d));
}

/// Two of five machines are lost. Neither can be taken out while the other one counts, so both go at once.
#[tokio::test(flavor = "multi_thread")]
async fn two_lost_members_go_in_one_order() {
    let mut all = three("kbt").await;
    let more = [grow(&all[0], 4, "kbt").await, grow(&all[0], 5, "kbt").await];
    all.extend(more);
    let votes = async |c: &Core| c.members().await.iter().filter(|m| m.votes).count();
    until("five vote", 60, async || votes(&all[0]).await == 5).await;
    let at = leader(&all).await;
    let lost = [(at + 1) % 5, (at + 2) % 5];
    let names = lost.map(|i| all[i].name.clone());
    lost.iter().for_each(|i| all[*i].kill());
    sleep(Duration::from_secs(5)).await;
    let f = all[at].cluster(ClusterRequest::RetireMembers { names: vec![] }).await.unwrap_err();
    assert_eq!(f.code, "BadRequest", "{f:?}");
    let nobody = vec![names[0].clone(), "nobody".into()];
    let f = all[at].cluster(ClusterRequest::RetireMembers { names: nobody }).await.unwrap_err();
    assert_eq!(f.code, "NotFound", "{f:?}");
    let f = all[at].cluster(ClusterRequest::RetireMember { name: names[0].clone() }).await.unwrap_err();
    assert!(f.text.contains("only 1, 3 or 5"), "{f:?}");
    assert_eq!(all[at].members().await.len(), 5, "a refusal changes nothing");
    all[at].cluster(ClusterRequest::RetireMembers { names: names.to_vec() }).await.unwrap();
    let now = all[at].members().await;
    assert!(now.len() == 3 && now.iter().all(|m| m.votes && !names.contains(&m.name)), "{now:?}");
    all[at].write(5).await.unwrap();
}
/// Everybody works on meanwhile, and each of the three gives the lead to each other one.
#[tokio::test(flavor = "multi_thread")]
async fn the_lead_goes_where_it_is_told() {
    let mut all = three("kho").await;
    whole(&all).await;
    let to = |name: &str, plan| ClusterRequest::HandOverTo { name: name.into(), plan };
    let load = Load::on(&all);
    let before = leader(&all).await;
    let mut at = before;
    let mut took = vec![];
    // The six directions, from whoever leads.
    let (a, b, c) = (at, (at + 1) % 3, (at + 2) % 3);
    for next in [b, c, a, c, b, a] {
        let (from, name) = (all[at].name.clone(), all[next].name.clone());
        // It does not matter who is asked.
        let asked = &all[took.len() % 3];
        let lead = ClusterReply::Lead { before: from, now: name.clone() };
        assert_eq!(asked.cluster(to(&name, true)).await.unwrap(), lead);
        assert_eq!(leader(&all).await, at, "a plan changes nothing");
        let since = Instant::now();
        assert_eq!(asked.cluster(to(&name, false)).await.unwrap(), lead);
        took.push(since.elapsed().as_millis());
        assert_eq!(leader(&all).await, next);
        let again = ClusterReply::Lead { before: name.clone(), now: name.clone() };
        assert_eq!(asked.cluster(to(&name, false)).await.unwrap(), again);
        at = next;
        sleep(Duration::from_millis(700)).await;
    }
    let (confirmed, gap) = load.end().await;
    eprintln!("six orders took {took:?} ms, {confirmed} is the last confirmed write, {gap} ms without one");
    for c in &all {
        until("nothing is lost", 10, async || c.read().await.is_ok_and(|n| n >= confirmed)).await;
    }
    assert!(gap < 5000, "{gap} ms without a write");
    // The writes are in there too, so page after page.
    let (mut orders, mut before) = (BTreeMap::new(), 0);
    loop {
        let q = Request::Activity { before, limit: 1000 };
        let Reply::History(h) = all[0].ask(q, Duration::from_secs(5)).await.unwrap() else { panic!() };
        let Some(first) = h.first().map(|e| e.at) else { break };
        orders.extend(h.into_iter().filter(|e| e.what == "lead ordered to a member").map(|e| (e.number, e)));
        if before == first {
            break;
        }
        before = first;
    }
    assert_eq!(orders.len(), 6, "neither a plan nor an order without effect is noted: {orders:?}");
    // Two people at once: one gets their way, and the other one is told who did.
    let two = (all[b].name.clone(), all[c].name.clone());
    let r = tokio::join!(all[a].cluster(to(&two.0, false)), all[b].cluster(to(&two.1, false)));
    let now = all[leader(&all).await].name.clone();
    eprintln!("two at once: {r:?}, and {now} leads");
    for (r, name) in [(r.0, &two.0), (r.1, &two.1)] {
        match r {
            // Both may go through, one after the other.
            Ok(ClusterReply::Lead { now, .. }) => assert_eq!(now, *name),
            Err(f) => assert!(f.text.contains("leads now") || f.code == "Interrupted", "{f:?}"),
            r => panic!("{r:?}"),
        }
    }
    assert!(now == two.0 || now == two.1, "{now}");
    all[a].cluster(to(&all[at].name, false)).await.unwrap();
    // One is off, and one does not exist.
    let gone = b;
    all[gone].kill();
    sleep(Duration::from_secs(4)).await;
    for (name, why) in [(all[gone].name.clone(), "does not answer"), ("nobody".into(), "there is no member")]
    {
        for plan in [true, false] {
            let e = all[at].cluster(to(&name, plan)).await.unwrap_err();
            assert!(e.code == "Refused" && e.text.contains(why), "{e:?}");
        }
    }
    assert_eq!(leader(&all).await, at);
}
/// Somebody stops the tests, and nothing is dropped. Once three cores went on for 90 minutes like this, with the lock
/// for builds in their hands.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[test]
fn no_core_outlives_a_test_that_is_killed() {
    const INNER: &str = "KERMANICH_TEST_INNER";
    if let Some(file) = std::env::var_os(INNER) {
        let mut c = Core::new("kci", 1);
        c.start();
        fs::write(file, c.child.as_ref().unwrap().id().to_string()).unwrap();
        std::thread::sleep(Duration::from_secs(60));
        return;
    }
    let file = std::env::temp_dir().join(format!("kci-pid{}", std::process::id()));
    let mut test = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "no_core_outlives_a_test_that_is_killed"])
        .env(INNER, &file)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let wait = |what: &str, f: &dyn Fn() -> bool| {
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while !f() {
            assert!(std::time::Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let pid = || fs::read_to_string(&file).ok().and_then(|t| t.parse::<u32>().ok());
    wait("no core has started", &|| pid().is_some());
    // The third field is the state. Z: it has ended, and nobody has asked for the result yet.
    let stat = format!("/proc/{}/stat", pid().unwrap());
    let runs = || fs::read_to_string(&stat).is_ok_and(|t| !t.contains(") Z "));
    assert!(runs());
    // SIGKILL, so nothing in the test can clean up.
    test.kill().unwrap();
    test.wait().unwrap();
    wait("the core goes on without its test", &|| !runs());
    let _ = fs::remove_file(file);
}

/// At the door of every member, over the network: whoever is blocked is as unknown as a stranger, also in the words, and
/// what is open already ends. Needs root for the part with a role, because only root gives the first one.
#[tokio::test(flavor = "multi_thread")]
async fn the_key_of_somebody_who_is_blocked_opens_no_door() {
    let all = three("kcd").await;
    let l = leader(&all).await;
    let (key, stranger) = (SecretKey::fresh(), SecretKey::fresh());
    let add = ClusterRequest::AddKey { person: "ann".into(), key: key.public() };
    let ClusterReply::Token(t) = all[l].cluster(add).await.unwrap() else { panic!() };
    let cores = kermanich_proto::join::JoinToken::read(&t).unwrap().cores;
    assert_eq!(cores.len(), 3);
    let grant = ClusterRequest::Grant { person: "ann".into(), namespace: "/".into(), role: Role::Viewer };
    let has_role = all[l].cluster(grant).await.is_ok();
    let dial = async |key: &SecretKey, at: &kermanich_proto::node::CoreAt| {
        let d = Dialer::new(key).unwrap();
        d.dial(&at.address.to_string(), &[at.key], Purpose::Person).await.unwrap()
    };
    let asks = async |key: &SecretKey, at| {
        let q = Request::Cluster(ClusterRequest::Nodes);
        wire::call_over::<_, Reply>(dial(key, at).await, &q).await.map(drop)
    };
    let unknown = |f: &Fault| f.text.starts_with("nobody here knows the key");
    let mut open = vec![];
    for at in &cores {
        until("the member has heard of the key", 10, async || {
            asks(&key, at).await.map_or_else(|f| !unknown(&f), |()| true)
        })
        .await;
        if has_role {
            asks(&key, at).await.unwrap();
            let mut s = dial(&key, at).await;
            wire::send(&mut s, &Request::Watch).await.unwrap();
            open.push(tokio::spawn(async move {
                use tokio::io::AsyncReadExt;
                let mut all = vec![];
                // It may also end without a good-bye.
                let _ = s.read_to_end(&mut all).await;
                all.len()
            }));
        }
    }
    sleep(Duration::from_secs(7)).await;
    assert!(open.iter().all(|o| !o.is_finished()), "they are open");

    let block = ClusterRequest::ChangePerson { name: "ann".into(), change: PersonChange::Block };
    let ClusterReply::People(p) = all[l].cluster(block).await.unwrap() else { panic!() };
    assert_eq!(p.stopped.unwrap().keys, [key.public().fingerprint()]);
    for at in &cores {
        until("the key opens nothing", 10, async || asks(&key, at).await.is_err_and(|f| unknown(&f))).await;
        let same =
            |f: Fault, key: &SecretKey| (f.code, f.text.replace(&key.public().to_string(), "<key>"), f.fix);
        let (a, b) = (asks(&key, at).await.unwrap_err(), asks(&stranger, at).await.unwrap_err());
        assert_eq!(same(a, &key), same(b, &stranger), "the answer tells more than a stranger hears");
    }
    let began = Instant::now();
    for o in open {
        assert!(timeout(Duration::from_secs(15), o).await.expect("it stays open").unwrap() > 0);
    }
    println!("with a role: {has_role}. What was open has ended after {:?}", began.elapsed());
}
