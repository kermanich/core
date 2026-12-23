//! Against a real OpenBao 2.7.4. Set `KERMANICH_TEST_BAO` to its program; without it the tests
//! say so and pass.
use kermanich_courier::bao::{Bao, Health, body_of, values_of};
use kermanich_courier::bootstrap::*;
use kermanich_courier::{Caller, Courier, audit::Audit, login::LoginKey, login::Session};
use kermanich_model::Id;
use kermanich_proto::{Fault, mode::Says, secrets::*, tls::PublicKey, wire};
use std::net::Ipv4Addr;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
};

struct World {
    dir: PathBuf,
    bao: Child,
    c: Arc<Courier>,
}
impl Drop for World {
    fn drop(&mut self) {
        let _ = self.bao.kill();
        let _ = self.bao.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
fn start(dir: &Path) -> Child {
    let file = |n: &str| std::fs::OpenOptions::new().create(true).append(true).open(dir.join(n)).unwrap();
    Command::new(std::env::var_os("KERMANICH_TEST_BAO").unwrap())
        .args(["server", "-log-level=trace"])
        .arg(format!("-config={}/bao.hcl", dir.display()))
        .env_clear()
        .stdin(Stdio::null())
        .stdout(file("bao.out"))
        .stderr(file("bao.err"))
        .spawn()
        .unwrap()
}
impl World {
    async fn new(name: &str) -> Option<World> {
        World::of(name, false).await
    }
    async fn of(name: &str, test: bool) -> Option<World> {
        if std::env::var_os("KERMANICH_TEST_BAO").is_none() {
            println!("skipped: set KERMANICH_TEST_BAO to the OpenBao program");
            return None;
        }
        static PORT: AtomicU16 = AtomicU16::new(0);
        // Below 32768: from there on Linux gives ports to outgoing connections.
        let port = 20_000 + (std::process::id() % 3_000) as u16 * 4 + PORT.fetch_add(2, Ordering::SeqCst);
        // A socket path has at most 104 bytes on a Mac.
        let dir = std::env::temp_dir().join(format!("kc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::create_dir_all(dir.join("nodes")).unwrap();
        std::fs::write(dir.join("seal.key"), *random_key().unwrap()).unwrap();
        let p = |n: &str| dir.join(n).display().to_string();
        let me = std::fs::metadata(&dir).unwrap();
        let (user, group) = (me.uid().to_string(), me.gid().to_string());
        let text = Config {
            folder: &p("data"),
            seal_key: &p("seal.key"),
            socket: &p("bao.sock"),
            socket_mode: "0660",
            socket_owner: (&user, &group),
            port,
            audit: [&p("audit1.log"), &p("audit2.log")],
            cluster: None,
        };
        std::fs::write(dir.join("bao.hcl"), text.text()).unwrap();
        let child = start(&dir);
        let bao = Bao::new(dir.join("bao.sock"));
        wait_for(&bao, &[Health::NotInitialized], 20).await.unwrap();
        assert_eq!(std::fs::metadata(dir.join("bao.sock")).unwrap().mode() & 0o777, 0o660);
        let key = LoginKey::create(&dir.join("login.key")).unwrap();
        assert!(LoginKey::create(&dir.join("login.key")).is_err(), "a key is never replaced");
        let birth = initialize(&bao).await.unwrap();
        wait_for(&bao, &[Health::Active], 20).await.unwrap();
        // An interrupted setup does it again.
        configure(&bao, &birth, &key.public_pem(), "laptop", test).await.unwrap();
        configure(&bao, &birth, &key.public_pem(), "laptop", test).await.unwrap();
        revoke_root(&bao, &birth).await.unwrap();
        revoke_root(&bao, &birth).await.unwrap();
        assert!(configure(&bao, &birth, &key.public_pem(), "laptop", test).await.is_err());
        let c = Arc::new(Courier {
            token_keys: Default::default(),
            installation: "laptop".into(),
            file: if test { Says::Test } else { Says::Production },
            bao,
            session: Session::new(LoginKey::load(&dir.join("login.key")).unwrap()),
            audit: Audit::open(&dir.join("audit.log"), 1 << 20).unwrap(),
            placements: dir.join("placements.cbor"),
            nodes: dir.join("nodes"),
        });
        Some(World { dir, bao: child, c })
    }
    fn place(&self, p: &Placements) {
        std::fs::write(self.dir.join("placements.cbor"), wire::encode(p).unwrap()).unwrap();
    }
    async fn core(&self, q: Request) -> Result<Reply, Fault> {
        self.c.answer(Caller::Core, 501, q).await
    }
}
fn id(n: u128) -> Id {
    Id::from_parts(7, n)
}
fn version(n: u64) -> VersionRef {
    VersionRef { namespace: id(1), secret: id(2), version: n }
}
fn code<T: std::fmt::Debug>(r: Result<T, Fault>) -> String {
    r.unwrap_err().code
}
fn values(r: Result<Reply, Fault>) -> Vec<(String, Hidden)> {
    match r.unwrap() {
        Reply::Values(v) => v,
        r => panic!("{r:?}"),
    }
}

#[tokio::test]
async fn versions_never_change_and_go_only_where_they_may() {
    let Some(mut w) = World::new("a").await else { return };
    let (c, root) = (w.c.clone(), Caller::Root);
    let hidden = |s: &str| Hidden::new(s.as_bytes().to_vec());
    let marker = "marker-7f3a91c4e2";
    let typed =
        vec![("token".to_owned(), hidden(marker)), ("bytes".to_owned(), Hidden::new(vec![0, 255, 10]))];

    // Generate: the second call changes nothing, also when many come at once.
    let generate =
        |n| Request::Generate { what: version(n), keys: vec![("password".into(), Recipe::Password(40))] };
    w.place(&Placements { uses: vec![(id(9), version(1)), (id(9), version(5))], ..Placements::default() });
    let use_it = |n| Request::Use { what: version(n), for_object: id(9) };
    w.core(generate(1)).await.unwrap();
    let first = values(c.answer(Caller::Engine, 502, use_it(1)).await);
    assert_eq!(first[0].1.reveal().len(), 40);
    let mut many = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let (c, q) = (c.clone(), generate(5));
        many.spawn(async move { c.answer(Caller::Core, 501, q).await });
    }
    while let Some(m) = many.join_next().await {
        m.unwrap().unwrap();
    }
    w.core(generate(1)).await.unwrap();
    assert!(values(c.answer(Caller::Engine, 502, use_it(1)).await) == first, "the value changed");
    assert!(values(c.answer(Caller::Engine, 502, use_it(5)).await) != first);

    // Store: the same again is fine, something else is refused.
    let store = |keys: &[(String, Hidden)]| Request::Store { what: version(2), keys: keys.to_vec() };
    w.core(store(&typed)).await.unwrap();
    w.core(store(&[typed[1].clone(), typed[0].clone()])).await.unwrap();
    assert_eq!(code(w.core(store(&typed[..1])).await), "Exists");
    let big = [("k".to_owned(), Hidden::new(vec![7; 65_536]))];
    w.core(Request::Store { what: version(3), keys: big.to_vec() }).await.unwrap();
    let more = [("k".to_owned(), Hidden::new(vec![7; 65_537]))];
    assert_eq!(code(w.core(Request::Store { what: version(4), keys: more.to_vec() }).await), "TooLarge");
    assert!(matches!(w.core(Request::Exists { what: version(2) }).await, Ok(Reply::Exists(true))));
    assert!(matches!(w.core(Request::Exists { what: version(4) }).await, Ok(Reply::Exists(false))));

    // Who may ask what.
    let (node, copy) = (id(20), id(30));
    let envelope = || Request::Envelope { copy: copy.clone(), node: node.clone() };
    // The core asks for nodes on other machines. Only the node can open the answer.
    let said = c.answer(Caller::Core, 600, envelope()).await.unwrap_err().text;
    assert!(!said.contains("may not ask this"), "{said}");
    for who in [Caller::Engine, Caller::Nobody] {
        assert_eq!(code(c.answer(who, 600, envelope()).await), "NotAllowed");
    }
    for q in [
        generate(7),
        store(&typed),
        Request::Exists { what: version(1) },
        Request::Forget { what: vec![], permit: "p".into() },
    ] {
        assert_eq!(code(c.answer(Caller::Engine, 600, q.clone()).await), "NotAllowed");
        assert_eq!(code(c.answer(root, 0, q).await), "NotAllowed");
    }
    assert_eq!(code(c.answer(root, 0, use_it(1)).await), "NotAllowed");
    assert_eq!(code(w.core(use_it(2)).await), "NotAllowed");
    assert_eq!(code(c.answer(Caller::Engine, 502, use_it(2)).await), "NotAllowed");

    // An engine acts for a parent that may use the values of its child `Secret`. The table names
    // object, secret and version, and only exactly that is given out.
    let child = |s: u128, n| VersionRef { namespace: id(1), secret: id(s), version: n };
    for v in [child(41, 1), child(41, 2), child(42, 1)] {
        let keys = vec![("password".into(), Recipe::Password(24))];
        w.core(Request::Generate { what: v, keys }).await.unwrap();
    }
    let use_as = |object: u128, what| {
        let q = Request::Use { what, for_object: id(object) };
        c.answer(Caller::Engine, 502, q)
    };
    assert_eq!(code(use_as(40, child(41, 1)).await), "NotAllowed", "before the core allows it");
    w.place(&Placements { uses: vec![(id(40), child(41, 1))], ..Placements::default() });
    assert_eq!(values(use_as(40, child(41, 1)).await)[0].1.reveal().len(), 24);
    // The core needs addresses for alerts and a login for sign-in. The same table decides.
    let core = |object: u128, what| w.core(Request::Use { what, for_object: id(object) });
    assert_eq!(values(core(40, child(41, 1)).await)[0].1.reveal().len(), 24);
    assert_eq!(code(core(40, child(42, 1)).await), "NotAllowed", "not everything");
    let elsewhere = VersionRef { namespace: id(3), ..child(41, 1) };
    for (object, what, why) in [
        (40, child(41, 2), "another version"),
        (40, child(42, 1), "another child"),
        (40, elsewhere, "another namespace"),
        (43, child(41, 1), "another parent"),
        (41, child(41, 1), "the child itself"),
    ] {
        assert_eq!(code(use_as(object, what).await), "NotAllowed", "{why}");
    }
    let forget = Request::Forget { what: vec![child(41, 1)], permit: "p".into() };
    assert_eq!(code(w.core(forget).await), "InUse");
    w.place(&Placements::default());
    assert_eq!(code(use_as(40, child(41, 1)).await), "NotAllowed", "after it was taken back");
    std::fs::remove_file(w.dir.join("placements.cbor")).unwrap();
    assert_eq!(code(use_as(40, child(41, 1)).await), "NoPlacements");
    w.place(&Placements::default());

    // Envelopes follow the table, and nothing else.
    let (secret, public) = <hpke::kem::X25519HkdfSha256 as hpke::Kem>::gen_keypair();
    let public = hpke::Serializable::to_bytes(&public).to_vec();
    assert_eq!(code(c.answer(root, 0, envelope()).await), "NotAllowed");
    let placed = PlacedCopy {
        copy: copy.clone(),
        node: node.clone(),
        secrets: vec![version(1), version(2)],
        identity: None,
        audiences: vec![],
        workload: String::new(),
    };
    let table = Placements { copies: vec![placed], uses: vec![(id(9), version(1))], ..Placements::default() };
    w.place(&table);
    assert_eq!(code(c.answer(root, 0, envelope()).await), "NoNodeKey");
    let key = |public: Vec<u8>| Request::NodeKey { node: node.clone(), public, identity: None };
    assert!(c.answer(root, 0, key(vec![1; 31])).await.is_err());
    c.answer(root, 0, key(public.clone())).await.unwrap();
    c.answer(root, 0, key(public.clone())).await.unwrap();
    assert_eq!(code(c.answer(root, 0, key(vec![9; 32])).await), "NotAllowed");
    // Only a node that a person let in again under another identity has another key. One that was known
    // before anybody wrote down its identity names it first.
    let named = |public: Vec<u8>, who: u8| Request::NodeKey {
        node: node.clone(),
        public,
        identity: Some(PublicKey([who; 32])),
    };
    assert_eq!(code(c.answer(root, 0, named(vec![9; 32], 1)).await), "NotAllowed");
    c.answer(root, 0, named(public.clone(), 1)).await.unwrap();
    assert_eq!(code(c.answer(root, 0, named(vec![9; 32], 1)).await), "NotAllowed");
    c.answer(root, 0, named(vec![9; 32], 2)).await.unwrap();
    assert_eq!(code(c.answer(root, 0, named(public.clone(), 2)).await), "NotAllowed");
    assert_eq!(code(c.answer(root, 0, key(public.clone())).await), "NotAllowed");
    c.answer(root, 0, named(public.clone(), 3)).await.unwrap();
    let Reply::Envelope(sealed) = c.answer(root, 0, envelope()).await.unwrap() else { panic!() };
    let bound: (String, Id, Id) = wire::decode(&sealed.bound_to).unwrap();
    assert_eq!(bound, ("laptop".to_owned(), copy.clone(), node.clone()));
    let open = |aad: &[u8]| {
        hpke::single_shot_open::<
            hpke::aead::ChaCha20Poly1305,
            hpke::kdf::HkdfSha256,
            hpke::kem::X25519HkdfSha256,
        >(
            &hpke::OpModeR::Base,
            &secret,
            &hpke::Deserializable::from_bytes(&sealed.encapsulated).unwrap(),
            b"kermanich envelope 1",
            &sealed.ciphertext,
            aad,
        )
    };
    assert!(open(b"something else").is_err());
    let opened: Opened = wire::decode(&open(&sealed.bound_to).unwrap()).unwrap();
    assert_eq!(opened.values.len(), 2);
    assert_eq!(opened.values[0].1, first);
    assert!(opened.values[1].1.contains(&typed[0]) && opened.values[1].1.contains(&typed[1]));
    assert_eq!(
        code(c.answer(root, 0, Request::Envelope { copy: copy.clone(), node: id(21) }).await),
        "NotAllowed"
    );

    // Delete: never what is in use, never without a permit, and a missing table means no.
    let forget = |n, permit: &str| Request::Forget { what: vec![version(n)], permit: permit.into() };
    assert_eq!(code(w.core(forget(1, "op-1")).await), "InUse");
    assert_eq!(code(w.core(forget(3, "")).await), "NotAllowed");
    std::fs::write(w.dir.join("placements.cbor"), b"").unwrap();
    assert_eq!(code(w.core(forget(3, "op-1")).await), "NoPlacements");
    assert_eq!(code(c.answer(root, 0, envelope()).await), "NoPlacements");
    w.place(&table);
    w.core(forget(3, "op-1")).await.unwrap();
    assert!(matches!(w.core(Request::Exists { what: version(3) }).await, Ok(Reply::Exists(false))));
    assert!(matches!(w.core(Request::Exists { what: version(2) }).await, Ok(Reply::Exists(true))));

    // OpenBao restarts: it unlocks itself, and the session goes on.
    assert!(matches!(w.core(Request::Health).await, Ok(Reply::Health(Ok(_)))));
    w.bao.kill().unwrap();
    w.bao.wait().unwrap();
    assert!(matches!(w.core(Request::Health).await, Ok(Reply::Health(Err(_)))));
    assert_eq!(code(c.answer(root, 0, envelope()).await), "OpenBaoDown");
    w.bao = start(&w.dir);
    wait_for(&c.bao, &[Health::Active], 30).await.unwrap();
    c.answer(root, 0, envelope()).await.unwrap();
    c.session.forget().await;
    c.answer(root, 0, envelope()).await.unwrap();

    // No value anywhere, in any usual spelling.
    let log = std::fs::read_to_string(w.dir.join("audit.log")).unwrap();
    assert!(log.lines().filter(|l| l.contains("\"Envelope\"")).count() >= 2, "{log}");
    let generated = String::from_utf8(first[0].1.reveal().to_vec()).unwrap();
    use base64::{Engine, engine::general_purpose::STANDARD};
    for s in [marker.to_owned(), STANDARD.encode(marker), generated.clone(), STANDARD.encode(generated)] {
        search(&w.dir, s.as_bytes());
    }
    let e = format!("{:?}", w.core(store(&typed[..1])).await);
    assert!(!e.contains(marker), "{e}");
}
fn search(dir: &Path, what: &[u8]) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            search(&p, what);
        } else if p.is_file() {
            let b = std::fs::read(&p).unwrap();
            assert!(!b.windows(what.len()).any(|x| x == what), "a value is in {}", p.display());
        }
    }
}

#[tokio::test]
async fn nothing_is_delivered_without_an_audit_line() {
    let Some(w) = World::new("b").await else { return };
    w.core(Request::Generate { what: version(1), keys: vec![("k".into(), Recipe::Bytes(32))] })
        .await
        .unwrap();
    w.place(&Placements { uses: vec![(id(9), version(1))], ..Placements::default() });
    let c = Courier {
        token_keys: Default::default(),
        installation: "laptop".into(),
        file: Says::Production,
        bao: w.c.bao.clone(),
        session: Session::new(LoginKey::load(&w.dir.join("login.key")).unwrap()),
        // Each line rotates, and the folder of the old file is gone.
        audit: Audit::open(&w.dir.join("nodes/audit.log"), 0).unwrap(),
        placements: w.dir.join("placements.cbor"),
        nodes: w.dir.join("nodes"),
    };
    let ask = || c.answer(Caller::Engine, 502, Request::Use { what: version(1), for_object: id(9) });
    for _ in 0..12 {
        ask().await.unwrap();
    }
    let kept = std::fs::read_dir(w.dir.join("nodes")).unwrap().count();
    assert_eq!(kept, 9, "eight old files and the present one");
    std::fs::remove_dir_all(w.dir.join("nodes")).unwrap();
    assert_eq!(code(ask().await), "NoAudit");
}

#[tokio::test]
async fn another_key_cannot_log_in() {
    let Some(w) = World::new("c").await else { return };
    let other = LoginKey::create(&w.dir.join("other.key")).unwrap();
    assert!(other.log_in(&w.c.bao, "courier").await.is_err());
    let key = LoginKey::load(&w.dir.join("login.key")).unwrap();
    let token = key.log_in(&w.c.bao, "courier").await.unwrap();
    w.core(Request::Generate { what: version(1), keys: vec![("k".into(), Recipe::Bytes(32))] })
        .await
        .unwrap();
    // The courier's own token can neither change, nor delete, nor list.
    let path = format!("{}/{}/1", id(1), id(2));
    let body = || Hidden::new(br#"{"options":{"cas":1},"data":{"k":"eA=="}}"#.to_vec());
    for (method, path) in [
        ("POST", format!("secrets/data/{path}")),
        ("DELETE", format!("secrets/data/{path}")),
        ("DELETE", format!("secrets/metadata/{path}")),
        ("LIST", format!("secrets/metadata/{}", id(1))),
        ("POST", "secrets/config".to_owned()),
        ("GET", "sys/policies/acl/courier".to_owned()),
    ] {
        let a = w.c.bao.call(method, &path, Some(&token), body()).await.unwrap();
        assert_eq!(a.status, 403, "{method} {path}: {}", a.complaint());
    }
}

#[tokio::test]
async fn certificates_name_the_workload_of_the_table() {
    let Some(w) = World::new("certs").await else { return };
    let (copy, node, who) = (id(10), id(11), id(12));
    let mut placed = PlacedCopy {
        copy: copy.clone(),
        node: node.clone(),
        secrets: vec![],
        identity: Some(who.clone()),
        audiences: vec![],
        workload: String::new(),
    };
    w.place(&Placements { revision: 1, copies: vec![placed.clone()], uses: vec![], tokens: None });
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    // It claims to be somebody else, in every way that a request can.
    let mut p = rcgen::CertificateParams::new(vec!["orders.example.com".into()]).unwrap();
    p.distinguished_name.push(rcgen::DnType::CommonName, "admin");
    p.subject_alt_names.push(rcgen::SanType::URI("spiffe://laptop.internal/w/other".try_into().unwrap()));
    let csr = p.serialize_request(&key).unwrap().der().to_vec();
    let ask = |node: &Id| Request::Certificate { copy: copy.clone(), node: node.clone(), csr: csr.clone() };
    let Reply::Certificate(c) = w.c.answer(Caller::Root, 0, ask(&node)).await.unwrap() else { panic!() };
    assert!((c.until - c.from).abs_diff(24 * 3_600_000) < 120_000, "{c:?}");
    let shown = |pem: &str| {
        let f = w.dir.join("shown.pem");
        std::fs::write(&f, pem).unwrap();
        let o =
            std::process::Command::new("openssl").args(["x509", "-noout", "-text", "-in"]).arg(&f).output();
        String::from_utf8(o.unwrap().stdout).unwrap()
    };
    let text = shown(&c.chain);
    assert!(text.contains(&format!("URI:spiffe://laptop.internal/w/{who}")), "{text}");
    for no in ["other", "admin", "example.com", "DNS:"] {
        assert!(!text.contains(no), "{no}: {text}");
    }
    assert!(shown(&c.ca).contains("CA:TRUE"));
    // Not on another node, not for a copy without the right, and not for anybody but a node.
    assert_eq!(code(w.c.answer(Caller::Root, 0, ask(&id(99))).await), "NotAllowed");
    w.core(ask(&node)).await.unwrap();
    assert_eq!(code(w.core(ask(&id(99))).await), "NotAllowed");
    assert_eq!(code(w.c.answer(Caller::Engine, 600, ask(&node)).await), "NotAllowed");
    placed.identity = None;
    w.place(&Placements { revision: 2, copies: vec![placed], uses: vec![], tokens: None });
    assert_eq!(code(w.c.answer(Caller::Root, 0, ask(&node)).await), "NotAllowed");
    // The only member cannot be removed, and an address that nobody has is no mistake.
    assert!(matches!(w.core(Request::RetireMember { address: "10.0.0.9".into() }).await, Ok(Reply::Ok)));
}

/// The broker of AWS shows a certificate there. AWS trusts one name of this authority, so nobody else may get it.
#[tokio::test]
async fn the_broker_gets_its_own_name_and_nothing_else() {
    let Some(w) = World::new("broker").await else { return };
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let mut p = rcgen::CertificateParams::new(vec!["orders.example.com".into()]).unwrap();
    p.distinguished_name.push(rcgen::DnType::CommonName, "admin");
    let csr = p.serialize_request(&key).unwrap().der().to_vec();
    let ask = || Request::BrokerCertificate { csr: csr.clone() };
    let Reply::Certificate(c) = w.c.answer(Caller::Broker, 700, ask()).await.unwrap() else { panic!() };
    assert!((c.until - c.from).abs_diff(3_600_000) < 120_000, "an hour: {c:?}");
    let shown = |pem: &str| {
        let f = w.dir.join("shown.pem");
        std::fs::write(&f, pem).unwrap();
        let o = Command::new("openssl").args(["x509", "-noout", "-text", "-in"]).arg(&f).output();
        String::from_utf8(o.unwrap().stdout).unwrap()
    };
    let text = shown(&c.chain);
    assert!(text.contains("URI:spiffe://laptop.internal/w/kermanich-broker-aws"), "{text}");
    assert!(!text.contains("admin") && !text.contains("example.com"), "{text}");
    for who in [Caller::Root, Caller::Core, Caller::Engine, Caller::Nobody] {
        assert_eq!(code(w.c.answer(who, 0, ask()).await), "NotAllowed", "{who:?}");
    }
    // It reads no secret and signs for nobody.
    let copy = Request::Certificate { copy: id(10), node: id(11), csr: csr.clone() };
    let use_it = Request::Use { what: version(1), for_object: id(9) };
    for q in [copy, use_it, Request::Authority, Request::Health] {
        assert_eq!(code(w.c.answer(Caller::Broker, 700, q).await), "NotAllowed");
    }
    // What AWS is told to trust is the authority that signed it.
    let Reply::Authority { ca, broker } = w.c.answer(Caller::Root, 0, Request::Authority).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(broker, "spiffe://laptop.internal/w/kermanich-broker-aws");
    assert_eq!(ca.trim(), c.ca.trim());
    assert!(shown(&ca).contains("CA:TRUE"));
    let log = std::fs::read_to_string(w.dir.join("audit.log")).unwrap();
    assert!(log.lines().any(|l| l.contains("BrokerCertificate") && l.contains("700")), "{log}");
}

/// The way of a restore: an empty OpenBao with the same seal key takes over everything, and knows the old
/// courier again.
#[tokio::test]
async fn another_openbao_takes_over_a_snapshot() {
    let Some(a) = World::new("save").await else { return };
    let token = a.c.session.token(&a.c.bao).await.unwrap();
    let body = body_of(&[("k".into(), Hidden::new(b"a value".to_vec()))]);
    assert!(a.c.bao.call("POST", "secrets/data/x", Some(&token), body).await.unwrap().ok());
    let path = a.dir.join("bao.snap");
    let mut f = std::fs::File::create(&path).unwrap();
    save(&a.c.bao, &a.c.session.key, &mut f).await.unwrap();
    let snapshot = std::fs::read(&path).unwrap();
    assert!(!snapshot.windows(7).any(|w| w == b"a value") && snapshot.len() > 1000);
    assert!(a.c.bao.download("sys/storage/raft/snapshot", &token, &mut f).await.is_err(), "not the courier");

    let birth = async |name: &str| {
        let dir = std::env::temp_dir().join(format!("kc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("data")).unwrap();
        let seal = std::fs::read(a.dir.join("seal.key")).unwrap();
        std::fs::write(dir.join("seal.key"), seal).unwrap();
        let old = std::fs::read_to_string(a.dir.join("bao.hcl")).unwrap();
        // The audit files keep their names: OpenBao stays locked when they differ from the snapshot.
        let (from, to) = (a.dir.display().to_string(), dir.display().to_string());
        let moved = |l: &str| if l.contains("file_path") { l.into() } else { l.replace(&from, &to) };
        let text = old.lines().map(moved).collect::<Vec<String>>().join("\n");
        // Ports that nobody uses right now.
        let first: u16 = old.split("127.0.0.1:").nth(1).unwrap()[..5].parse().unwrap();
        let (a, b) = [0, 0].map(|p| std::net::TcpListener::bind(("127.0.0.1", p)).unwrap()).into();
        let port = |l: &std::net::TcpListener| format!(":{}", l.local_addr().unwrap().port());
        // The first address in the file is the one between members, one above the other.
        let (low, high) = (first - 1, first);
        let text = text.replace(&format!(":{high}"), &port(&a)).replace(&format!(":{low}"), &port(&b));
        drop((a, b));
        std::fs::write(dir.join("bao.hcl"), text).unwrap();
        let child = start(&dir);
        let bao = Bao::new(dir.join("bao.sock"));
        wait_for(&bao, &[Health::NotInitialized], 20).await.unwrap();
        let birth = initialize(&bao).await.unwrap();
        wait_for(&bao, &[Health::Active], 20).await.unwrap();
        (dir, child, bao, birth)
    };
    let (dir, mut child, bao, b) = birth("take").await;
    restore(&bao, &b, snapshot.clone()).await.unwrap();
    wait_for(&bao, &[Health::Active], 60).await.unwrap();
    let key = LoginKey::load(&a.dir.join("login.key")).unwrap();
    let mut got = Err(Fault::new("", ""));
    for _ in 0..100 {
        got = key.log_in(&bao, "courier").await;
        if got.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    let token = got.unwrap();
    let x = bao.call("GET", "secrets/data/x", Some(&token), Hidden::new(vec![])).await.unwrap();
    assert_eq!(values_of(&x).unwrap().unwrap()[0].1.reveal(), b"a value");
    assert!(revoke_root(&bao, &b).await.is_ok(), "the token of the empty one ended");
    let _ = (child.kill(), child.wait(), std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn keys_of_certificates_stay_in_openbao() {
    use hpke::Deserializable as _;
    use kermanich_courier::keys;
    let Some(w) = World::new("k").await else { return };
    let pair = |n, purpose| Request::KeyPair { what: version(n), purpose };
    let public = async |n, purpose| match w.core(pair(n, purpose)).await {
        Ok(Reply::Public(p)) => p,
        r => panic!("{r:?}"),
    };
    // The same question gives the same key, also when two ask at once.
    let account = public(1, KeyUse::Account).await;
    let both = tokio::join!(public(2, KeyUse::Certificate), public(2, KeyUse::Certificate));
    assert_eq!(both.0, both.1);
    assert_eq!(public(1, KeyUse::Account).await, account);
    assert_ne!(account, both.0);

    // Each has one use.
    let sign = |n| Request::SignAs { what: version(n), text: b"text".to_vec() };
    let ask = |n| Request::SigningRequest { what: version(n), name: "shop.example.com".into() };
    assert!(matches!(w.core(sign(1)).await, Ok(Reply::Signature(s)) if s.len() == 64));
    let Ok(Reply::SigningRequest(der)) = w.core(ask(2)).await else { panic!("no request") };
    assert!(der.windows(65).any(|x| x == both.0));
    for wrong in [sign(2), ask(1), pair(1, KeyUse::Certificate), pair(2, KeyUse::Account)] {
        assert_eq!(code(w.core(wrong).await), "NotAllowed");
    }
    assert_eq!(code(w.core(sign(3)).await), "NotStored");
    // Neither a node nor an engine may ask for any of it.
    for who in [Caller::Root, Caller::Engine, Caller::Nobody] {
        for q in [pair(4, KeyUse::Account), sign(1), ask(2)] {
            assert_eq!(code(w.c.answer(who, 1, q).await), "NotAllowed");
        }
    }

    // A machine that the table names gets the key in its envelope.
    let secret = <hpke::kem::X25519HkdfSha256 as hpke::Kem>::PrivateKey::from_bytes(&[7; 32]).unwrap();
    let key = hpke::Serializable::to_bytes(&<hpke::kem::X25519HkdfSha256 as hpke::Kem>::sk_to_pk(&secret));
    let (domain, node) = (id(2), id(20));
    w.c.answer(
        Caller::Root,
        0,
        Request::NodeKey { node: node.clone(), public: key.to_vec(), identity: None },
    )
    .await
    .unwrap();
    let placed = PlacedCopy {
        copy: domain.clone(),
        node: node.clone(),
        secrets: vec![version(2)],
        identity: None,
        audiences: vec![],
        workload: String::new(),
    };
    w.place(&Placements { copies: vec![placed], ..Placements::default() });
    let q = Request::Envelope { copy: domain, node };
    let Ok(Reply::Envelope(s)) = w.c.answer(Caller::Root, 0, q).await else { panic!("no envelope") };
    let plain = hpke::single_shot_open::<
        hpke::aead::ChaCha20Poly1305,
        hpke::kdf::HkdfSha256,
        hpke::kem::X25519HkdfSha256,
    >(
        &hpke::OpModeR::Base,
        &secret,
        &hpke::Deserializable::from_bytes(&s.encapsulated).unwrap(),
        b"kermanich envelope 1",
        &s.ciphertext,
        &s.bound_to,
    );
    let opened: Opened = wire::decode(&plain.unwrap()).unwrap();
    let (name, value) = &opened.values[0].1[0];
    assert_eq!(name, CERTIFICATE_KEY);
    assert_eq!(keys::public(value).unwrap(), both.0);
    // In use, so it stays.
    let forget = Request::Forget { what: vec![version(2)], permit: "op".into() };
    assert_eq!(code(w.core(forget).await), "InUse");
}

/// Who may have which token, and what it says. An independent library reads it when
/// `KERMANICH_TEST_PYTHON` is a Python with PyJWT and cryptography.
#[tokio::test]
async fn tokens_say_who_a_copy_is_and_keys_change() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let Some(w) = World::new("t").await else { return };
    let (c, copy, node, who) = (w.c.clone(), id(30), id(20), id(77));
    let ask = async |copy: &Id, node: &Id, audience: &str| {
        let q = Request::Token { copy: copy.clone(), node: node.clone(), audience: audience.into() };
        c.answer(Caller::Root, 0, q).await
    };
    let at = "https://id.example.com/prod";
    let table = |key: Option<u32>, identity: Option<Id>| Placements {
        revision: 1,
        copies: vec![PlacedCopy {
            copy: copy.clone(),
            node: node.clone(),
            secrets: vec![],
            identity,
            audiences: vec!["sts.amazonaws.com".into()],
            workload: "/shop/Service/orders".into(),
        }],
        uses: vec![],
        tokens: key.map(|key| TokenIssuer { address: at.into(), key }),
    };
    let good = "sts.amazonaws.com";
    assert_eq!(code(ask(&copy, &node, good).await), "NoPlacements");
    w.place(&table(None, Some(who.clone())));
    assert_eq!(code(ask(&copy, &node, good).await), "NoIssuer");
    w.place(&table(Some(1), None));
    assert_eq!(code(ask(&copy, &node, good).await), "NotAllowed", "without an identity");
    w.place(&table(Some(1), Some(who.clone())));
    for (c, n, a) in [
        (&copy, &node, "sts.example.com"),
        (&copy, &id(21), good),
        (&id(31), &node, good),
        (&copy, &node, ""),
    ] {
        assert_eq!(code(ask(c, n, a).await), "NotAllowed", "{c} {n} {a}");
    }
    for q in [Request::TokenKeys, Request::NewTokenKey, Request::DropTokenKeys { before: 1 }] {
        for caller in [Caller::Root, Caller::Engine, Caller::Nobody] {
            assert_eq!(code(c.answer(caller, 0, q.clone()).await), "NotAllowed");
        }
    }
    let token = async || match ask(&copy, &node, good).await.unwrap() {
        Reply::Token(t) => t,
        r => panic!("{r:?}"),
    };
    let keys = async |q: Request| match w.core(q).await.unwrap() {
        Reply::TokenKeys(k) => k,
        r => panic!("{r:?}"),
    };
    let check = |t: &Token, keys: &[TokenKey], fits: bool| {
        let jwt = std::str::from_utf8(t.jwt.reveal()).unwrap();
        let part = |n: usize| -> serde_json::Value {
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(jwt.split('.').nth(n).unwrap()).unwrap()).unwrap()
        };
        let (head, claims) = (part(0), part(1));
        assert_eq!(head["alg"], "RS256");
        assert_eq!(keys.iter().any(|k| head["kid"] == k.id.as_str()), fits);
        assert_eq!((&claims["iss"], &claims["aud"]), (&at.into(), &good.into()));
        assert_eq!(claims["sub"], format!("spiffe://laptop.internal/w/{who}"));
        assert_eq!(claims["exp"].as_u64().unwrap() - claims["iat"].as_u64().unwrap(), 3600);
        assert_eq!(claims["kermanich"]["workload"], "/shop/Service/orders");
        let Some(python) = std::env::var_os("KERMANICH_TEST_PYTHON") else {
            return println!("not checked by another library: set KERMANICH_TEST_PYTHON");
        };
        let one = |k: &TokenKey| serde_json::json!({"kty": "RSA", "alg": "RS256", "use": "sig", "kid": k.id, "n": k.n, "e": k.e});
        let set = serde_json::json!({"keys": keys.iter().map(one).collect::<Vec<_>>()});
        std::fs::write(w.dir.join("set.json"), set.to_string()).unwrap();
        std::fs::write(w.dir.join("token"), jwt).unwrap();
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/check_token.py");
        let mut r = Command::new(python);
        let r = r
            .arg("-I")
            .arg(script)
            .arg(w.dir.join("set.json"))
            .arg(w.dir.join("token"))
            .args([at, good])
            .output()
            .unwrap();
        std::fs::remove_file(w.dir.join("token")).unwrap();
        let said = String::from_utf8_lossy(&r.stdout).into_owned() + &String::from_utf8_lossy(&r.stderr);
        assert_eq!(r.status.success(), fits, "{said}");
        println!("another library: {}", said.lines().last().unwrap_or(""));
    };
    let first = token().await;
    let one = keys(Request::TokenKeys).await;
    assert_eq!(one.iter().map(|k| k.version).collect::<Vec<_>>(), [1]);
    assert!(one[0].made > 1_700_000_000_000 && one[0].made <= first.until);
    check(&first, &one, true);

    // A new key signs nothing before the table names it, and the old one counts until it is dropped.
    let two = keys(Request::NewTokenKey).await;
    assert_eq!(two.iter().map(|k| k.version).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(two[0], one[0]);
    check(&token().await, &one, true);
    assert_eq!(code(w.core(Request::DropTokenKeys { before: 2 }).await), "NotAllowed", "it still signs");
    w.place(&table(Some(2), Some(who.clone())));
    let second = token().await;
    check(&second, &one, false);
    check(&second, &two, true);
    check(&first, &two, true);
    let left = keys(Request::DropTokenKeys { before: 2 }).await;
    assert_eq!(left.iter().map(|k| k.version).collect::<Vec<_>>(), [2]);
    check(&second, &left, true);
    check(&first, &left, false);
    w.place(&table(Some(1), Some(who.clone())));
    assert!(ask(&copy, &node, good).await.is_err(), "nothing is signed with a key that was dropped");

    // The private half cannot be asked for, whatever login the courier uses.
    for role in ["courier", "keys"] {
        let t = c.session.key.log_in(&c.bao, role).await.unwrap();
        for path in ["signing/export/signing-key/workload-token", "signing/backup/workload-token"] {
            let a = c.bao.json("GET", path, Some(&t), &serde_json::Value::Null).await.unwrap();
            assert_eq!(a.status, 403, "{role} {path}");
        }
    }
    // Each token is in the log with its number, and none with its content.
    let log = std::fs::read_to_string(w.dir.join("audit.log")).unwrap();
    assert!(log.contains("\"Token\"") && log.contains(good) && log.contains(who.as_str()), "{log}");
    search(&w.dir, second.jwt.reveal());
}

/// OpenBao says for ever what setup has said once, and the courier cannot change it.
#[tokio::test(flavor = "multi_thread")]
async fn openbao_keeps_whether_this_is_for_tests() {
    let (Some(mut test), Some(mut real)) = (World::of("mt", true).await, World::of("mp", false).await) else {
        return;
    };
    let said = async |w: &World| match w.core(Request::Mode).await.unwrap() {
        Reply::Mode(s) => s,
        r => panic!("{r:?}"),
    };
    assert_eq!((said(&test).await, said(&real).await), (Says::Test, Says::Production));
    // Somebody changes the file, in either direction.
    for (w, other) in [(&mut test, Says::Production), (&mut real, Says::Test)] {
        Arc::get_mut(&mut w.c).unwrap().file = other;
        assert!(matches!(said(w).await, Says::Unclear(_)));
    }
    // With everything that the courier may do it gets no other authority.
    let c = &real.c;
    let token = c.session.token(&c.bao).await.unwrap();
    let new = serde_json::json!({"common_name": "laptop test workloads", "key_type": "ec", "key_bits": 256});
    for (method, path) in [
        ("POST", "identity-ca/root/generate/internal"),
        ("DELETE", "identity-ca/root"),
        ("POST", "identity-ca/config/ca"),
    ] {
        let a = c.bao.json(method, path, Some(&token), &new).await.unwrap();
        assert_eq!(a.status, 403, "{method} {path}: {}", a.complaint());
    }
}

/// Stands before an OpenBao and does what a network and a late copy do.
#[derive(Default)]
struct Front {
    /// So many reads of a version say "not found", as when it has not arrived here yet.
    late: AtomicUsize,
    /// So many writes of a version are done, and their answer is lost.
    lost: AtomicUsize,
}
impl Front {
    fn takes(n: &AtomicUsize) -> bool {
        let mut now = n.load(Ordering::SeqCst);
        while now > 0 {
            match n.compare_exchange(now, now - 1, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return true,
                Err(other) => now = other,
            }
        }
        false
    }
    async fn one(&self, mut c: UnixStream, to: &Path) -> std::io::Result<()> {
        let mut q = vec![];
        let (head, body) = loop {
            if c.read_buf(&mut q).await? == 0 {
                return Ok(());
            }
            let Some(end) = q.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
            let head = String::from_utf8_lossy(&q[..end]).to_lowercase();
            let length = head.lines().find_map(|l| l.strip_prefix("content-length:")?.trim().parse().ok());
            if q.len() >= end + 4 + length.unwrap_or(0) {
                break (q[..end].to_vec(), q[end + 4..].to_vec());
            }
        };
        let version = |method: &str| head.starts_with(format!("{method} /v1/secrets/data/").as_bytes());
        if version("GET") && Front::takes(&self.late) {
            let no = r#"{"errors":[]}"#;
            let all = format!("HTTP/1.1 404 Not Found\r\ncontent-length: {}\r\n\r\n{no}", no.len());
            return c.write_all(all.as_bytes()).await;
        }
        let mut s = UnixStream::connect(to).await?;
        s.write_all(&[&head[..], b"\r\nconnection: close\r\n\r\n", &body].concat()).await?;
        let mut a = vec![];
        s.read_to_end(&mut a).await?;
        if version("POST") && Front::takes(&self.lost) {
            return Ok(());
        }
        c.write_all(&a).await
    }
}
/// Three members, each with a courier of its own.
struct Three {
    dir: PathBuf,
    bao: Vec<Child>,
    c: Vec<Arc<Courier>>,
    front: Vec<Arc<Front>>,
}
impl Drop for Three {
    fn drop(&mut self) {
        for b in &mut self.bao {
            let _ = b.kill();
            let _ = b.wait();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
impl Three {
    async fn new(name: &str) -> Option<Three> {
        if std::env::var_os("KERMANICH_TEST_BAO").is_none() {
            println!("skipped: set KERMANICH_TEST_BAO to the OpenBao program");
            return None;
        }
        if std::net::TcpListener::bind("127.0.0.3:0").is_err() {
            println!("skipped: this system has only one local address");
            return None;
        }
        static PORT: AtomicU16 = AtomicU16::new(0);
        let port = 19_000 + (std::process::id() % 200) as u16 * 4 + PORT.fetch_add(2, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("kc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shared = |n: &str| dir.join(n).display().to_string();
        std::fs::write(shared("seal.key"), *random_key().unwrap()).unwrap();
        let made = rcgen::generate_simple_self_signed(vec![CLUSTER_NAME.into()]).unwrap();
        std::fs::write(shared("tls.pem"), made.cert.pem()).unwrap();
        std::fs::write(shared("tls.key"), made.signing_key.serialize_pem()).unwrap();
        let key = LoginKey::create(&dir.join("login.key")).unwrap();
        let me = std::fs::metadata(&dir).unwrap();
        let (user, group) = (me.uid().to_string(), me.gid().to_string());
        let mut w = Three { dir: dir.clone(), bao: vec![], c: vec![], front: vec![] };
        for n in 0..3u8 {
            let own = dir.join(n.to_string());
            std::fs::create_dir_all(own.join("data")).unwrap();
            std::fs::create_dir_all(own.join("nodes")).unwrap();
            let p = |n: &str| own.join(n).display().to_string();
            let first = [Ipv4Addr::LOCALHOST];
            let (certificate, file) = (shared("tls.pem"), shared("tls.key"));
            let text = Config {
                folder: &p("data"),
                seal_key: &shared("seal.key"),
                socket: &p("bao.sock"),
                socket_mode: "0660",
                socket_owner: (&user, &group),
                port,
                // The same on each member, as OpenBao wants it: else it can never become the active one.
                audit: [&shared("audit1.log"), &shared("audit2.log")],
                cluster: Some(Cluster {
                    node: &format!("{}", n + 1),
                    address: Ipv4Addr::new(127, 0, 0, n + 1),
                    join: if n == 0 { &[] } else { &first },
                    certificate: &certificate,
                    key: &file,
                }),
            };
            std::fs::write(own.join("bao.hcl"), text.text()).unwrap();
            w.bao.push(start(&own));
            let bao = Bao::new(own.join("bao.sock"));
            if n == 0 {
                wait_for(&bao, &[Health::NotInitialized], 20).await.unwrap();
                let birth = initialize(&bao).await.unwrap();
                wait_for(&bao, &[Health::Active], 30).await.unwrap();
                configure(&bao, &birth, &key.public_pem(), "laptop", false).await.unwrap();
                // What only a person with a root token can do: 90 is deleted, 91 destroyed.
                let root = Hidden::new(birth.root_token.as_bytes().to_vec());
                let call = async |method: &str, path: String, body: serde_json::Value| {
                    let a = bao.json(method, &path, Some(&root), &body).await.unwrap();
                    assert!(a.ok(), "{path}: {}", a.complaint());
                };
                let at = |n| format!("{}/{}/{n}", id(1), id(2));
                for n in [90, 91] {
                    let one = serde_json::json!({"options": {"cas": 0}, "data": {"password": "b2xk"}});
                    call("POST", format!("secrets/data/{}", at(n)), one).await;
                }
                call("DELETE", format!("secrets/data/{}", at(90)), serde_json::Value::Null).await;
                let one = serde_json::json!({"versions": [1]});
                call("POST", format!("secrets/destroy/{}", at(91)), one).await;
                revoke_root(&bao, &birth).await.unwrap();
            } else {
                wait_for(&bao, &[Health::Standby], 60).await.unwrap();
            }
            let front = Arc::new(Front::default());
            let door = UnixListener::bind(own.join("front.sock")).unwrap();
            let (f, to) = (front.clone(), own.join("bao.sock"));
            tokio::spawn(async move {
                while let Ok((c, _)) = door.accept().await {
                    let (f, to) = (f.clone(), to.clone());
                    tokio::spawn(async move { f.one(c, &to).await });
                }
            });
            w.front.push(front);
            let all =
                Placements { uses: (0..100).map(|n| (id(9), version(n))).collect(), ..Placements::default() };
            std::fs::write(own.join("placements.cbor"), wire::encode(&all).unwrap()).unwrap();
            w.c.push(Arc::new(Courier {
                token_keys: Default::default(),
                installation: "laptop".into(),
                file: Says::Production,
                bao: Bao::new(own.join("front.sock")),
                session: Session::new(LoginKey::load(&dir.join("login.key")).unwrap()),
                audit: Audit::open(&own.join("audit.log"), 1 << 20).unwrap(),
                placements: own.join("placements.cbor"),
                nodes: own.join("nodes"),
            }));
        }
        // A login needs what the first member has written.
        for c in &w.c {
            let mut last = c.answer(Caller::Core, 501, Request::Health).await;
            for _ in 0..50 {
                if last.is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
                last = c.answer(Caller::Core, 501, Request::Health).await;
            }
            last.unwrap();
        }
        Some(w)
    }
    async fn core(&self, member: usize, q: Request) -> Result<Reply, Fault> {
        self.c[member].answer(Caller::Core, 501, q).await
    }
    /// The value, which must be the same at all of these members.
    async fn value(&self, members: &[usize], n: u64) -> Vec<u8> {
        let mut all = vec![];
        for m in members {
            let q = Request::Use { what: version(n), for_object: id(9) };
            all.push(values(self.c[*m].answer(Caller::Engine, 502, q).await)[0].1.reveal().to_vec());
        }
        assert!(all.iter().all(|v| *v == all[0]), "version {n} is not the same everywhere");
        all.remove(0)
    }
}
fn public(r: Result<Reply, Fault>) -> Result<String, Fault> {
    r.map(|r| format!("{r:?}"))
}

/// Three real OpenBao. The core may lead where OpenBao is only a standby, for instance after an upgrade.
#[tokio::test(flavor = "multi_thread")]
async fn a_standby_makes_what_is_new_and_replaces_nothing() {
    let Some(mut w) = Three::new("three").await else { return };
    let all = [0, 1, 2];
    let generate =
        |n| Request::Generate { what: version(n), keys: vec![("password".into(), Recipe::Password(40))] };
    let pair = |n| Request::KeyPair { what: version(n), purpose: KeyUse::Certificate };
    let exists = |n| Request::Exists { what: version(n) };

    // Three answers: yes, no from the active one only, and "not sure".
    assert_eq!(code(w.core(1, exists(1)).await), "NotSure");
    assert!(matches!(w.core(0, exists(1)).await, Ok(Reply::Exists(false))));
    w.core(1, generate(1)).await.unwrap();
    let one = w.value(&all, 1).await;
    assert_eq!(one.len(), 40);
    for m in all {
        assert!(matches!(w.core(m, exists(1)).await, Ok(Reply::Exists(true))));
    }
    let key = public(w.core(2, pair(2)).await).unwrap();
    for m in all {
        assert_eq!(public(w.core(m, pair(2)).await).unwrap(), key);
    }

    // It is there, and this standby does not know it yet: refused, and the value that is there counts.
    w.front[2].late.store(1, Ordering::SeqCst);
    w.core(2, generate(1)).await.unwrap();
    assert_eq!(w.value(&all, 1).await, one);
    w.front[2].late.store(1, Ordering::SeqCst);
    assert_eq!(public(w.core(2, pair(2)).await).unwrap(), key);
    // It stays late for longer than anybody waits. Nothing is made up.
    w.front[2].late.store(1000, Ordering::SeqCst);
    assert_eq!(code(w.core(2, pair(2)).await), "NotSure");
    assert_eq!(code(w.core(2, generate(1)).await), "NotSure");
    w.front[2].late.store(0, Ordering::SeqCst);
    assert_eq!(w.value(&all, 1).await, one);
    // What was deleted or destroyed is never made again.
    for n in [90, 91] {
        for late in [0, 1] {
            w.front[1].late.store(late, Ordering::SeqCst);
            assert_eq!(code(w.core(1, generate(n)).await), "NotAllowed", "{n}, late {late}");
            assert_eq!(w.front[1].late.load(Ordering::SeqCst), 0);
        }
    }

    // Many at once through all three, and the standbys are late.
    for n in 10..20 {
        let mut many = tokio::task::JoinSet::new();
        for m in [0, 1, 2, 1, 2, 0] {
            w.front[m].late.store(2, Ordering::SeqCst);
            let (c, q) = (w.c[m].clone(), pair(n));
            many.spawn(async move { public(c.answer(Caller::Core, 501, q).await) });
        }
        let got: Vec<String> = many.join_all().await.into_iter().map(Result::unwrap).collect();
        assert!(got.iter().all(|g| *g == got[0]), "version {n}: {got:?}");
    }
    w.front.iter().for_each(|f| f.late.store(0, Ordering::SeqCst));

    // It is written, and nobody hears of it.
    for (n, late) in [(30, 0), (31, 1)] {
        w.front[1].lost.store(1, Ordering::SeqCst);
        assert_eq!(code(w.core(1, generate(n)).await), "OpenBaoDown");
        let there = w.value(&[0], n).await;
        w.front[1].late.store(late, Ordering::SeqCst);
        w.core(1, generate(n)).await.unwrap();
        assert_eq!(w.value(&all, n).await, there);
    }

    // The other questions that a standby gets.
    let authority = public(w.core(0, Request::Authority).await).unwrap();
    assert_eq!(public(w.core(1, Request::Authority).await).unwrap(), authority);
    w.core(1, Request::NewTokenKey).await.unwrap();

    // A new member votes only after some seconds. Before that nobody could take over.
    let login = LoginKey::load(&w.dir.join("login.key")).unwrap();
    let bao = Bao::new(w.dir.join("0/bao.sock"));
    let members = login.log_in(&bao, "members").await.unwrap();
    let mut votes = 0;
    for _ in 0..300 {
        let a =
            bao.json("GET", "sys/storage/raft/configuration", Some(&members), &serde_json::Value::Null).await;
        let a: serde_json::Value = a.unwrap().read().unwrap();
        let all = a["data"]["config"]["servers"].as_array().unwrap().clone();
        votes = all.iter().filter(|s| s["voter"] == true).count();
        if votes == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(votes, 3);

    // The active one dies while the others make versions.
    let mut many = tokio::task::JoinSet::new();
    for m in [1, 2] {
        let c = w.c[m].clone();
        many.spawn(async move {
            let (mut got, mut failed) = (vec![], 0);
            for n in 100..250 {
                tokio::time::sleep(Duration::from_millis(20)).await;
                let until = std::time::Instant::now() + Duration::from_secs(90);
                loop {
                    match public(c.answer(Caller::Core, 501, pair(n)).await) {
                        Ok(k) => break got.push(k),
                        Err(e) => assert!(std::time::Instant::now() < until, "version {n}: {e:?}"),
                    }
                    failed += 1;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
            (got, failed)
        });
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    w.bao[0].kill().unwrap();
    w.bao[0].wait().unwrap();
    let got = many.join_all().await;
    println!("tries that failed while another one took over: {} and {}", got[0].1, got[1].1);
    assert!(got[0].1 + got[1].1 > 0, "it took over before anybody asked, so this shows nothing");
    assert_eq!(got[0].0, got[1].0);
    assert_eq!(w.value(&[1, 2], 1).await, one);
    w.bao[0] = start(&w.dir.join("0"));
    wait_for(&Bao::new(w.dir.join("0/bao.sock")), &[Health::Standby], 60).await.unwrap();
    // Just back, it may still be late and not reach the active one. Then it says so, and never gives another key.
    let end = std::time::Instant::now() + Duration::from_secs(60);
    for (n, key) in (100..250).zip(&got[0].0) {
        let back = loop {
            match public(w.core(0, pair(n)).await) {
                Ok(k) => break k,
                Err(e) => assert!(std::time::Instant::now() < end, "version {n}: {e:?}"),
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        assert_eq!(back, *key, "version {n}");
    }
}
