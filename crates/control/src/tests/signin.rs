//! Signing in: who gets in, as whom, for how long, and what a sign-in never opens.
use super::{Core, cluster::World4, paused};
use crate::{
    signin::{COMPUTER, Outward, PersonRow, SessionRow, by_key, unwrap},
    world::sleep_ms,
};
use kermanich_github::provider::{Key, Provider as There};
use kermanich_proto::{
    BoxFuture, Fault,
    client::{Reply as Said, Request},
    cluster::{ClusterReply, ClusterRequest, Role},
    secrets::Hidden,
    signin::{PeopleView, PersonChange, Provider, Reply, Request as Ask, Word},
    tls::SecretKey,
};
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex, atomic::Ordering::Relaxed};
use tokio::sync::mpsc;

const ISSUER: &str = "https://id.example.com";
const CONSOLE: &str = "https://console.example.com";
const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;

/// The provider, as the core reaches it.
#[derive(Default)]
pub struct Outside {
    pub there: Mutex<Option<Arc<There>>>,
    pub world: Mutex<Option<crate::world::World>>,
}
impl Outward for Outside {
    fn call<'a>(
        &'a self,
        _: &'a str,
        url: &'a str,
        headers: Vec<(&'static str, Hidden)>,
        body: Hidden,
    ) -> BoxFuture<'a, Result<(u16, Vec<u8>), String>> {
        let there = self.there.lock().unwrap().clone();
        let now = self.world.lock().unwrap().as_ref().map_or(0, |w| w.now() / 1000);
        let text = |h: &Hidden| String::from_utf8(h.reveal().to_vec()).unwrap();
        let login = headers.iter().find(|h| h.0 == "authorization").map(|h| text(&h.1)).unwrap_or_default();
        Box::pin(async move {
            let there = there.ok_or("cannot be reached")?;
            let a = there.answer(now, url, &login, &text(&body));
            Ok((a.status, a.body))
        })
    }
}

fn provider() -> Provider {
    Provider {
        issuer: ISSUER.into(),
        client: "us".into(),
        secret: ("/x".into(), "Secret/signin".into(), "client".into()),
        groups: None,
        require: vec![],
        console: CONSOLE.into(),
        session_ms: 4 * HOUR,
    }
}
async fn cluster(c: &Core, who: &str, q: ClusterRequest) -> Result<ClusterReply, Fault> {
    let (tx, _rx) = mpsc::channel(16);
    match c.api.answer(who, Request::Cluster(q), &tx).await? {
        Said::Cluster(r) => Ok(r),
        x => panic!("{x:?}"),
    }
}
async fn people(c: &Core, who: &str, q: ClusterRequest) -> Result<PeopleView, Fault> {
    match cluster(c, who, q).await? {
        ClusterReply::People(p) => Ok(*p),
        x => panic!("{x:?}"),
    }
}
async fn change(c: &Core, name: &str, change: PersonChange) -> Result<PeopleView, Fault> {
    people(c, "root", ClusterRequest::ChangePerson { name: name.into(), change }).await
}
async fn grant(c: &Core, person: &str, role: Role) {
    let q = ClusterRequest::Grant { person: person.into(), namespace: "/".into(), role };
    cluster(c, "root", q).await.unwrap();
}
async fn ask(c: &Core, who: &str, q: Ask) -> Result<Reply, Fault> {
    let (tx, _rx) = mpsc::channel(16);
    match c.api.answer(who, Request::SignIn(q), &tx).await? {
        Said::SignIn(r) => Ok(r),
        x => panic!("{x:?}"),
    }
}
/// The core, its secret, and a provider with this person at the browser.
async fn begin(p: Provider) -> (World4, Arc<There>) {
    let w = World4::new(1, 1).await;
    w.apply("---\nkind: Secret\nname: signin\nspec: {source: {import: {keys: [client]}}}\n").await;
    let word = "made for this test: a&b=c";
    let keys = vec![("client".to_owned(), Hidden::new(word.as_bytes().to_vec()))];
    let id = w.object("Secret/signin").id;
    w.m.courier.used.lock().unwrap().insert(id, keys.clone());
    let q = Request::SetSecret { namespace: "/x".into(), name: "signin".into(), keys };
    w.core().ask(q).await.unwrap();
    sleep_ms(5_000).await;
    let there = Arc::new(There::new(ISSUER, "us", word, &format!("{CONSOLE}/signin")));
    there.s.lock().unwrap().person = json!({"sub": "42", "email": "ann@example.com", "email_verified": true});
    *w.m.provider.there.lock().unwrap() = Some(there.clone());
    *w.m.provider.world.lock().unwrap() = Some(w.core().db.world.clone());
    people(w.core(), "root", ClusterRequest::SetProvider(Some(Box::new(p)))).await.unwrap();
    (w, there)
}
/// The browser: the page of the provider, and back.
struct Browser {
    word: String,
    state: String,
    code: String,
}
async fn there(c: &Core, p: &There) -> Result<Browser, Fault> {
    let word = SecretKey::fresh().public().hex();
    let proof = Sha256::digest(word.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    let Reply::Go { address } = ask(c, "kermanich-ui", Ask::Begin { proof }).await? else { panic!() };
    let a = p.answer(0, &address, "", "");
    if a.status == 503 {
        return Err(Fault::new("Provider", "it is down"));
    }
    assert_eq!(a.status, 302, "{address}");
    let to = a.to.unwrap();
    let field = |k: &str| {
        let q = to.strip_prefix(&format!("{CONSOLE}/signin?")).unwrap().split('&');
        q.filter_map(|f| f.split_once('=')).find(|f| f.0 == k).unwrap().1.to_owned()
    };
    Ok(Browser { word, state: field("state"), code: field("code") })
}
impl Browser {
    async fn back(&self, c: &Core) -> Result<Reply, Fault> {
        let (code, proof) = (Word(self.code.clone()), Word(self.word.clone()));
        let q = Ask::Finish { state: self.state.clone(), code, proof, issuer: Some(ISSUER.into()) };
        ask(c, "kermanich-ui", q).await
    }
}
async fn sign_in(c: &Core, p: &There) -> Result<Reply, Fault> {
    there(c, p).await?.back(c).await
}
async fn session(c: &Core, p: &There) -> Word {
    match sign_in(c, p).await {
        Ok(Reply::In { session, .. }) => session,
        x => panic!("{x:?}"),
    }
}
/// What the console asks for somebody who is signed in.
async fn as_session(c: &Core, w: &Word, q: Request) -> Result<Said, Fault> {
    let (tx, _rx) = mpsc::channel(16);
    let q = Request::AsSignedIn { session: w.clone(), request: Box::new(q) };
    c.api.answer("kermanich-ui", q, &tx).await
}
async fn code_of(c: &Core, p: &There) -> String {
    match sign_in(c, p).await {
        Ok(Reply::Unknown { code }) => code,
        x => panic!("{x:?}"),
    }
}
fn fault<T: std::fmt::Debug>(r: Result<T, Fault>) -> String {
    r.unwrap_err().code
}

#[test]
fn an_owner_says_who_somebody_is() {
    paused(async {
        let (w, p) = begin(provider()).await;
        let c = w.core();
        // Known to the provider, and nobody here. There are no roles yet, and that opens nothing.
        let code = code_of(c, &p).await;
        assert!(
            c.db.view().rows::<PersonRow>("").is_empty() && c.db.view().rows::<SessionRow>("").is_empty()
        );
        let v = people(c, "root", ClusterRequest::People).await.unwrap();
        assert_eq!((v.waiting.len(), v.waiting[0].label.as_str(), v.wrong), (1, "ann@example.com", None));
        for name in ["root", "administrator", "kermanich-ui", "core", "group:x", "a b", "", "a (sso)"] {
            assert_eq!(fault(change(c, name, PersonChange::Accept { code: code.clone() }).await), "BadName");
        }
        assert_eq!(
            fault(change(c, "ann", PersonChange::Accept { code: "BBBB-BBBB".into() }).await),
            "BadCode"
        );
        // Small letters, without the line.
        let typed = code.to_lowercase().replace('-', "");
        change(c, "ann", PersonChange::Accept { code: typed }).await.unwrap();
        assert_eq!(fault(change(c, "bob", PersonChange::Accept { code }).await), "BadCode");
        assert_eq!(fault(sign_in(c, &p).await), "NoRole");
        assert!(c.db.view().rows::<SessionRow>("").is_empty());

        grant(c, "ann", Role::Viewer).await;
        let s = session(c, &p).await;
        assert!(matches!(as_session(c, &s, Request::Status).await, Ok(Said::Status(_))));
        let more = as_session(c, &s, Request::Cluster(ClusterRequest::TestAlerts)).await;
        assert_eq!(fault(more), "NotAllowed", "a viewer only looks");
        let log = c.db.view().audit();
        assert!(log.iter().any(|a| a.what == "signed in"), "{log:?}");

        // Somebody else with the same address and the same name is somebody else.
        p.s.lock().unwrap().person["sub"] = "43".into();
        let other = code_of(c, &p).await;
        assert_eq!(fault(change(c, "ann", PersonChange::Accept { code: other }).await), "NameTaken");
        // And the same one with another address is the same.
        p.s.lock().unwrap().person = json!({"sub": "42", "email": "new@example.com"});
        session(c, &p).await;
        let v = people(c, "root", ClusterRequest::People).await.unwrap();
        assert_eq!(v.people[0].label, "new@example.com (not confirmed by the provider)");
        assert_eq!((v.people[0].sessions, v.people[0].name.as_str()), (2, "ann"));
    });
}

/// Ann is known and an owner.
async fn ann() -> (World4, Arc<There>) {
    let (w, p) = begin(provider()).await;
    let code = code_of(w.core(), &p).await;
    change(w.core(), "ann", PersonChange::Accept { code }).await.unwrap();
    grant(w.core(), "ann", Role::Owner).await;
    (w, p)
}

#[test]
fn an_answer_is_good_once_and_only_for_the_browser_that_asked() {
    paused(async {
        let (w, p) = ann().await;
        let c = w.core();
        let b = there(c, &p).await.unwrap();
        b.back(c).await.unwrap();
        assert_eq!(fault(b.back(c).await), "SignInEnded", "twice");
        // Somebody sends the address with their own answer to another person.
        let stolen = Browser { word: "mine".into(), ..there(c, &p).await.unwrap() };
        assert_eq!(fault(stolen.back(c).await), "SignInEnded");
        let odd = Browser { state: "made up".into(), ..there(c, &p).await.unwrap() };
        assert_eq!(fault(odd.back(c).await), "SignInEnded");
        // A code that was made for another sign-in does not fit to our verifier.
        let (a, b) = (there(c, &p).await.unwrap(), there(c, &p).await.unwrap());
        assert_eq!(fault(Browser { code: a.code, ..b }.back(c).await), "Provider");
        // Too late.
        let b = there(c, &p).await.unwrap();
        sleep_ms(11 * MINUTE).await;
        assert_eq!(fault(b.back(c).await), "SignInEnded");
        // An answer of another provider, by RFC 9207.
        let b = there(c, &p).await.unwrap();
        let q = Ask::Finish {
            state: b.state.clone(),
            code: Word(b.code.clone()),
            proof: Word(b.word.clone()),
            issuer: Some("https://evil.example".into()),
        };
        assert_eq!(fault(ask(c, "kermanich-ui", q).await), "Provider");
        // Only the console asks.
        for who in ["root", "ann", COMPUTER, "ann (sso)"] {
            assert_eq!(fault(ask(c, who, Ask::Offer).await), "NotAllowed", "{who}");
        }
    });
}

#[test]
fn a_wrong_token_lets_nobody_in() {
    paused(async {
        let (w, p) = ann().await;
        let c = w.core();
        for (over, says) in [
            (json!({"iss": "https://evil.example"}), "another issuer"),
            (json!({"aud": "them"}), "another client"),
            (json!({"nonce": "x"}), "another sign-in"),
            (json!({"exp": 1}), "too old"),
        ] {
            p.s.lock().unwrap().over = over;
            let f = sign_in(c, &p).await.unwrap_err();
            assert!(f.text.contains(says), "{f:?}");
        }
        p.s.lock().unwrap().over = json!({});
        // New keys are read when they are needed, but strangers cannot make us ask for them all the time.
        sleep_ms(MINUTE).await;
        (p.s.lock().unwrap().key, p.s.lock().unwrap().kid) = (Key::curve(), "two".into());
        session(c, &p).await;
        (p.s.lock().unwrap().key, p.s.lock().unwrap().asked) = (Key::curve(), vec![]);
        for _ in 0..3 {
            assert!(sign_in(c, &p).await.is_err());
        }
        assert!(!p.s.lock().unwrap().asked.iter().any(|a| a == "/keys"));
        sleep_ms(11_000).await;
        session(c, &p).await;
    });
}

#[test]
fn a_sign_in_ends_when_somebody_says_so() {
    paused(async {
        let (w, p) = ann().await;
        let c = w.core();
        let gone = async |s: &Word| {
            let (q, only) =
                (Ask::Ended { sessions: vec![s.clone()] }, as_session(c, s, Request::Status).await);
            let Reply::Ended(l) = ask(c, "kermanich-ui", q).await.unwrap() else { panic!() };
            assert_eq!(l.is_empty(), only.is_ok());
            only.is_err_and(|f| f.code == "SignedOut")
        };
        let (a, b) = (session(c, &p).await, session(c, &p).await);
        ask(c, "kermanich-ui", Ask::End { session: a.clone() }).await.unwrap();
        assert!(gone(&a).await && !gone(&b).await, "only the one that signs out");
        change(c, "ann", PersonChange::Block).await.unwrap();
        assert!(gone(&b).await);
        assert_eq!(fault(sign_in(c, &p).await), "Blocked");
        change(c, "ann", PersonChange::Unblock).await.unwrap();
        assert!(gone(&b).await, "an old one does not come back");

        let s = session(c, &p).await;
        assert_eq!(fault(change(c, "ann", PersonChange::Remove).await), "InUse");
        let q = ClusterRequest::Ungrant { person: "ann".into(), namespace: "/".into() };
        cluster(c, "root", q).await.unwrap();
        assert!(gone(&s).await, "without any role there is nothing to look at");
        change(c, "ann", PersonChange::Remove).await.unwrap();
        let code = code_of(c, &p).await;
        change(c, "ann", PersonChange::Accept { code }).await.unwrap();
        grant(c, "ann", Role::Viewer).await;

        // By itself, and also when the provider is down or another one.
        let s = session(c, &p).await;
        p.s.lock().unwrap().down = true;
        sleep_ms(2 * HOUR).await;
        assert!(!gone(&s).await);
        assert_eq!(fault(sign_in(c, &p).await), "Provider");
        // The core has not read the description yet, or it did long ago: it says so, and goes on.
        assert!(matches!(
            ask(c, "kermanich-ui", Ask::Begin { proof: "a".repeat(64) }).await,
            Ok(Reply::Go { .. })
        ));
        let before = w.m.commits.load(Relaxed);
        sleep_ms(HOUR).await;
        assert_eq!(w.m.commits.load(Relaxed), before, "a quiet hour writes nothing");
        sleep_ms(HOUR + MINUTE).await;
        assert!(gone(&s).await);
        p.s.lock().unwrap().down = false;
        let s = session(c, &p).await;
        assert_eq!(c.db.view().rows::<SessionRow>("").len(), 1, "old ones are swept out");
        people(c, "root", ClusterRequest::SetProvider(None)).await.unwrap();
        assert!(gone(&s).await);
        assert_eq!(fault(sign_in(c, &p).await), "NoProvider");
    });
}

#[test]
fn a_sign_in_never_approves_a_deletion_and_opens_no_other_door() {
    paused(async {
        let (w, p) = ann().await;
        let c = w.core();
        let s = session(c, &p).await;
        // An owner of everything, and still not these.
        let key = SecretKey::fresh().public();
        for q in [
            ClusterRequest::AddKey { person: "ann".into(), key },
            ClusterRequest::SetProvider(None),
            ClusterRequest::AddNode { name: "n9".into(), labels: Default::default() },
            ClusterRequest::AddMember { name: "m9".into() },
        ] {
            let f = as_session(c, &s, Request::Cluster(q.clone())).await.unwrap_err();
            assert!(f.code == "NotAllowed" && f.text.contains("sign-in"), "{q:?}: {f:?}");
        }
        assert!(as_session(c, &s, Request::Cluster(ClusterRequest::People)).await.is_ok());
        // Nobody wraps one name into another one.
        let v = c.db.view();
        let now = c.db.world.now();
        let inside = [
            Request::As { person: "root".into(), request: Box::new(Request::Status) },
            Request::AsSignedIn { session: s.clone(), request: Box::new(Request::Status) },
            Request::SignIn(Ask::Offer),
        ];
        for q in inside {
            let q = Request::AsSignedIn { session: s.clone(), request: Box::new(q) };
            assert_eq!(fault(unwrap(&v, now, "kermanich-ui", q)), "NotAllowed");
        }
        let q = Request::AsSignedIn { session: s.clone(), request: Box::new(Request::Status) };
        assert_eq!(fault(unwrap(&v, now, "root", q.clone())), "NotAllowed");
        assert_eq!(unwrap(&v, now, "kermanich-ui", q).unwrap().0, "ann (sso)");
        // The words in the store open nothing.
        let row = v.rows::<SessionRow>("").remove(0);
        assert_ne!(row.key, s.0);
        assert!(as_session(c, &Word(row.key), Request::Status).await.is_err());
        // The first role ends a rule for everybody, and a sign-in cannot bring that rule back.
        let q = ClusterRequest::Ungrant { person: "ann".into(), namespace: "/".into() };
        assert_eq!(fault(as_session(c, &s, Request::Cluster(q)).await), "NotAllowed");
    });
}

#[test]
fn groups_have_roles() {
    paused(async {
        let (w, p) = begin(Provider { groups: Some("groups".into()), ..provider() }).await;
        let c = w.core();
        p.s.lock().unwrap().person =
            json!({"sub": "7", "preferred_username": "Bob Ross", "groups": ["ops", "tea"]});
        code_of(c, &p).await;
        grant(c, "group:ops", Role::Operator).await;
        let Reply::In { session: s, person, groups, .. } = sign_in(c, &p).await.unwrap() else { panic!() };
        assert!(person.starts_with("bobross-") && person.len() == 20, "{person}");
        assert_eq!(groups, ["ops", "tea"]);
        let drain = ClusterRequest::QuietAlerts { alert: None, for_ms: 0, reason: String::new() };
        assert!(as_session(c, &s, Request::Cluster(drain.clone())).await.is_ok());
        // Another group with a part of the name is another group.
        grant(c, "group:te", Role::Owner).await;
        let q = Request::Cluster(ClusterRequest::AcceptNode { name: "x".into(), fingerprint: "y".into() });
        assert_eq!(fault(as_session(c, &s, q).await), "NotAllowed");
        // What the provider says at the next sign-in holds for all of them. No list means no group.
        p.s.lock().unwrap().person = json!({"sub": "7"});
        assert_eq!(fault(sign_in(c, &p).await), "NoRole");
        assert!(as_session(c, &s, Request::Cluster(drain)).await.is_err());
        // Blocked is blocked, whatever the group.
        change(c, &person, PersonChange::Block).await.unwrap();
        p.s.lock().unwrap().person = json!({"sub": "7", "groups": "ops"});
        assert_eq!(fault(sign_in(c, &p).await), "Blocked");
    });
}

#[test]
fn only_people_of_one_company() {
    paused(async {
        let require = vec![("hd".into(), "example.com".into()), ("email_verified".into(), "true".into())];
        let (w, p) = begin(Provider { require, ..provider() }).await;
        let c = w.core();
        assert_eq!(fault(sign_in(c, &p).await), "NotAllowed");
        p.s.lock().unwrap().person["hd"] = "example.com.evil.example".into();
        assert_eq!(fault(sign_in(c, &p).await), "NotAllowed");
        p.s.lock().unwrap().person["hd"] = "example.com".into();
        code_of(c, &p).await;
        p.s.lock().unwrap().person["email_verified"] = Json::Bool(false);
        assert_eq!(fault(sign_in(c, &p).await), "NotAllowed");
    });
}

#[test]
fn a_computer_comes_in_with_a_code() {
    paused(async {
        let (w, p) = ann().await;
        let c = w.core();
        let s = session(c, &p).await;
        sleep_ms(HOUR).await;
        let (key, other) = (SecretKey::fresh().public(), SecretKey::fresh().public());
        let knock = |key| ask(c, COMPUTER, Ask::Computer { key, name: "lap\u{1b}top <1>".into() });
        let Reply::Waits { code, address } = knock(key).await.unwrap() else { panic!() };
        assert_eq!(address, CONSOLE);
        assert_eq!(knock(key).await.unwrap(), Reply::Waits { code: code.clone(), address }, "the same again");
        let Reply::Waits { code: second, .. } = knock(other).await.unwrap() else { panic!() };
        assert_ne!(code, second);
        assert_eq!(by_key(&c.db.view(), &key, c.db.world.now()), None);

        let look = Ask::LookAt { session: s.clone(), code: code.to_lowercase() };
        let seen = ask(c, "kermanich-ui", look).await.unwrap();
        assert_eq!(seen, Reply::Computer { name: "laptop1".into(), fingerprint: key.fingerprint() });
        let no = Ask::Allow { session: Word("x".into()), code: code.clone() };
        assert_eq!(fault(ask(c, "kermanich-ui", no).await), "SignedOut");
        let allow = Ask::Allow { session: s.clone(), code };
        let Reply::Allowed { person, until } = ask(c, "kermanich-ui", allow.clone()).await.unwrap() else {
            panic!()
        };
        assert_eq!(fault(ask(c, "kermanich-ui", allow).await), "BadCode", "once");
        assert_eq!(knock(key).await.unwrap(), Reply::Allowed { person, until });
        let now = c.db.world.now();
        assert!(until < now + 3 * HOUR + MINUTE, "not longer than the sign-in that allowed it");
        assert_eq!(by_key(&c.db.view(), &key, now).as_deref(), Some("ann (sso)"));
        assert_eq!(by_key(&c.db.view(), &key, until), None);
        assert_eq!(by_key(&c.db.view(), &other, now), None);
        // The fingerprint of a computer is no word of the console.
        assert!(as_session(c, &Word(key.fingerprint()), Request::Status).await.is_err());

        // The console signs out, and the computer stays. Its owner signs it out, or an owner everything.
        ask(c, "kermanich-ui", Ask::End { session: s }).await.unwrap();
        assert!(by_key(&c.db.view(), &key, now).is_some());
        ask(c, COMPUTER, Ask::Leave { key }).await.unwrap();
        assert!(by_key(&c.db.view(), &key, now).is_none());
        let s = session(c, &p).await;
        ask(c, "kermanich-ui", Ask::Allow { session: s, code: second }).await.unwrap();
        assert!(by_key(&c.db.view(), &other, c.db.world.now()).is_some());
        change(c, "ann", PersonChange::Block).await.unwrap();
        assert!(by_key(&c.db.view(), &other, c.db.world.now()).is_none());
    });
}

/// A browser, a computer and a key of the same person.
#[test]
fn a_block_ends_everything_that_somebody_comes_with() {
    paused(async {
        let (w, p) = ann().await;
        let c = w.core();
        let (own, other) = (SecretKey::fresh().public(), SecretKey::fresh().public());
        c.links.nodes.set_cores(vec![kermanich_proto::node::CoreAt {
            address: "10.0.0.1:14610".parse().unwrap(),
            key: SecretKey::fresh().public(),
        }]);
        cluster(c, "root", ClusterRequest::AddKey { person: "ann".into(), key: own }).await.unwrap();
        let s = session(c, &p).await;
        let knock = Ask::Computer { key: other, name: "laptop".into() };
        let Reply::Waits { code, .. } = ask(c, COMPUTER, knock).await.unwrap() else { panic!() };
        ask(c, "kermanich-ui", Ask::Allow { session: s.clone(), code }).await.unwrap();
        let who = |key| crate::people::by_key(&c.db.view(), key, c.db.world.now());
        assert_eq!(who(&own).as_deref(), Some("ann (key)"));
        assert_eq!(who(&other).as_deref(), Some("ann (sso)"));

        let said = change(c, "ann", PersonChange::Block).await.unwrap().stopped.unwrap();
        assert_eq!((said.sessions, said.computers), (1, 1));
        assert_eq!(said.keys, [own.fingerprint()]);
        assert_eq!((who(&own), who(&other)), (None, None));
        assert_eq!(fault(as_session(c, &s, Request::Status).await), "SignedOut");
        assert_eq!(fault(sign_in(c, &p).await), "Blocked");
        // The key counts again, and the sign-ins from before do not.
        change(c, "ann", PersonChange::Unblock).await.unwrap();
        assert!(who(&own).is_some() && who(&other).is_none());
        session(c, &p).await;
    });
}
/// Somebody who had only a key is blocked. Nobody becomes that person through the provider meanwhile.
#[test]
fn a_blocked_name_is_given_to_nobody() {
    paused(async {
        let (w, p) = begin(provider()).await;
        let c = w.core();
        grant(c, "ann", Role::Owner).await;
        change(c, "ann", PersonChange::Block).await.unwrap();
        let code = code_of(c, &p).await;
        let accept = || change(c, "ann", PersonChange::Accept { code: code.clone() });
        assert_eq!(fault(accept().await), "Blocked");
        change(c, "ann", PersonChange::Unblock).await.unwrap();
        accept().await.unwrap();
        session(c, &p).await;
    });
}

#[test]
fn settings_that_cannot_work_are_refused() {
    paused(async {
        let (w, p) = begin(provider()).await;
        let c = w.core();
        let set = async |p: Provider| {
            people(c, "root", ClusterRequest::SetProvider(Some(Box::new(p)))).await.map(|_| ())
        };
        for p in [
            Provider { issuer: "id.example.com".into(), ..provider() },
            Provider { issuer: format!("{ISSUER}?a=b"), ..provider() },
            Provider { issuer: "http://id.example.com".into(), ..provider() },
            Provider { issuer: "http://localhost.evil.example".into(), ..provider() },
            Provider { console: "http://console.example.com".into(), ..provider() },
            Provider { console: "http://localhost.evil.example".into(), ..provider() },
            Provider { console: format!("{CONSOLE}/x"), ..provider() },
            Provider { client: "a b".into(), ..provider() },
            Provider { session_ms: 1000, ..provider() },
            Provider { session_ms: 30 * 24 * HOUR, ..provider() },
        ] {
            assert_eq!(fault(set(p.clone()).await), "BadRequest", "{p:?}");
        }
        let missing = Provider { secret: ("/x".into(), "Secret/none".into(), "client".into()), ..provider() };
        assert_eq!(fault(set(missing).await), "NotFound");
        let other = Provider { issuer: "https://other.example".into(), ..provider() };
        assert_eq!(fault(set(other).await), "Provider", "it calls itself something else");
        set(Provider { console: "http://localhost:7600/".into(), ..provider() }).await.unwrap();
        // Another key than the one in the secret.
        let wrong = Provider { secret: ("/x".into(), "Secret/signin".into(), "other".into()), ..provider() };
        set(wrong).await.unwrap();
        let f = async {
            let word = "w";
            let proof = Sha256::digest(word).iter().map(|b| format!("{b:02x}")).collect();
            let Reply::Go { address } = ask(c, "kermanich-ui", Ask::Begin { proof }).await.unwrap() else {
                panic!()
            };
            let to = p.answer(0, &address, "", "").to.unwrap();
            let at = |k: &str| to.split(['?', '&']).find_map(|f| f.strip_prefix(k)).unwrap().to_owned();
            let (state, code) = (at("state="), Word(at("code=")));
            ask(c, "kermanich-ui", Ask::Finish { state, code, proof: Word(word.into()), issuer: None }).await
        };
        let f = f.await.unwrap_err();
        assert!(f.code == "NoClientSecret" && !format!("{f:?}").contains("made for this test"), "{f:?}");
    });
}
