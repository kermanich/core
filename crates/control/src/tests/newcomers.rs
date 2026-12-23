//! Who gets the keys of an installation, and who does not: `spec4.md`, section 21.
use super::*;
use crate::{
    db::{Tx, View},
    link::Nodes,
    newcomers::{self, Stage},
    nodes::{self, TokenRow},
    world::sleep_ms,
};
use kermanich_proto::{
    cluster::{AskMember, ClusterRequest, JoinMember, Newcomer, node_code, token_hash},
    node::{Hello, JoinAnswer, JoinRequest},
    tls::SecretKey,
    version::Program,
};

const HOME: &str = "home";
struct Scene {
    db: Db,
    /// Of the member and of the node, both called m2.
    member: String,
    node: String,
}
impl Scene {
    async fn new() -> Scene {
        let db = Db::new(Arc::new(kermanich_store::MemoryStore::default()), World::simulated(7, 1));
        let mut s = Scene { db, member: String::new(), node: String::new() };
        (s.member, s.node) = s.tokens().await;
        s
    }
    async fn tokens(&self) -> (String, String) {
        let make = |member| {
            self.write(move |v, tx| nodes::token(v, tx, "m2", BTreeMap::new(), member, None).unwrap())
        };
        (make(true).await, make(false).await)
    }
    async fn write<R>(&self, f: impl FnOnce(&View, &mut Tx) -> R) -> R {
        let mut tx = self.db.tx("root");
        let r = f(&self.db.view(), &mut tx);
        self.db.commit(tx).await.unwrap();
        r
    }
    async fn ask(&self, is: &Newcomer, done: bool) -> Result<Stage, String> {
        let q = AskMember { secret: self.member.clone(), is: is.clone(), done };
        self.write(|v, tx| newcomers::ask(v, tx, &q)).await.map_err(|f| f.code)
    }
    async fn accept(&self, code: &str) -> Result<String, String> {
        self.write(|v, tx| newcomers::accept(v, tx, "ann", HOME, "m2", code, true)).await.map_err(|f| f.code)
    }
    async fn join(&self, is: &Newcomer, proven: bool, member: bool) -> Result<(), Fault> {
        let q = JoinMember {
            secret: self.member.clone(),
            id: 7,
            name: is.name.clone(),
            address: is.address.clone(),
            key: is.key,
            program: Program::default(),
            proof: vec![],
        };
        self.write(|v, tx| newcomers::join(v, tx, &q, HOME, proven, member)).await
    }
    async fn node(&self, key: &kermanich_proto::tls::PublicKey) -> JoinAnswer {
        let facts: Hello = serde_json::from_value(serde_json::json!({
            "node": Id::fresh(), "name": "m2", "boot": "b", "agent_version": "0", "protocol_min": 1,
            "protocol_max": 1, "platform": "linux/arm64", "kernel": "6.12", "cpu_milli": 1000,
            "memory_bytes": 1 << 30, "slots": 9, "address": "100.64.0.1"
        }))
        .unwrap();
        let q =
            JoinRequest { secret: self.node.clone(), name: "m2".into(), facts, routes: vec![], proof: None };
        self.write(|v, tx| nodes::join(v, tx, &q, key, HOME, &[])).await
    }
    fn code(&self, is: &Newcomer) -> String {
        is.code(HOME, &token_hash(&self.member))
    }
    fn said(&self, what: &str) -> usize {
        self.db.view().audit().iter().filter(|a| a.what == what).count()
    }
}
fn machine() -> Newcomer {
    let k = || SecretKey::fresh().public();
    Newcomer {
        name: "m2".into(),
        address: "192.0.2.12:14611".into(),
        key: k(),
        node: Some(k()),
        receiving: k().0.to_vec(),
        program: Program::default(),
    }
}
fn code_of(f: Result<(), Fault>) -> String {
    f.unwrap_err().code
}

#[test]
fn a_machine_that_runs_programs_becomes_a_member_as_the_same_one() {
    paused(async {
        let (mut s, is) = (Scene::new().await, machine());
        let mine = is.node.unwrap();
        assert!(matches!(s.node(&mine).await, JoinAnswer::Pending { .. }));
        let accept = |typed: String| {
            let q = ClusterRequest::AcceptNode { name: "m2".into(), fingerprint: typed };
            let (live, _wakes) = Nodes::new();
            let db = s.db.clone();
            async move { nodes::answer(&db, &live, "ann", q).await.map(drop).map_err(|f| f.code) }
        };
        // What the machine shows, and not what somebody else would show.
        let other = node_code("m2", &SecretKey::fresh().public());
        assert_eq!(accept(other).await.unwrap_err(), "WrongCode");
        assert_eq!(accept(String::new()).await.unwrap_err(), "WrongCode");
        assert_eq!(accept(node_code("m3", &mine)).await.unwrap_err(), "WrongCode");
        accept(node_code("m2", &mine).to_lowercase()).await.unwrap();
        accept(node_code("m2", &mine)).await.expect("the answer may have been lost");
        let JoinAnswer::Accepted(before) = s.node(&mine).await else { panic!() };

        // Now as a member. Another machine under its name does not get as far as a code.
        s.member = s.write(|v, tx| nodes::token(v, tx, "m2", BTreeMap::new(), true, None).unwrap()).await;
        assert_eq!(s.ask(&machine(), false).await.unwrap_err(), "BadToken");
        assert_eq!(s.ask(&is, false).await, Ok(Stage::Waits));
        s.accept(&s.code(&is)).await.unwrap();
        assert_eq!(s.ask(&is, false).await, Ok(Stage::Accepted));
        let JoinAnswer::Accepted(after) = s.node(&mine).await else { panic!() };
        assert_eq!(before.node, after.node);
    });
}
#[test]
fn a_machine_gets_in_with_one_code() {
    paused(async {
        let (s, is) = (Scene::new().await, machine());
        assert_eq!(s.ask(&is, false).await, Ok(Stage::Waits));
        assert_eq!(s.ask(&is, false).await, Ok(Stage::Waits), "asking again is the same request");
        assert_eq!(s.accept("0000-0000-0000-0000").await.unwrap_err(), "WrongCode");
        assert_eq!(s.accept("").await.unwrap_err(), "WrongCode");
        assert_eq!(s.ask(&is, false).await, Ok(Stage::Waits));
        s.accept(&s.code(&is).to_lowercase()).await.unwrap();
        s.accept(&s.code(&is)).await.expect("the answer may have been lost");
        assert_eq!(s.ask(&is, false).await, Ok(Stage::Accepted));
        // The same act has let it in as a node, and nobody else under that name.
        assert!(matches!(s.node(&SecretKey::fresh().public()).await, JoinAnswer::Refused { .. }));
        s.node(&is.node.unwrap()).await;
        assert!(matches!(s.node(&is.node.unwrap()).await, JoinAnswer::Accepted(_)));
        assert_eq!(s.ask(&is, true).await, Ok(Stage::Done));
        assert_eq!(s.ask(&is, true).await, Ok(Stage::Done));
        s.join(&is, true, false).await.unwrap();
        for what in [
            "a machine asks to be a member",
            "a member was accepted",
            "the keys of the installation were handed over",
            "the keys of the installation arrived",
        ] {
            assert_eq!(s.said(what), 1, "{what}");
        }
    });
}

#[test]
fn a_stolen_token_opens_nothing() {
    paused(async {
        // The thief is first.
        let (s, is, thief) = (Scene::new().await, machine(), machine());
        assert_eq!(s.ask(&thief, false).await, Ok(Stage::Waits));
        assert_eq!(s.accept(&s.code(&is)).await.unwrap_err(), "WrongCode", "the code of the real one");
        assert_eq!(s.ask(&is, false).await.unwrap_err(), "BadToken");
        // From now on it is good for neither, whatever anybody types.
        assert_eq!(s.ask(&thief, false).await.unwrap_err(), "BadToken");
        assert_eq!(s.accept(&s.code(&thief)).await.unwrap_err(), "NotFound");
        assert_eq!(s.said("a token was used twice"), 1);

        // The thief is second, before the code was typed.
        let (s, is, thief) = (Scene::new().await, machine(), machine());
        s.ask(&is, false).await.unwrap();
        assert_eq!(s.ask(&thief, false).await.unwrap_err(), "BadToken");
        assert_eq!(s.accept(&s.code(&is)).await.unwrap_err(), "NotFound");

        // Afterwards it changes nothing for the right one.
        let (s, is, thief) = (Scene::new().await, machine(), machine());
        s.ask(&is, false).await.unwrap();
        s.accept(&s.code(&is)).await.unwrap();
        assert_eq!(s.ask(&thief, false).await.unwrap_err(), "BadToken");
        assert_eq!(code_of(s.join(&thief, false, false).await), "BadToken");
        assert_eq!(code_of(s.join(&thief, true, false).await), "BadToken");
        assert_eq!(s.ask(&is, false).await, Ok(Stage::Accepted));
        assert_eq!(s.said("a token was used twice"), 1, "it cannot fill the log");

        // It also asks for no place in the store without the keys. That was enough once.
        let (s, thief) = (Scene::new().await, machine());
        let f = s.join(&thief, false, false).await.unwrap_err();
        assert_eq!(f.code, "NotAccepted");
        assert_eq!(code_of(s.join(&thief, false, false).await), "NotAccepted");
    });
}

/// Somebody in between who has the token replaces one key and leaves everything else as it was.
#[test]
fn each_key_is_part_of_the_code() {
    paused(async {
        let is = machine();
        let k = || SecretKey::fresh().public();
        for other in [
            Newcomer { key: k(), ..is.clone() },
            Newcomer { node: Some(k()), ..is.clone() },
            Newcomer { receiving: k().0.to_vec(), ..is.clone() },
            Newcomer { address: "192.0.2.66:14611".into(), ..is.clone() },
        ] {
            let s = Scene::new().await;
            s.ask(&other, false).await.unwrap();
            assert_eq!(s.accept(&s.code(&is)).await.unwrap_err(), "WrongCode");
            assert_eq!(s.ask(&is, false).await.unwrap_err(), "BadToken", "and it is noticed");
        }
        // A code from another token, seen on some screen, is no code here.
        let (s, before) = (Scene::new().await, Scene::new().await);
        s.ask(&is, false).await.unwrap();
        assert_eq!(s.accept(&before.code(&is)).await.unwrap_err(), "WrongCode");
    });
}

#[test]
fn a_token_ends() {
    paused(async {
        let (s, is) = (Scene::new().await, machine());
        s.ask(&is, false).await.unwrap();
        sleep_ms(16 * 60_000).await;
        assert_eq!(s.ask(&is, false).await.unwrap_err(), "BadToken");
        assert_eq!(s.accept(&s.code(&is)).await.unwrap_err(), "NotFound");

        // Accepted in the last minute: it has the time to start its programs, and not for ever.
        let (s, is) = (Scene::new().await, machine());
        s.ask(&is, false).await.unwrap();
        sleep_ms(14 * 60_000).await;
        s.accept(&s.code(&is)).await.unwrap();
        sleep_ms(5 * 60_000).await;
        assert_eq!(s.ask(&is, false).await, Ok(Stage::Accepted));
        s.ask(&is, true).await.unwrap();
        // The keys are given once.
        assert_eq!(s.ask(&is, false).await.unwrap_err(), "BadToken");
        s.join(&is, true, false).await.unwrap();
        sleep_ms(16 * 60_000).await;
        assert_eq!(code_of(s.join(&is, true, false).await), "BadToken");
        s.join(&is, true, true).await.expect("it is a member by now");
        // One that was taken out does not come back with what it knows: it still has the keys and the token.
        s.write(|v, tx| nodes::forget_member_tokens(v, tx, "m2", &is.key)).await;
        assert_eq!(code_of(s.join(&is, true, true).await), "BadToken");
        assert_eq!(s.db.view().rows::<TokenRow>("").iter().filter(|t| t.member).count(), 0);
    });
}

/// A new machine with the release before: it has the kit, and does not know that it has to show it.
#[test]
fn an_older_release_is_accepted_by_a_person() {
    paused(async {
        let (s, is) = (Scene::new().await, machine());
        let f = s.join(&is, false, false).await.unwrap_err();
        let old = Newcomer { node: None, receiving: vec![], ..is.clone() };
        assert!(f.fix.contains(&s.code(&old)), "it shows the code in its log");
        // It needs no keys, so nobody has to be root for it.
        let code = s.code(&old);
        s.write(|v, tx| newcomers::accept(v, tx, "ann", HOME, "m2", &code, false)).await.unwrap();
        s.join(&is, false, false).await.unwrap();
        assert_eq!(s.said("the keys of the installation were handed over"), 0);

        // With the kit and this release nobody has to be asked: the keys are the proof.
        let (s, is) = (Scene::new().await, machine());
        s.join(&is, true, false).await.unwrap();
        assert_eq!(code_of(s.join(&machine(), true, false).await), "BadToken");
        s.join(&is, true, false).await.expect("the other one did not harm it");
    });
}

#[test]
fn whoever_has_no_keys_to_give_accepts_nobody_who_needs_them() {
    paused(async {
        let (s, is) = (Scene::new().await, machine());
        s.ask(&is, false).await.unwrap();
        let code = s.code(&is);
        let r = s.write(|v, tx| newcomers::accept(v, tx, "ann", HOME, "m2", &code, false)).await;
        assert_eq!(r.unwrap_err().code, "NeedsKeys");
        assert_eq!(s.ask(&is, false).await, Ok(Stage::Waits));
    });
}
