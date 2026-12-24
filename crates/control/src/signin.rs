//! People who come from an OpenID Connect provider: signing in, who they are here, and how long.
//!
//! Prior art: the OIDC authenticator of the Kubernetes API server at `6554a3ac262b`
//! (`staging/src/k8s.io/apiserver/plugin/pkg/authenticator/token/oidc/oidc.go`: required claims, groups by a
//! claim) and go-oidc `6b5e2102c9c1` (`oidc/verify.go`, `oidc/jwks.go`: keys are read again when none fits).
//! The codes of a computer are those of RFC 8628, with this core in the place of the provider. Different:
//! - Kubernetes takes the token of the provider with every request, so nobody can end it early. Here the
//!   token is looked at once and thrown away. What counts then is a row in the store, and a request without
//!   its row is refused.
//! - Kubernetes makes the name of somebody from a claim, such as the e-mail address. Here a person is issuer
//!   and subject, and an owner says once what that person is called. A claim is only shown.
//! - The secret of the client never leaves the core.
use crate::{
    builtin::{Context, secret},
    db::{ApproverRow, Row, Tx, View, WriteError},
    people::{self, GrantRow, KeyRow, Rights},
    world::sleep_ms,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use kermanich_github::oidc::{self, Claims, Expected, Keys, No};
use kermanich_model::{Id, Value};
use kermanich_proto::{
    BoxFuture, Fault, client,
    cluster::{ClusterReply, ClusterRequest, Role},
    join::JoinToken,
    secrets::{self, Hidden, VersionRef},
    signin::{PeopleView, PersonChange, PersonView, Provider, Reply, Request, Stopped, WaitingView, Word},
    tls::PublicKey,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

/// Behind the name of a person who came this way, so that rights and the audit log tell them from a login.
pub const BY_PROVIDER: &str = " (sso)";
/// Who the console and a computer that is not known yet are, for the core.
const CONSOLE: &str = "kermanich-ui";
pub const COMPUTER: &str = "a new computer";
const MINUTE: u64 = 60_000;
/// How long a person may take at the provider, and to type the code of a computer.
const PATIENCE: u64 = 10 * MINUTE;
/// Somebody unknown waits this long for an owner.
const WAITS: u64 = 24 * 60 * MINUTE;
const SHORTEST: u64 = 5 * MINUTE;
const LONGEST: u64 = 7 * 24 * 60 * MINUTE;
/// The description and the keys of the provider are read again after this.
pub(crate) const OLD: u64 = 60 * MINUTE;
/// Unknown keys make us read them again, but not more often than this.
pub(crate) const APART: u64 = 10_000;
/// Things that strangers can make us remember.
const PENDING: usize = 5_000;
const WAITING: usize = 200;
const EACH: usize = 50;
const GROUPS: usize = 200;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderRow {
    #[serde(skip)]
    pub rev: u64,
    pub name: String,
    /// The courier gives the secret of the client to this.
    pub id: Id,
    pub is: Provider,
    pub by: String,
    pub since: u64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PersonRow {
    #[serde(skip)]
    pub rev: u64,
    pub name: String,
    pub issuer: String,
    pub subject: String,
    pub label: String,
    /// As the provider said at the last sign-in.
    pub groups: Vec<String>,
    pub blocked: bool,
    pub by: String,
    pub since: u64,
    pub last: u64,
}
/// One browser or one computer that is signed in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionRow {
    #[serde(skip)]
    pub rev: u64,
    /// Hash of the word that the console has, or the fingerprint of the key of a computer.
    pub key: String,
    pub person: String,
    /// The name of the computer.
    pub computer: Option<String>,
    pub since: u64,
    pub until: u64,
}
macro_rules! rows {
    ($($t:ty, $table:expr, $key:ident;)*) => {$(
        impl Row for $t {
            const TABLE: &'static str = $table;
            fn key(&self) -> String {
                self.$key.clone()
            }
            fn rev(&mut self) -> &mut u64 {
                &mut self.rev
            }
        }
    )*};
}
rows! {
    ProviderRow, "signin", name;
    PersonRow, "signin_people", name;
    SessionRow, "signin_sessions", key;
}
const THE_ONE: &str = "provider";

fn hash(t: &str) -> String {
    Sha256::digest(t.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}
/// 256 bits from the system.
fn word() -> String {
    PublicKey::hex(&kermanich_proto::tls::SecretKey::fresh().public())
}
/// Eight letters that nobody mixes up, as RFC 8628 has them: 20^8 codes.
fn code() -> String {
    const LETTERS: &[u8; 20] = b"BCDFGHJKLMNPQRSTVWXZ";
    let b = Sha256::digest(word().as_bytes());
    let mut c: String = b.iter().take(8).map(|b| LETTERS[usize::from(*b) % 20] as char).collect();
    c.insert(4, '-');
    c
}
/// People type it in small letters and without the line.
fn same_code(typed: &str) -> String {
    let mut c: String = typed.chars().filter(char::is_ascii_alphabetic).take(9).collect();
    c.make_ascii_uppercase();
    if c.len() == 8 {
        c.insert(4, '-');
    }
    c
}
fn plain(t: &str) -> Hidden {
    Hidden::new(t.as_bytes().to_vec())
}
pub(crate) fn crowded() -> Fault {
    Fault::new("Busy", "too many people sign in at once").fix("try again in a moment")
}
fn ended() -> Fault {
    Fault::new("SignedOut", "this sign-in has ended").fix("sign in again")
}
fn bad(why: &str) -> Fault {
    Fault::new("BadRequest", why)
}

/// The person of a row, if both still count.
fn holder(v: &View, s: &SessionRow, now: u64) -> Option<PersonRow> {
    let p = v.row::<PersonRow>(&s.person).filter(|p| !p.blocked && s.until > now)?;
    // Without a provider, or with another one, nobody is signed in.
    v.row::<ProviderRow>(THE_ONE).is_some_and(|r| r.is.issuer == p.issuer).then_some(p)
}
/// The name of somebody whose computer has proven this key.
pub fn by_key(v: &View, key: &PublicKey, now: u64) -> Option<String> {
    let s = v.row::<SessionRow>(&key.fingerprint()).filter(|s| s.computer.is_some())?;
    holder(v, &s, now).map(|p| p.name + BY_PROVIDER)
}
fn session(v: &View, w: &Word, now: u64) -> Option<(SessionRow, PersonRow)> {
    let s = v.row::<SessionRow>(&hash(&w.0)).filter(|s| s.computer.is_none())?;
    let p = holder(v, &s, now)?;
    Some((s, p))
}
/// The console shows one picture to everybody, so it is only for those who may see everything.
fn may_look(v: &View, name: &str) -> bool {
    Rights::of(v, &format!("{name}{BY_PROVIDER}")).may(Role::Viewer, "/")
}
/// The groups of somebody who came from the provider, for their roles.
pub fn groups(v: &View, name: &str) -> Vec<String> {
    v.row::<PersonRow>(name).filter(|p| !p.blocked).map(|p| p.groups).unwrap_or_default()
}
/// The console says for which sign-in it asks, and this says who that is. Everything else stays as it is.
pub fn unwrap(v: &View, now: u64, who: &str, q: client::Request) -> Result<(String, client::Request), Fault> {
    let client::Request::AsSignedIn { session: w, request } = q else { return Ok((who.into(), q)) };
    let inside = matches!(
        *request,
        client::Request::As { .. } | client::Request::AsSignedIn { .. } | client::Request::SignIn(_)
    );
    if who != CONSOLE || inside {
        return Err(Fault::new("NotAllowed", "only the web console asks for somebody else"));
    }
    match session(v, &w, now).filter(|(_, p)| may_look(v, &p.name)) {
        Some((_, p)) => Ok((p.name + BY_PROVIDER, *request)),
        None => Err(ended()),
    }
}
/// What a sign-in never opens, whatever the role: things that would let its person in without the provider,
/// or let them approve a deletion.
pub fn refused(q: &client::Request) -> bool {
    use ClusterRequest::{
        AcceptMember, AddKey, AddMember, AddNode, CiAllow, ReplaceKey, SetPower, SetProvider,
    };
    matches!(
        q,
        client::Request::AddApprover(_)
            | client::Request::Cluster(
                AddKey { .. }
                    | AddMember { .. }
                    | AcceptMember { .. }
                    | AddNode { .. }
                    | CiAllow(_)
                    | ReplaceKey { .. }
                    | SetPower { .. }
                    | SetProvider(_)
            )
    )
}
/// The object that may use the secret of the client, and which secret.
pub fn uses(v: &View) -> Option<(Id, VersionRef)> {
    let p = v.row::<ProviderRow>(THE_ONE)?;
    Some((p.id.clone(), client_secret(v, &p.is).ok()?))
}
fn client_secret(v: &View, p: &Provider) -> Result<VersionRef, String> {
    let (namespace, label, key) = &p.secret;
    let ns = v.namespace_at(namespace).ok_or_else(|| format!("there is no namespace {namespace}"))?;
    let s = v.named(&ns.id, label).ok_or_else(|| format!("there is no {label} in {namespace}"))?;
    match crate::courier::version(&s) {
        0 => Err(format!(
            "{label} has no value yet: kermanich secret set {label} --namespace {namespace} --key {key}"
        )),
        n => Ok(secret::what(&s, n)),
    }
}

/// How the core reaches the provider.
pub trait Outward: Send + Sync {
    fn call<'a>(
        &'a self,
        method: &'a str,
        url: &'a str,
        headers: Vec<(&'static str, Hidden)>,
        body: Hidden,
    ) -> BoxFuture<'a, Result<(u16, Vec<u8>), String>>;
}

struct Pending {
    state: String,
    proof: String,
    nonce: String,
    verifier: String,
    at: u64,
    /// The settings that it began with.
    of: u64,
}
struct Waiting {
    code: String,
    issuer: String,
    subject: String,
    label: String,
    groups: Vec<String>,
    at: u64,
}
struct Computer {
    code: String,
    key: PublicKey,
    name: String,
    at: u64,
}
/// Of the one that leads. Whoever was on the way when another one takes over begins again.
#[derive(Default)]
struct Memory {
    pending: VecDeque<Pending>,
    waiting: VecDeque<Waiting>,
    computers: VecDeque<Computer>,
    described: Option<(String, u64, oidc::Provider)>,
    keys: Option<(String, u64, Keys)>,
}
/// Makes room, the oldest first.
fn push<T>(l: &mut VecDeque<T>, most: usize, x: T) {
    while l.len() >= most {
        l.pop_front();
    }
    l.push_back(x);
}

pub struct SignIn {
    pub(crate) c: Context,
    pub(crate) out: Arc<dyn Outward>,
    m: Mutex<Memory>,
    /// Keys of those who sign tokens for jobs, by issuer.
    pub(crate) forges: Mutex<std::collections::BTreeMap<String, (u64, Keys)>>,
    /// People at the provider at once. Each costs a request to it.
    pub(crate) busy: tokio::sync::Semaphore,
    /// One change at a time, because a person is unique by name and by who they are at the provider.
    pub(crate) turn: tokio::sync::Mutex<()>,
}
pub(crate) type Told<T> = Result<T, Fault>;
fn outside(why: impl std::fmt::Display) -> Fault {
    Fault::new("Provider", format!("the sign-in provider: {why}"))
        .fix("whoever is root on a machine of the core comes in with `kermanich ui` meanwhile")
}

impl SignIn {
    pub fn new(c: Context, out: Arc<dyn Outward>) -> Arc<SignIn> {
        Arc::new(SignIn {
            c,
            out,
            m: Mutex::default(),
            forges: Mutex::default(),
            busy: tokio::sync::Semaphore::new(8),
            turn: tokio::sync::Mutex::default(),
        })
    }
    pub(crate) fn now(&self) -> u64 {
        self.c.db.world.now()
    }
    fn provider(&self, v: &View) -> Told<ProviderRow> {
        v.row::<ProviderRow>(THE_ONE).ok_or_else(|| {
            Fault::new("NoProvider", "this installation has no sign-in provider")
                .fix("kermanich ui, on the server")
        })
    }
    pub(crate) async fn change<T>(&self, who: &str, mut f: impl FnMut(&View, &mut Tx) -> Told<T>) -> Told<T> {
        let _mine = self.turn.lock().await;
        loop {
            let (v, mut tx) = (self.c.db.view(), self.c.db.tx(who));
            let r = f(&v, &mut tx)?;
            if tx.is_empty() {
                return Ok(r);
            }
            match self.c.db.commit(tx).await {
                Ok(_) => return Ok(r),
                Err(WriteError::Conflict(_)) => sleep_ms(5).await,
                Err(e) => return Err(e.into()),
            }
        }
    }

    pub async fn answer(&self, who: &str, q: Request) -> Told<Reply> {
        let computer = matches!(
            q,
            Request::Computer { .. } | Request::Leave { .. } | Request::Job { .. } | Request::Machine { .. }
        );
        if who != if computer { COMPUTER } else { CONSOLE } {
            return Err(Fault::new("NotAllowed", "only the web console signs people in"));
        }
        let (v, now) = (self.c.db.view(), self.now());
        match q {
            Request::Offer => {
                Ok(Reply::Offer(v.row::<ProviderRow>(THE_ONE).map(|p| (p.is.issuer, p.is.console))))
            }
            Request::Begin { proof } => self.begin(&v, proof).await,
            Request::Finish { state, code, proof, issuer } => {
                self.finish(&state, &code, &proof, issuer.as_deref()).await
            }
            Request::Ended { sessions } => {
                let over = |w: &Word| !session(&v, w, now).is_some_and(|(_, p)| may_look(&v, &p.name));
                let over = sessions.iter().enumerate().filter(|(_, w)| over(w)).map(|(n, _)| n);
                Ok(Reply::Ended(over.collect()))
            }
            Request::End { session: w } => self.end(&hash(&w.0), "signed out").await,
            Request::Leave { key } => self.end(&key.fingerprint(), "computer signed out").await,
            Request::LookAt { session: w, code } => {
                session(&v, &w, now).ok_or_else(ended)?;
                let (key, name) = self.computer(&code)?;
                Ok(Reply::Computer { name, fingerprint: key.fingerprint() })
            }
            Request::Allow { session: w, code } => self.allow(&w, &code).await,
            Request::Computer { key, name } => self.knock(&v, key, &name),
            Request::Machine { key, node } => {
                let by_id = || crate::nodes::machines(&v).into_iter().find(|m| m.node == node);
                let node = crate::nodes::by_key(&v, &key).or_else(by_id).map(|m| format!("node {}", m.name));
                let member = || self.c.nodes.cores().iter().any(|c| c.key == key);
                Ok(Reply::Machine { known: node.or_else(|| member().then(|| "member".into())) })
            }
            Request::Job { key, rule, token } => self.job(&key, &rule, &token).await,
        }
    }

    // The provider

    pub(crate) async fn read(&self, url: &str) -> Told<Vec<u8>> {
        match self
            .out
            .call("GET", url, vec![("accept", plain("application/json"))], Hidden::new(vec![]))
            .await
        {
            Ok((200, b)) => Ok(b),
            Ok((n, _)) => Err(outside(format!("answers {n}"))),
            Err(e) => Err(outside(e)),
        }
    }
    async fn described(&self, issuer: &str) -> Told<oidc::Provider> {
        let now = self.now();
        let kept = self.m.lock().unwrap().described.clone();
        let kept = kept.filter(|(i, ..)| i == issuer);
        if let Some((_, at, p)) = &kept
            && at + OLD > now
        {
            return Ok(p.clone());
        }
        let fresh = match self.read(&oidc::description_of(issuer)).await {
            Ok(b) => oidc::describe(issuer, &b).map_err(outside)?,
            // It rarely changes, and an old one is better than nobody signing in.
            Err(f) => return kept.map(|k| k.2).ok_or(f),
        };
        self.m.lock().unwrap().described = Some((issuer.into(), now, fresh.clone()));
        Ok(fresh)
    }
    /// `newer`: those that we have did not fit.
    async fn keys(&self, issuer: &str, p: &oidc::Provider, newer: bool) -> Told<Keys> {
        let now = self.now();
        let kept = self.m.lock().unwrap().keys.clone().filter(|(i, ..)| i == issuer);
        if let Some((_, at, k)) = kept
            && at + if newer { APART } else { OLD } > now
        {
            return Ok(k);
        }
        let k = oidc::keys(&self.read(&p.keys).await?).map_err(outside)?;
        self.m.lock().unwrap().keys = Some((issuer.into(), now, k.clone()));
        Ok(k)
    }

    async fn begin(&self, v: &View, proof: String) -> Told<Reply> {
        if proof.len() != 64 || !proof.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad("`proof` is a SHA-256"));
        }
        let row = self.provider(v)?;
        let p = {
            // A provider that hangs does not hold up any number of requests.
            let Ok(_place) = self.busy.try_acquire() else { return Err(crowded()) };
            self.described(&row.is.issuer).await?
        };
        let (state, nonce, verifier) = (word(), word(), word());
        let challenge = {
            use base64::engine::general_purpose::URL_SAFE_NO_PAD;
            URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
        };
        let back = format!("{}/signin", row.is.console);
        let scope = match row.is.groups.is_some() && p.groups {
            true => "openid email profile groups",
            false => "openid email profile",
        };
        let query = oidc::form(&[
            ("response_type", "code"),
            ("client_id", &row.is.client),
            ("redirect_uri", &back),
            ("scope", scope),
            ("state", &state),
            ("nonce", &nonce),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]);
        let sign = if p.authorize.contains('?') { '&' } else { '?' };
        let at = self.now();
        let mut m = self.m.lock().unwrap();
        m.pending.retain(|x| x.at + PATIENCE > at);
        push(&mut m.pending, PENDING, Pending { state, proof, nonce, verifier, at, of: row.rev });
        Ok(Reply::Go { address: format!("{}{sign}{query}", p.authorize) })
    }
    async fn finish(&self, state: &str, code: &Word, proof: &Word, issuer: Option<&str>) -> Told<Reply> {
        let again = || {
            Fault::new(
                "SignInEnded",
                "this sign-in took too long, was used already, or began in another browser",
            )
            .fix("sign in again")
        };
        // Taken out first, so that nothing works twice.
        let was = {
            let mut m = self.m.lock().unwrap();
            let n = m.pending.iter().position(|x| x.state == state).ok_or_else(again)?;
            m.pending.remove(n).ok_or_else(again)?
        };
        let v = self.c.db.view();
        let row = self.provider(&v)?;
        if was.at + PATIENCE <= self.now() || was.of != row.rev || hash(&proof.0) != was.proof {
            return Err(again());
        }
        if issuer.is_some_and(|i| i != row.is.issuer) {
            return Err(outside("this answer comes from another one"));
        }
        let Ok(_place) = self.busy.try_acquire() else {
            return Err(crowded());
        };
        let claims = self.exchange(&v, &row, &was, code).await?;
        self.welcome(&row, &claims).await
    }
    /// The code for a token, and the token for what it says.
    async fn exchange(&self, v: &View, row: &ProviderRow, was: &Pending, code: &Word) -> Told<Claims> {
        let p = self.described(&row.is.issuer).await?;
        let missing = |e: String| Fault::new("NoClientSecret", e);
        let what = client_secret(v, &row.is).map_err(missing)?;
        let q = secrets::Request::Use { what, for_object: row.id.clone() };
        let secrets::Reply::Values(all) = self.c.courier.ask(q).await? else {
            return Err(missing("the courier gave an answer of another kind".into()));
        };
        let (_, label, key) = &row.is.secret;
        let one = all.iter().find(|k| k.0 == *key);
        let one = one.ok_or_else(|| missing(format!("{label} has no `{key}`")))?;
        let text = std::str::from_utf8(one.1.reveal()).map_err(|_| missing(format!("`{key}` is no text")))?;
        let secret = text.trim();

        let back = format!("{}/signin", row.is.console);
        let mut fields = vec![
            ("grant_type", "authorization_code"),
            ("code", code.0.as_str()),
            ("redirect_uri", &back),
            ("code_verifier", &was.verifier),
        ];
        let mut headers = vec![
            ("content-type", plain("application/x-www-form-urlencoded")),
            ("accept", plain("application/json")),
        ];
        if p.in_body {
            fields.extend([("client_id", row.is.client.as_str()), ("client_secret", secret)]);
        } else {
            let both = format!("{}:{}", oidc::escape(&row.is.client), oidc::escape(secret));
            headers.push(("authorization", plain(&format!("Basic {}", STANDARD.encode(both)))));
        }
        let body = Hidden::new(oidc::form(&fields).into_bytes());
        let (status, body) = self.out.call("POST", &p.token, headers, body).await.map_err(outside)?;
        let j: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        if status != 200 {
            // Only the code of the error, which the standard lists. Its text can hold anything.
            let why = j["error"]
                .as_str()
                .filter(|e| e.len() <= 40 && e.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
            let f = outside(format!("does not take the code: {} ({status})", why.unwrap_or("no reason")));
            return Err(match why {
                Some("invalid_client") => f.fix(format!("is the client ID right, and the value of {label}?")),
                _ => f,
            });
        }
        let token = j["id_token"].as_str().ok_or_else(|| outside("it sent no ID token"))?;
        let want =
            |now| Expected { issuer: &row.is.issuer, client: &row.is.client, nonce: Some(&was.nonce), now };
        let mut keys = self.keys(&row.is.issuer, &p, false).await?;
        let mut done = oidc::check(token, &keys, &want(self.now() / 1000));
        if done == Err(No::Key) {
            keys = self.keys(&row.is.issuer, &p, true).await?;
            done = oidc::check(token, &keys, &want(self.now() / 1000));
        }
        let claims = done.map_err(|e| match e {
            No::Key => outside("its token is signed with a key that it does not list"),
            No::Other(e) => outside(format!("its token is not good: {e}")),
        })?;
        for (claim, text) in &row.is.require {
            let has =
                claims.list(claim).is_some_and(|l| l.contains(text)) || (text == "true" && claims.yes(claim));
            if !has {
                let f =
                    Fault::new("NotAllowed", format!("only people whose `{claim}` is `{text}` may sign in"));
                return Err(f.fix("sign in with another account"));
            }
        }
        Ok(claims)
    }

    // People

    /// Somebody whom the provider knows. Here they are somebody only if an owner or a group says so.
    async fn welcome(&self, row: &ProviderRow, claims: &Claims) -> Told<Reply> {
        let (issuer, subject) = (&row.is.issuer, &claims.subject);
        let label = label_of(claims);
        let groups = row.is.groups.as_ref().map(|c| groups_of(claims, c)).unwrap_or_default();
        let w = word();
        let found = self
            .change("core", |v, tx| {
                // Since then the provider may be another one.
                if v.row::<ProviderRow>(THE_ONE).is_none_or(|r| r.rev != row.rev) {
                    return Err(ended());
                }
                let all = v.rows::<PersonRow>("");
                let known = all.iter().find(|p| p.issuer == *issuer && p.subject == *subject);
                let mut p = match known {
                    Some(p) if p.blocked => {
                        return Err(Fault::new("Blocked", format!("{} may not sign in here", p.name))
                            .fix("an owner runs: kermanich person unblock"));
                    }
                    Some(p) => p.clone(),
                    None => {
                        let role = |g: &GrantRow| {
                            g.person.strip_prefix("group:").is_some_and(|n| groups.iter().any(|x| x == n))
                        };
                        if !v.rows::<GrantRow>("").iter().any(role) {
                            return Ok(None);
                        }
                        let name = name_of(issuer, claims);
                        if all.iter().any(|p| p.name == name) {
                            return Err(Fault::new(
                                "NameTaken",
                                format!("somebody is called {name} already"),
                            )
                            .fix("an owner removes them, or gives them another name"));
                        }
                        let d = [("person", name.as_str().into()), ("subject", subject.as_str().into())];
                        tx.audit(None, "person came by a group", Value::map(d));
                        PersonRow {
                            rev: 0,
                            name,
                            issuer: issuer.clone(),
                            subject: subject.clone(),
                            label: String::new(),
                            groups: vec![],
                            blocked: false,
                            by: "a group".into(),
                            since: tx.now,
                            last: 0,
                        }
                    }
                };
                (p.label, p.groups, p.last) = (label.clone(), groups.clone(), tx.now);
                let mut mine: Vec<SessionRow> = vec![];
                for s in v.rows::<SessionRow>("") {
                    match s.until <= tx.now {
                        true => tx.drop_row(s),
                        false if s.person == p.name && s.computer.is_none() => mine.push(s),
                        false => {}
                    }
                }
                mine.sort_by_key(|s| s.since);
                let spare = (mine.len() + 1).saturating_sub(EACH);
                mine.into_iter().take(spare).for_each(|s| tx.drop_row(s));
                let until = tx.now + row.is.session_ms;
                let (person, since) = (p.name.clone(), tx.now);
                tx.put(SessionRow { rev: 0, key: hash(&w), person, computer: None, since, until });
                tx.audit(None, "signed in", Value::map([("person", p.name.as_str().into())]));
                tx.put(p.clone());
                Ok(Some((p, until)))
            })
            .await?;
        if let Some((p, until)) = found {
            if !may_look(&self.c.db.view(), &p.name) {
                let _ = self.end(&hash(&w), "signed out").await;
                let f = format!("{} has no role that shows this installation", p.name);
                return Err(Fault::new("NoRole", f).fix(format!(
                    "an owner of / runs: kermanich role grant {} viewer --namespace /",
                    p.name
                )));
            }
            return Ok(Reply::In {
                session: Word(w),
                person: p.name,
                groups: p.groups,
                until,
                token: self.token(),
            });
        }
        let at = self.now();
        let mut m = self.m.lock().unwrap();
        m.waiting.retain(|x| x.at + WAITS > at && !(x.issuer == *issuer && x.subject == *subject));
        let code = code();
        let (issuer, subject) = (issuer.clone(), subject.clone());
        push(&mut m.waiting, WAITING, Waiting { code: code.clone(), issuer, subject, label, groups, at });
        Ok(Reply::Unknown { code })
    }
    async fn end(&self, key: &str, what: &str) -> Told<Reply> {
        self.change("core", |v, tx| {
            if let Some(s) = v.row::<SessionRow>(key) {
                tx.audit(None, what, Value::map([("person", s.person.as_str().into())]));
                tx.drop_row(s);
            }
            Ok(())
        })
        .await?;
        Ok(Reply::Done)
    }

    // Computers

    fn computer(&self, typed: &str) -> Told<(PublicKey, String)> {
        let (code, now) = (same_code(typed), self.now());
        let m = self.m.lock().unwrap();
        let found = m.computers.iter().find(|x| x.code == code && x.at + PATIENCE > now);
        found.map(|x| (x.key, x.name.clone())).ok_or_else(|| {
            Fault::new("BadCode", "no computer waits with this code")
                .fix("run `kermanich signin` there again")
        })
    }
    fn knock(&self, v: &View, key: PublicKey, name: &str) -> Told<Reply> {
        let (row, now) = (self.provider(v)?, self.now());
        if let Some(k) = v.row::<KeyRow>(&key.fingerprint()) {
            let f = format!("this computer belongs to {} already, with a key", k.person);
            return Err(
                Fault::new("KeyTaken", f).fix(format!("kermanich key remove {}", k.key.fingerprint()))
            );
        }
        if let Some(s) = v.row::<SessionRow>(&key.fingerprint())
            && let Some(p) = holder(v, &s, now)
        {
            return Ok(Reply::Allowed { person: p.name, until: s.until });
        }
        let name: String =
            name.chars().filter(|c| c.is_ascii_alphanumeric() || "-._".contains(*c)).take(64).collect();
        let mut m = self.m.lock().unwrap();
        m.computers.retain(|x| x.at + PATIENCE > now);
        let address = row.is.console;
        if let Some(x) = m.computers.iter().find(|x| x.key == key) {
            return Ok(Reply::Waits { code: x.code.clone(), address });
        }
        let code = code();
        push(&mut m.computers, PENDING, Computer { code: code.clone(), key, name, at: now });
        Ok(Reply::Waits { code, address })
    }
    async fn allow(&self, w: &Word, typed: &str) -> Told<Reply> {
        let (key, name) = self.computer(typed)?;
        let r = self
            .change("core", |v, tx| {
                let (s, p) = session(v, w, tx.now).ok_or_else(ended)?;
                if v.row::<KeyRow>(&key.fingerprint()).is_some() {
                    return Err(Fault::new("KeyTaken", "this computer belongs to somebody already"));
                }
                let old = v.row::<SessionRow>(&key.fingerprint());
                if let Some(o) = old.as_ref().filter(|o| o.person != p.name && holder(v, o, tx.now).is_some())
                {
                    return Err(Fault::new(
                        "KeyTaken",
                        format!("this computer belongs to {} already", o.person),
                    ));
                }
                let d = [
                    ("person", p.name.as_str().into()),
                    ("computer", name.as_str().into()),
                    ("key", key.fingerprint().into()),
                ];
                tx.audit(None, "computer allowed", Value::map(d));
                // Not longer than the sign-in that allows it, or a computer would never have to come back.
                tx.put(SessionRow {
                    rev: old.map_or(0, |o| o.rev),
                    key: key.fingerprint(),
                    person: p.name.clone(),
                    computer: Some(name.clone()),
                    since: tx.now,
                    until: s.until,
                });
                Ok(Reply::Allowed { person: p.name, until: s.until })
            })
            .await?;
        self.m.lock().unwrap().computers.retain(|x| x.key != key);
        Ok(r)
    }

    // What an owner does

    pub async fn manage(&self, who: &str, q: &ClusterRequest) -> Option<Told<ClusterReply>> {
        let done = match q {
            ClusterRequest::People => Ok(None),
            ClusterRequest::SetProvider(p) => self.set(who, q, p.as_deref()).await.map(|()| None),
            ClusterRequest::ChangePerson { name, change } => self.person(who, q, name, change).await,
            _ => return self.ci(who, q).await,
        };
        Some(done.map(|stopped| ClusterReply::People(Box::new(PeopleView { stopped, ..self.view() }))))
    }
    async fn set(&self, who: &str, q: &ClusterRequest, p: Option<&Provider>) -> Told<()> {
        let mut new = p.cloned();
        if let Some(p) = &mut new {
            p.console = p.console.trim_end_matches('/').into();
            good(p)?;
            // Now, and not when the first person stands there.
            self.m.lock().unwrap().described = None;
            self.described(&p.issuer).await?;
        }
        self.change(who, |v, tx| {
            // Again here, so that a right that was just taken away is not used.
            people::check(v, who, &client::Request::Cluster(q.clone()))?;
            if v.format() < 2 {
                return Err(Fault::new("UpgradeNotFinished", "older cores do not know sign-in providers")
                    .fix("kermanich upgrade finish"));
            }
            let old = v.row::<ProviderRow>(THE_ONE);
            if let Some(p) = &new {
                let (namespace, label, _) = &p.secret;
                let ns = v.namespace_at(namespace);
                if !label.starts_with("Secret/") || ns.is_none_or(|n| v.named(&n.id, label).is_none()) {
                    return Err(Fault::new("NotFound", format!("there is no {label} in {namespace}"))
                        .fix("declare a `Secret` for the client secret, and give it a value"));
                }
            }
            let d = [("issuer", new.as_ref().map_or("none".into(), |p| p.issuer.as_str().into()))];
            // Whoever is signed in proved it to the one before.
            v.rows::<SessionRow>("").into_iter().for_each(|s| tx.drop_row(s));
            match (&new, old) {
                (None, None) => return Ok(()),
                (None, Some(o)) => tx.drop_row(o),
                (Some(p), old) => tx.put(ProviderRow {
                    rev: old.as_ref().map_or(0, |o| o.rev),
                    name: THE_ONE.into(),
                    id: old.map_or_else(|| self.c.db.world.id(), |o| o.id),
                    is: p.clone(),
                    by: who.into(),
                    since: tx.now,
                }),
            }
            tx.audit(None, "sign-in provider set", Value::map(d));
            Ok(())
        })
        .await
    }
    async fn person(
        &self,
        who: &str,
        q: &ClusterRequest,
        name: &str,
        change: &PersonChange,
    ) -> Told<Option<Stopped>> {
        let accept = match change {
            PersonChange::Accept { code } => {
                free(name)?;
                let (code, now) = (same_code(code), self.now());
                let m = self.m.lock().unwrap();
                let x = m.waiting.iter().find(|x| x.code == code && x.at + WAITS > now);
                let x = x.ok_or_else(|| {
                    Fault::new("BadCode", "nobody waits with this code")
                        .fix("let them sign in at the console again, which shows a new one")
                })?;
                Some((x.issuer.clone(), x.subject.clone(), x.label.clone(), x.groups.clone()))
            }
            _ => None,
        };
        let stopped = self.change(who, |v, tx| {
            people::check(v, who, &client::Request::Cluster(q.clone()))?;
            let row = v.row::<PersonRow>(name);
            let keys: Vec<_> = v.rows::<KeyRow>("").into_iter().filter(|k| k.person == name).collect();
            let roles: Vec<_> = v.rows::<GrantRow>("").into_iter().filter(|g| g.person == name).collect();
            let approver = v.rows::<ApproverRow>("").iter().any(|a| a.approver.name == name);
            // Many never came through the provider: they have a key, or a role for their login.
            let known = || {
                if row.is_some() || !keys.is_empty() || !roles.is_empty() {
                    return Ok(());
                }
                let f = Fault::new("NotFound", format!("nobody is called {name}"));
                Err(match approver {
                    true => f.fix(format!("as an approver there is one: kermanich approver remove {name}")),
                    false => f.fix("kermanich person list, key list and role list show who is here"),
                })
            };
            let out = |tx: &mut Tx| {
                let of = v.rows::<SessionRow>("").into_iter().filter(|s| s.person == name);
                let (computers, browsers): (Vec<_>, Vec<_>) = of.partition(|s| s.computer.is_some());
                let live = |l: &[SessionRow]| l.iter().filter(|s| s.until > tx.now).count() as u64;
                let stopped = Stopped {
                    person: name.into(),
                    sessions: live(&browsers),
                    computers: live(&computers),
                    keys: keys.iter().map(|k| k.key.fingerprint()).collect(),
                    approver,
                };
                computers.into_iter().chain(browsers).for_each(|s| tx.drop_row(s));
                stopped
            };
            let mut stopped = None;
            let what = match change {
                PersonChange::Accept { .. } => {
                    if row.as_ref().is_some_and(|p| p.blocked && p.issuer.is_empty()) {
                        let f = Fault::new("Blocked", format!("{name} is blocked here"));
                        return Err(f.fix(format!("kermanich person unblock {name}, or give another name")));
                    }
                    if row.is_some() {
                        return Err(Fault::new("NameTaken", format!("somebody is called {name} already")));
                    }
                    let (issuer, subject, label, groups) = accept.clone().ok_or_else(ended)?;
                    let same = |p: &PersonRow| p.issuer == issuer && p.subject == subject;
                    if let Some(p) = v.rows::<PersonRow>("").into_iter().find(same) {
                        let f = format!("this is {} already", p.name);
                        return Err(Fault::new("NameTaken", f).fix("kermanich person remove, then accept again"));
                    }
                    let d = [("person", name.into()), ("subject", subject.as_str().into())];
                    tx.audit(None, "person accepted", Value::map(d));
                    let (blocked, by, since) = (false, who.to_owned(), tx.now);
                    let name = name.to_owned();
                    tx.put(PersonRow { rev: 0, name, issuer, subject, label, groups, blocked, by, since, last: 0 });
                    return Ok(None);
                }
                PersonChange::Block => {
                    people::can_be_shut_out(who, name)?;
                    free(name)?;
                    known()?;
                    // Without an issuer nobody can sign in as this one. The row only says that the name is blocked, and
                    // cores from before read it too.
                    let none = || PersonRow {
                        rev: 0,
                        name: name.into(),
                        issuer: String::new(),
                        subject: String::new(),
                        label: String::new(),
                        groups: vec![],
                        blocked: true,
                        by: who.into(),
                        since: tx.now,
                        last: 0,
                    };
                    let p = PersonRow { blocked: true, ..row.clone().unwrap_or_else(none) };
                    tx.put(p);
                    stopped = Some(out(tx));
                    "person blocked"
                }
                PersonChange::Unblock => {
                    known()?;
                    match row.clone() {
                        Some(p) if p.issuer.is_empty() => tx.drop_row(p),
                        Some(p) => tx.put(PersonRow { blocked: false, ..p }),
                        None => return Ok(None),
                    }
                    "person unblocked"
                }
                PersonChange::Remove => {
                    people::can_be_shut_out(who, name)?;
                    known()?;
                    // A later person with this name would inherit them.
                    if let Some(g) = roles.first() {
                        let f = format!("{name} still has the role `{}` in {}", g.role.name(), g.namespace);
                        return Err(Fault::new("InUse", f).fix(format!(
                            "kermanich role revoke {name} --namespace {}. To shut them out now: kermanich person block {name}",
                            g.namespace
                        )));
                    }
                    row.clone().into_iter().for_each(|p| tx.drop_row(p));
                    // The same holds for the keys, and there is no use in asking for each of them.
                    for k in keys.clone() {
                        let d = [("person", name.into()), ("key", k.key.fingerprint().into())];
                        tx.audit(None, "key taken away", Value::map(d));
                        tx.drop_row(k);
                    }
                    stopped = Some(out(tx));
                    "person removed"
                }
            };
            let n = stopped.as_ref().map_or(0, |s: &Stopped| s.keys.len());
            tx.audit(None, what, Value::map([("person", name.into()), ("keys", n.to_string().into())]));
            Ok(stopped)
        })
        .await?;
        if let Some((issuer, subject, ..)) = accept {
            self.m.lock().unwrap().waiting.retain(|x| x.issuer != issuer || x.subject != subject);
        }
        Ok(stopped)
    }
    fn view(&self) -> PeopleView {
        let (v, now) = (self.c.db.view(), self.now());
        let row = v.row::<ProviderRow>(THE_ONE);
        let sessions = v.rows::<SessionRow>("");
        let count = |name: &str, computer: bool| {
            let mine =
                |s: &&SessionRow| s.person == name && s.until > now && s.computer.is_some() == computer;
            sessions.iter().filter(mine).count() as u64
        };
        let people = v.rows::<PersonRow>("").into_iter().map(|p| PersonView {
            sessions: count(&p.name, false),
            computers: count(&p.name, true),
            name: p.name,
            issuer: p.issuer,
            subject: p.subject,
            label: p.label,
            groups: p.groups,
            blocked: p.blocked,
            by: p.by,
            since: p.since,
            last: p.last,
        });
        let m = self.m.lock().unwrap();
        let waiting = m.waiting.iter().filter(|x| x.at + WAITS > now).map(|x| WaitingView {
            code: x.code.clone(),
            label: x.label.clone(),
            subject: x.subject.clone(),
            since: x.at,
        });
        PeopleView {
            wrong: row.as_ref().and_then(|r| client_secret(&v, &r.is).err()),
            provider: row.map(|r| r.is),
            people: people.collect(),
            waiting: waiting.collect(),
            stopped: None,
        }
    }
    /// Where the cores are. There is no secret in it.
    pub(crate) fn token(&self) -> Option<String> {
        let cores = self.c.nodes.cores();
        (!cores.is_empty())
            .then(|| JoinToken { cores, name: String::new(), secret: String::new() }.write().ok())
            .flatten()
    }
}

/// Only shown to an owner, who has to know whom they accept.
fn label_of(c: &Claims) -> String {
    let plain = |t: &str| t.chars().filter(|c| !c.is_control()).take(100).collect::<String>();
    match (c.text("email"), c.text("preferred_username").or(c.text("name"))) {
        (Some(e), _) if c.yes("email_verified") => plain(e),
        (Some(e), _) => format!("{} (not confirmed by the provider)", plain(e)),
        (_, Some(n)) => plain(n),
        _ => String::new(),
    }
}
fn groups_of(c: &Claims, claim: &str) -> Vec<String> {
    let mut l = c.list(claim).unwrap_or_default();
    l.retain(|g| !g.is_empty() && g.len() <= 200 && !g.contains(|c: char| c.is_control()));
    l.sort();
    l.dedup();
    if l.len() > GROUPS {
        eprintln!("core: somebody is in {} groups, and only the first {GROUPS} count", l.len());
        l.truncate(GROUPS);
    }
    l
}
/// For somebody whom nobody has named. The end makes it theirs, so it never meets a login or another person.
fn name_of(issuer: &str, c: &Claims) -> String {
    let from = c.text("preferred_username").or(c.text("email")).unwrap_or("person");
    let from = from.split('@').next().unwrap_or_default().to_ascii_lowercase();
    let from: String =
        from.chars().filter(|c| c.is_ascii_alphanumeric() || "._-".contains(*c)).take(24).collect();
    format!(
        "{}-{}",
        if from.is_empty() { "person" } else { &from },
        &hash(&format!("{issuer}\n{}", c.subject))[..12]
    )
}
/// Names that mean something else already.
fn free(name: &str) -> Told<()> {
    people::plain(name)?;
    if ["root", "administrator", "core", CONSOLE].contains(&name) || name.contains(':') || name.len() > 64 {
        return Err(Fault::new("BadName", format!("{name} cannot be the name of a person")));
    }
    Ok(())
}
fn good(p: &Provider) -> Told<()> {
    let odd = |t: &str| t.is_empty() || t.chars().any(|c| c.is_control() || c.is_whitespace());
    let address = |t: &str| !odd(t) && !t.contains(['?', '#', '@']);
    let local = |a: &str| {
        let local = ["http://localhost", "http://127.0.0.1", "http://[::1]"];
        local.iter().any(|l| a.strip_prefix(l).is_some_and(|r| r.is_empty() || r.starts_with([':', '/'])))
    };
    // A provider without TLS only on the same machine, as in tests: anybody on the way could sign in.
    if !address(&p.issuer) || !(p.issuer.starts_with("https://") || local(&p.issuer)) {
        return Err(bad("the issuer is an address such as https://accounts.google.com")
            .fix("http:// is only for localhost"));
    }
    let local = local(&p.console);
    let host = p.console.split_once("://").map_or("", |x| x.1);
    if !address(&p.console) || host.contains('/') || !(local || p.console.starts_with("https://")) {
        return Err(bad("the address of the console is one such as https://console.example.com")
            .fix("http:// is only for localhost"));
    }
    if odd(&p.client) || p.groups.as_deref().is_some_and(odd) || p.require.iter().any(|r| odd(&r.0)) {
        return Err(bad("the client ID and the names of claims are words without spaces"));
    }
    if !(SHORTEST..=LONGEST).contains(&p.session_ms) {
        return Err(bad("a sign-in lasts from 5 minutes to 7 days"));
    }
    Ok(())
}
