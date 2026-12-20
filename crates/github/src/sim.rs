//! A simulated GitHub on 127.0.0.1, for tests. It behaves as the public documentation says where
//! that says something, and as badly as it allows elsewhere: lists that lag, answers that get lost,
//! writes that take effect late. It knows no names of real accounts and checks every token.
//!
//! Needs `openssl` for a throwaway key. Give it and the client the same clock. Do not use it with
//! tokio's paused time: real sockets and a clock that jumps do not go together.
use crate::{Clock, Signer, jwt};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as URL};
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response, body::Bytes, body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use kermanich_proto::{BoxFuture, Fault};
use ring::signature::{KeyPair, RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey};
use rustls::pki_types::{PrivatePkcs1KeyDer, pem::PemObject};
use serde_json::{Value as Json, json};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    hash::{DefaultHasher, Hash, Hasher},
    process::Command,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering::SeqCst},
    },
    time::Duration,
};
use tokio::net::TcpListener;

pub const APP: u64 = 4711;
const HOUR: u64 = 3_600_000;

/// A clock that jumps ahead instead of waiting.
pub struct Time(AtomicU64);
impl Default for Time {
    fn default() -> Time {
        Time(AtomicU64::new(1_780_000_000_000))
    }
}
impl Time {
    pub fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, SeqCst);
    }
}
impl Clock for Time {
    fn now(&self) -> u64 {
        self.0.load(SeqCst)
    }
    fn sleep(&self, ms: u64) -> BoxFuture<'_, ()> {
        self.0.fetch_max(self.now() + ms, SeqCst);
        Box::pin(tokio::task::yield_now())
    }
}

/// Made once per process, so that no key lies in the repository.
fn key() -> &'static str {
    static KEY: OnceLock<String> = OnceLock::new();
    KEY.get_or_init(|| {
        // Newer versions write PKCS#8 without the flag, older ones do not know it.
        let make = |args: &[&str]| {
            let o = Command::new("openssl").args(args).output().expect("the simulated GitHub needs openssl");
            o.status.success().then(|| String::from_utf8(o.stdout).unwrap())
        };
        let pem = make(&["genrsa", "-traditional", "2048"]).or_else(|| make(&["genrsa", "2048"]));
        pem.expect("openssl makes a key")
    })
}
struct TestSigner;
impl Signer for TestSigner {
    fn token<'a>(&'a self, app: &'a str, now_seconds: u64) -> BoxFuture<'a, Result<String, Fault>> {
        Box::pin(async move { jwt(app, now_seconds, key()) })
    }
}

/// What goes wrong with one request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    Before5xx,
    After5xx,
    CutBefore,
    CutAfter,
    /// Takes effect at once, answers after so many real milliseconds.
    Slow(u64),
    /// No answer, and it takes effect after so many milliseconds of the clock.
    Late(u64),
    /// Secondary limit, with or without `retry-after`.
    Limited(Option<u64>),
    /// Refused for another reason.
    Forbidden,
}
/// Probabilities.
#[derive(Clone, Copy, Debug, Default)]
pub struct Faults {
    pub broken: f64,
    pub late: f64,
    pub limited: f64,
    /// Lists show new things only after so many milliseconds.
    pub lag_ms: u64,
}

/// One request as it arrived.
#[derive(Clone, Debug)]
pub struct Seen {
    pub at: u64,
    pub method: String,
    pub path: String,
    /// 0: no answer.
    pub status: u16,
    /// Writes content, unlike a request for a token.
    pub write: bool,
    /// Other writes that were being worked on.
    pub beside: usize,
    /// It came although we had asked to wait.
    pub impatient: bool,
}

#[derive(Default)]
struct Place {
    id: u64,
    public: bool,
    pulls: Vec<Json>,
    files: HashMap<u64, Vec<Json>>,
    /// Pull request, time, content.
    comments: Vec<(u64, u64, Json)>,
    checks: Vec<(u64, Json)>,
    branches: Vec<String>,
}
struct Grant {
    repo: String,
    permissions: Json,
    ends: u64,
}
#[derive(Default)]
struct State {
    places: BTreeMap<String, Place>,
    grants: HashMap<String, Grant>,
    /// Of the App.
    permissions: BTreeMap<String, String>,
    faults: Faults,
    next: VecDeque<Trouble>,
    late: Vec<(u64, String, String, Json)>,
    seen: Vec<Seen>,
    ids: u64,
    working: usize,
    quiet_until: u64,
    /// Primary limit: what is left, and the end of the hour.
    limit: u64,
    used: u64,
    reset: u64,
    content: VecDeque<u64>,
    dice: fastrand::Rng,
    /// Comments and checks come back as if another App had made them.
    stranger: bool,
}

/// Status, content, whether it is a list that has pages.
type Reply = (u16, Json);

pub struct Sim {
    pub base: String,
    clock: Arc<dyn Clock>,
    state: Arc<Mutex<State>>,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Sim {
    fn drop(&mut self) {
        self.server.abort();
    }
}
impl Sim {
    pub async fn start(seed: u64, clock: Arc<dyn Clock>) -> Sim {
        let state = Arc::new(Mutex::new(State {
            limit: 5_000,
            ids: 1_000,
            dice: fastrand::Rng::with_seed(seed),
            permissions: ["metadata:read", "pull_requests:write", "checks:write", "contents:read"]
                .iter()
                .filter_map(|p| p.split_once(':').map(|(a, b)| (a.into(), b.into())))
                .collect(),
            ..State::default()
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (s, c, b) = (state.clone(), clock.clone(), base.clone());
        let server = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                // So that a cut connection does not keep a port of this machine for a while.
                let _ = stream.set_zero_linger();
                let (s, c, b) = (s.clone(), c.clone(), b.clone());
                let service = service_fn(move |q| answer(s.clone(), c.clone(), b.clone(), q));
                tokio::spawn(http1::Builder::new().serve_connection(TokioIo::new(stream), service));
            }
        });
        Sim { base, clock, state, server }
    }
    pub fn signer(&self) -> Arc<dyn Signer> {
        Arc::new(TestSigner)
    }
    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let mut s = self.state.lock().unwrap();
        s.settle(self.clock.now());
        f(&mut s)
    }

    // ---- What people do ----

    /// A repository where the App is installed.
    pub fn repository(&self, name: &str, public: bool) {
        self.with(|s| {
            let id = s.id();
            s.places.insert(name.into(), Place { id, public, ..Place::default() });
        });
    }
    /// A branch that exists, so a pull request can be opened from it.
    pub fn branch(&self, repo: &str, name: &str) {
        self.with(|s| s.place(repo).branches.push(name.into()));
    }
    pub fn pull(&self, repo: &str, title: &str, branch: &str, fork: bool) -> u64 {
        let now = self.clock.now();
        self.with(|s| s.new_pull(repo, title, branch, "main", fork, now))
    }
    /// New commits on a pull request. Returns the new top.
    pub fn push(&self, repo: &str, pull: u64) -> String {
        let now = self.clock.now();
        self.with(|s| {
            let sha = format!("{:040x}", s.id());
            let p = s.pull(repo, pull);
            (p["head"]["sha"], p["updated_at"]) = (json!(sha), json!(stamp(now)));
            sha
        })
    }
    pub fn files(&self, repo: &str, pull: u64, files: Vec<Json>) {
        self.with(|s| s.place(repo).files.insert(pull, files));
    }
    pub fn close(&self, repo: &str, pull: u64) {
        self.with(|s| s.pull(repo, pull)["state"] = json!("closed"));
    }
    /// Returns the merge commit.
    pub fn merge(&self, repo: &str, pull: u64) -> String {
        let now = self.clock.now();
        self.with(|s| {
            let sha = format!("{:040x}", s.id());
            let p = s.pull(repo, pull);
            (p["state"], p["merged"], p["merged_at"]) = (json!("closed"), json!(true), json!(stamp(now)));
            p["merge_commit_sha"] = json!(sha);
            sha
        })
    }
    /// The top of the branch is this commit of a real repository.
    pub fn top(&self, repo: &str, pull: u64, commit: &str) {
        self.with(|s| s.pull(repo, pull)["head"]["sha"] = json!(commit));
    }
    /// Merged as this commit of a real repository.
    pub fn merge_as(&self, repo: &str, pull: u64, commit: &str) {
        self.merge(repo, pull);
        self.with(|s| s.pull(repo, pull)["merge_commit_sha"] = json!(commit));
    }
    /// A comment by a person.
    pub fn comment(&self, repo: &str, pull: u64, text: &str) {
        self.with(|s| {
            let c = json!({"id": s.id(), "body": text, "user": {"login": "somebody"},
                "performed_via_github_app": null});
            s.place(repo).comments.push((pull, 0, c));
        });
    }
    /// The deleted repository of a fork.
    pub fn fork_is_gone(&self, repo: &str, pull: u64) {
        self.with(|s| s.pull(repo, pull)["head"]["repo"] = Json::Null);
    }

    // ---- What goes wrong ----

    pub fn faults(&self, f: Faults) {
        self.with(|s| s.faults = f);
    }
    /// For the next requests, one each. Requests for tokens are left alone.
    pub fn next(&self, t: &[Trouble]) {
        self.with(|s| s.next.extend(t));
    }
    pub fn permit(&self, permission: &str, level: &str) {
        self.with(|s| s.permissions.insert(permission.into(), level.into()));
    }
    /// Requests per hour.
    pub fn primary_limit(&self, n: u64) {
        self.with(|s| s.limit = n);
    }
    pub fn end_all_tokens(&self) {
        self.with(|s| s.grants.clear());
    }
    pub fn another_app(&self) {
        self.with(|s| s.stranger = true);
    }

    // ---- What tests look at ----

    pub fn seen(&self) -> Vec<Seen> {
        self.with(|s| s.seen.clone())
    }
    pub fn writes(&self) -> Vec<Seen> {
        self.seen().into_iter().filter(|s| s.write).collect()
    }
    /// Texts of all comments of a pull request.
    pub fn comments(&self, repo: &str, pull: u64) -> Vec<String> {
        let text = |c: &Json| c["body"].as_str().unwrap_or_default().to_owned();
        self.with(|s| s.place(repo).comments.iter().filter(|c| c.0 == pull).map(|c| text(&c.2)).collect())
    }
    pub fn checks(&self, repo: &str) -> Vec<Json> {
        self.with(|s| s.place(repo).checks.iter().map(|c| c.1.clone()).collect())
    }
    pub fn pulls(&self, repo: &str) -> Vec<Json> {
        self.with(|s| s.place(repo).pulls.clone())
    }
    /// Everything that the client must never do, in words.
    pub fn damage(&self) -> Vec<String> {
        let mut out = vec![];
        let writes = self.writes();
        for w in writes.windows(2) {
            if w[1].at - w[0].at < 1_000 {
                out.push(format!("too fast: {} ms between two writes", w[1].at - w[0].at));
            }
        }
        if let Some(w) = writes.windows(401).find(|w| w[400].at - w[0].at < HOUR) {
            out.push(format!("too many: 401 writes in {} ms", w[400].at - w[0].at));
        }
        out.extend(writes.iter().filter(|w| w.beside > 0).map(|w| format!("parallel: {}", w.path)));
        out.extend(self.seen().iter().filter(|r| r.impatient).map(|r| format!("impatient: {}", r.path)));
        self.with(|s| {
            for (name, p) in &s.places {
                let fork = |n: u64| p.pulls.iter().any(|x| x["number"] == n && is_fork(x));
                let ours = p.comments.iter().filter(|c| !c.2["performed_via_github_app"].is_null());
                let mut count: BTreeMap<String, usize> = BTreeMap::new();
                for (pull, _, c) in ours {
                    let mark = c["body"].as_str().unwrap_or_default().lines().next().unwrap_or_default();
                    *count.entry(format!("comment on {name} {pull} {mark}")).or_default() += 1;
                    if fork(*pull) {
                        out.push(format!("fork: comment on {name} {pull}"));
                    }
                }
                for (_, c) in &p.checks {
                    let id = format!("check on {name} {} {}", c["head_sha"], c["external_id"]);
                    *count.entry(id).or_default() += 1;
                    if p.pulls.iter().any(|x| is_fork(x) && x["head"]["sha"] == c["head_sha"]) {
                        out.push(format!("fork: check on {name}"));
                    }
                }
                for x in p.pulls.iter().filter(|x| x["state"] == "open") {
                    let id = format!("pull on {name} {} {}", x["head"]["label"], x["base"]["ref"]);
                    *count.entry(id).or_default() += 1;
                }
                out.extend(count.into_iter().filter(|c| c.1 > 1).map(|(k, n)| format!("double: {n} × {k}")));
            }
        });
        out
    }
}
fn is_number(j: &Json, s: &str) -> bool {
    s.parse().is_ok_and(|n: u64| *j == n)
}
fn is_fork(p: &Json) -> bool {
    p["head"]["repo"].is_null() || p["head"]["repo"]["id"] != p["base"]["repo"]["id"]
}
fn stamp(ms: u64) -> String {
    let t = jiff::Timestamp::from_millisecond(ms as i64).unwrap();
    t.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

impl State {
    fn id(&mut self) -> u64 {
        self.ids += 1;
        self.ids
    }
    fn place(&mut self, repo: &str) -> &mut Place {
        self.places.get_mut(repo).expect("this repository exists")
    }
    fn pull(&mut self, repo: &str, n: u64) -> &mut Json {
        self.place(repo).pulls.iter_mut().find(|p| p["number"] == n).expect("this pull request exists")
    }
    fn new_pull(&mut self, repo: &str, title: &str, head: &str, base: &str, fork: bool, now: u64) -> u64 {
        let (sha, fork_id) = (format!("{:040x}", self.id()), self.id());
        let place = self.place(repo);
        let number = place.pulls.len() as u64 + 1;
        let owner = if fork { "stranger" } else { repo.split('/').next().unwrap() };
        place.pulls.push(json!({
            "number": number, "title": title, "state": "open", "merged": false, "merged_at": null,
            // A test merge, as the documentation says. It must not be taken for the real one.
            "merge_commit_sha": "7e57".repeat(10),
            "head": {"sha": sha, "ref": head, "label": format!("{owner}:{head}"),
                "repo": {"id": if fork { fork_id } else { place.id }}},
            "base": {"sha": "0".repeat(40), "ref": base, "repo": {"id": place.id}},
            "user": {"login": owner}, "updated_at": stamp(now), "created_ms": now,
        }));
        number
    }
    /// Writes whose time has come.
    fn settle(&mut self, now: u64) {
        let (due, rest) = std::mem::take(&mut self.late).into_iter().partition(|l| l.0 <= now);
        self.late = rest;
        let due: Vec<(u64, String, String, Json)> = due;
        for (at, method, path, body) in due {
            self.act(&method, &path, &body, at);
        }
    }
    fn trouble(&mut self, write: bool) -> Option<Trouble> {
        if let Some(t) = self.next.pop_front() {
            return Some(t);
        }
        let (f, d) = (self.faults, &mut self.dice);
        let all = [Trouble::Before5xx, Trouble::After5xx, Trouble::CutBefore, Trouble::CutAfter];
        match d.f64() {
            x if x < f.broken => Some(all[d.usize(..4)]),
            // With the lag of lists this must stay within the minute for which the client holds back.
            // Beyond it a second comment is possible: seed 483 of 1,000 showed that with 50 s and 15 s.
            x if x < f.broken + f.late && write => Some(Trouble::Late(d.u64(1..45_000))),
            x if x < f.broken + f.late + f.limited && x >= f.broken + f.late => {
                Some(Trouble::Limited(d.bool().then(|| d.u64(1..90))))
            }
            _ => None,
        }
    }

    /// The JWT of the App: signature, issuer and times.
    fn is_app(&self, token: &str, now: u64) -> bool {
        let Some((text, signature)) = token.rsplit_once('.') else { return false };
        let der = PrivatePkcs1KeyDer::from_pem_slice(key().as_bytes()).unwrap();
        let pair = ring::rsa::KeyPair::from_der(der.secret_pkcs1_der()).unwrap();
        let public = UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, pair.public_key().as_ref());
        let signature = URL.decode(signature).unwrap_or_default();
        let part = |i: usize| {
            let b = URL.decode(text.split('.').nth(i).unwrap_or_default()).unwrap_or_default();
            serde_json::from_slice::<Json>(&b).unwrap_or_default()
        };
        let (head, claims, now) = (part(0), part(1), now / 1000);
        let time = |n: &str| claims[n].as_u64();
        public.verify(text.as_bytes(), &signature).is_ok()
            && head["alg"] == "RS256"
            && claims["iss"].as_str().is_some_and(|i| i.parse() == Ok(APP))
            && time("iat").is_some_and(|t| t <= now)
            && time("exp").is_some_and(|t| t > now && t <= now + 600)
    }
    fn as_app(&mut self, method: &str, path: &str, body: &Json, now: u64) -> Reply {
        let no = |s, m: &str| (s, json!({"message": m}));
        if let Some(repo) = path.strip_prefix("/repos/").and_then(|p| p.strip_suffix("/installation")) {
            let place = self.places.get(repo);
            return place.map_or(no(404, "Not Found"), |p| (200, json!({"id": p.id})));
        }
        let id = path.strip_prefix("/app/installations/").and_then(|p| p.strip_suffix("/access_tokens"));
        let id = id.filter(|_| method == "POST").and_then(|i| i.parse::<u64>().ok());
        let Some((repo, _)) = self.places.iter().find(|(_, p)| Some(p.id) == id) else {
            return no(404, "Not Found");
        };
        let repo = repo.clone();
        if body["repositories"] != json!([repo.split_once('/').unwrap().1]) {
            return no(422, "There is at least one repository that does not exist or is not accessible");
        }
        let asked = body["permissions"].as_object().cloned().unwrap_or_default();
        for (k, v) in &asked {
            let has = self.permissions.get(k).map(String::as_str);
            if has.is_none() || v == "write" && has != Some("write") {
                return no(422, "The permissions requested are not granted to this installation.");
            }
        }
        let token = format!("ghs_made-up-{}-{}", self.id(), self.dice.u64(..));
        let grant = Grant { repo, permissions: asked.into(), ends: now + HOUR };
        self.grants.insert(token.clone(), grant);
        (201, json!({"token": token, "expires_at": stamp(now + HOUR)}))
    }

    /// What this token may not do.
    fn refuse(&self, token: &str, method: &str, path: &str, now: u64) -> Option<Reply> {
        let no = |s, m: &str| Some((s, json!({"message": m})));
        let Some(g) = self.grants.get(token).filter(|g| g.ends > now) else {
            return no(401, "Bad credentials");
        };
        let rest = path
            .strip_prefix(&format!("/repos/{}", g.repo))
            .filter(|r| matches!(r.get(..1), None | Some("/")));
        let Some(rest) = rest else { return no(404, "Not Found") };
        let needed = match rest {
            "" => "metadata",
            r if r.contains("check-runs") => "checks",
            _ => "pull_requests",
        };
        let has = g.permissions[needed].as_str();
        if has.is_none() || method != "GET" && has != Some("write") {
            return no(403, "Resource not accessible by integration");
        }
        None
    }

    /// Does what a permitted request asks for.
    fn act(&mut self, method: &str, path: &str, body: &Json, now: u64) -> Reply {
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        let query: HashMap<&str, String> =
            query.split('&').filter_map(|p| p.split_once('=')).map(|(k, v)| (k, decode(v))).collect();
        let parts: Vec<&str> = path.split('/').skip(2).collect();
        let repo = parts[..2].join("/");
        let lag = self.faults.lag_ms;
        let shown = move |at: u64| at + lag <= now;
        let app = json!({"id": if self.stranger { APP + 1 } else { APP }});
        let new = self.id();
        let place = self.places.get_mut(&repo).expect("the token was for it");
        let no = |s, m: &str| (s, json!({"message": m}));
        let long = |j: &Json| j.as_str().is_some_and(|s| s.chars().count() > 65_535);
        match (method, &parts[2..]) {
            ("GET", []) => (200, json!({"id": place.id, "full_name": repo, "private": !place.public})),
            ("GET", ["pulls"]) => {
                let is = |have: &Json, q: &str| query.get(q).is_none_or(|w| have == w.as_str());
                let all = place.pulls.iter().filter(|p| {
                    is(&p["state"], "state")
                        && is(&p["head"]["label"], "head")
                        && is(&p["base"]["ref"], "base")
                        && shown(p["created_ms"].as_u64().unwrap())
                });
                // The list says less than the single one.
                let less = |p: &Json| {
                    let mut p = p.clone();
                    p.as_object_mut().unwrap().remove("merged");
                    p
                };
                (200, all.map(less).collect())
            }
            ("POST", ["pulls"]) => {
                let text = |k: &str| body[k].as_str().unwrap_or_default().to_owned();
                let (title, head, base) = (text("title"), text("head"), text("base"));
                let twin = |p: &Json| {
                    p["state"] == "open"
                        && !is_fork(p)
                        && p["head"]["ref"] == head
                        && p["base"]["ref"] == base
                };
                if !place.branches.contains(&head) || place.pulls.iter().any(twin) {
                    return no(422, "Validation Failed");
                }
                let n = self.new_pull(&repo, &title, &head, &base, false, now);
                (201, self.pull(&repo, n).clone())
            }
            ("GET", ["commits", sha, "pulls"]) => {
                let has = |p: &&Json| p["merge_commit_sha"] == *sha || p["head"]["sha"] == *sha;
                (200, place.pulls.iter().filter(has).cloned().collect())
            }
            ("GET", ["pulls", n]) => {
                let found = place.pulls.iter().find(|p| is_number(&p["number"], n));
                found.map_or(no(404, "Not Found"), |p| (200, p.clone()))
            }
            ("GET", ["pulls", n, "files"]) => {
                let files = n.parse().ok().and_then(|n: u64| place.files.get(&n));
                (200, files.into_iter().flatten().take(3_000).cloned().collect())
            }
            ("GET", ["issues", n, "comments"]) => {
                let all = place.comments.iter().filter(|c| n.parse() == Ok(c.0) && shown(c.1));
                (200, all.map(|c| c.2.clone()).collect())
            }
            ("POST", ["issues", ..]) | ("PATCH", ["issues", ..]) if long(&body["body"]) => {
                no(422, "Validation Failed")
            }
            ("POST", ["issues", n, "comments"]) => {
                let c = json!({"id": new, "body": body["body"], "user": {"login": "kermanich[bot]"},
                    "performed_via_github_app": app});
                place.comments.push((n.parse().unwrap(), now, c.clone()));
                (201, c)
            }
            ("PATCH", ["issues", "comments", id]) => {
                match place.comments.iter_mut().find(|c| is_number(&c.2["id"], id)) {
                    Some(c) => {
                        c.2["body"] = body["body"].clone();
                        (200, c.2.clone())
                    }
                    None => no(404, "Not Found"),
                }
            }
            ("GET", ["commits", sha, "check-runs"]) => {
                let all = place.checks.iter().filter(|c| {
                    c.1["head_sha"] == *sha
                        && query.get("check_name").is_none_or(|n| c.1["name"] == n.as_str())
                        && query.get("app_id").is_none_or(|a| is_number(&c.1["app"]["id"], a))
                        && shown(c.0)
                });
                (200, json!({"check_runs": all.map(|c| &c.1).collect::<Vec<_>>()}))
            }
            (_, ["check-runs", ..])
                if long(&body["output"]["summary"])
                    || body["output"]["title"].as_str().is_none()
                    || body["status"] == "completed" && body["conclusion"].is_null() =>
            {
                no(422, "Validation Failed")
            }
            ("POST", ["check-runs"]) => {
                let mut c = body.clone();
                (c["id"], c["app"]) = (json!(new), app);
                if c["head_sha"].as_str().is_none() || c["name"].as_str().is_none() {
                    return no(422, "Validation Failed");
                }
                place.checks.push((now, c.clone()));
                (201, c)
            }
            ("PATCH", ["check-runs", id]) => {
                let found = place.checks.iter_mut().find(|c| is_number(&c.1["id"], id));
                let Some((_, c)) = found else { return no(404, "Not Found") };
                for (k, v) in body.as_object().unwrap() {
                    c[k] = v.clone();
                }
                if body["conclusion"].is_null() {
                    c["conclusion"] = Json::Null;
                }
                (200, c.clone())
            }
            _ => no(404, "Not Found"),
        }
    }
}

type Reaction = Result<Response<Full<Bytes>>, std::io::Error>;

async fn answer(
    state: Arc<Mutex<State>>,
    clock: Arc<dyn Clock>,
    base: String,
    q: Request<Incoming>,
) -> Reaction {
    let (head, body) = q.into_parts();
    let body = body.collect().await.map(|b| b.to_bytes()).unwrap_or_default();
    let body: Json = serde_json::from_slice(&body).unwrap_or_default();
    let header = |n: &str| head.headers.get(n).and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    let (method, path) = (head.method.to_string(), head.uri.to_string());
    let token = header("authorization").trim_start_matches("Bearer ").to_owned();
    let for_app = path.starts_with("/app/") || path.ends_with("/installation");
    let write = method != "GET" && !for_app;
    let place = {
        let mut s = state.lock().unwrap();
        let beside = s.working;
        s.working += write as usize;
        let at = clock.now();
        let impatient = at < s.quiet_until;
        let path = path.clone();
        s.seen.push(Seen { at, method: method.clone(), path, status: 0, write, beside, impatient });
        s.seen.len() - 1
    };
    if write {
        // Time for another write to arrive, if the client allows one.
        tokio::time::sleep(Duration::from_micros(200)).await;
    }
    let (reply, pause) = {
        let mut s = state.lock().unwrap();
        let now = clock.now();
        s.settle(now);
        let r = react(&mut s, &base, &method, &path, &token, &header("if-none-match"), &body, for_app, now);
        s.working -= write as usize;
        s.seen[place].status = r.0.as_ref().map_or(0, |r| r.status().as_u16());
        r
    };
    if pause > 0 {
        tokio::time::sleep(Duration::from_millis(pause)).await;
    }
    reply
}

#[allow(clippy::too_many_arguments)]
fn react(
    s: &mut State,
    base: &str,
    method: &str,
    path: &str,
    token: &str,
    etag: &str,
    body: &Json,
    for_app: bool,
    now: u64,
) -> (Reaction, u64) {
    let cut = || Err(std::io::Error::other("cut"));
    let say = |status: u16, j: &Json, more: &[(&str, String)]| {
        let mut r = Response::builder().status(status).header("content-type", "application/json");
        for (k, v) in more {
            r = r.header(*k, v);
        }
        let body = if status == 304 { String::new() } else { j.to_string() };
        Ok(r.body(Full::new(Bytes::from(body))).unwrap())
    };
    if for_app {
        let (status, j) = match s.is_app(token, now) {
            true => s.as_app(method, path, body, now),
            false => (401, json!({"message": "A JSON web token could not be decoded"})),
        };
        return (say(status, &j, &[]), 0);
    }
    let write = method != "GET";
    let trouble = s.trouble(write);
    let slow = if let Some(Trouble::Slow(ms)) = trouble { ms } else { 0 };
    let message = |m: &str| json!({ "message": m });
    if now >= s.reset {
        (s.used, s.reset) = (0, now + HOUR);
    }
    let limits = |s: &State| {
        vec![
            ("x-ratelimit-limit", s.limit.to_string()),
            ("x-ratelimit-remaining", s.limit.saturating_sub(s.used).to_string()),
            ("x-ratelimit-reset", s.reset.div_ceil(1000).to_string()),
        ]
    };
    if s.used >= s.limit {
        s.quiet_until = s.quiet_until.max(s.reset);
        return (say(403, &message("API rate limit exceeded for installation"), &limits(s)), 0);
    }
    s.used += 1;
    s.content.retain(|t| now - t < HOUR);
    let crowded =
        write && (s.content.len() >= 500 || s.content.iter().filter(|t| now - **t < 60_000).count() >= 80);
    let secondary = match trouble {
        Some(Trouble::Limited(after)) => Some(after),
        _ => crowded.then_some(Some(60)),
    };
    if let Some(after) = secondary {
        let mut more = limits(s);
        more.extend(after.map(|a| ("retry-after", a.to_string())));
        s.quiet_until = s.quiet_until.max(now + after.unwrap_or(60) * 1000);
        let status = if s.dice.bool() { 403 } else { 429 };
        return (say(status, &message("You have exceeded a secondary rate limit."), &more), 0);
    }
    match trouble {
        Some(Trouble::Before5xx) => return (say(502, &message("Server Error"), &limits(s)), 0),
        Some(Trouble::CutBefore) => return (cut(), 0),
        Some(Trouble::Forbidden) => return (say(403, &message("Forbidden"), &limits(s)), 0),
        _ => {}
    }
    if let Some((status, j)) = s.refuse(token, method, path, now) {
        return (say(status, &j, &limits(s)), 0);
    }
    if write {
        s.content.push_back(now);
    }
    if let (Some(Trouble::Late(ms)), true) = (trouble, write) {
        s.late.push((now + ms, method.into(), path.into(), body.clone()));
        return (cut(), 0);
    }
    let (status, mut j) = s.act(method, path, body, now);
    match trouble {
        Some(Trouble::After5xx) => return (say(502, &message("Server Error"), &limits(s)), 0),
        Some(Trouble::CutAfter | Trouble::Late(_)) => return (cut(), 0),
        _ => {}
    }
    let mut more = limits(s);
    if !write && status == 200 {
        if let Some(link) = page(&mut j, base, path) {
            more.push(("link", link));
        }
        let mut h = DefaultHasher::new();
        // Like GitHub, where another token gives another ETag.
        (j.to_string(), token).hash(&mut h);
        let now = format!("W/\"{:x}\"", h.finish());
        let same = now == etag;
        more.push(("etag", now));
        if same {
            s.used -= 1; // "Not modified" is free.
            return (say(304, &j, &more), slow);
        }
    }
    (say(status, &j, &more), slow)
}

/// Cuts one page out of a list, and gives the `Link` header.
fn page(j: &mut Json, base: &str, path: &str) -> Option<String> {
    let list = if j["check_runs"].is_array() { j["check_runs"].as_array_mut() } else { j.as_array_mut() }?;
    let (short, query) = path.split_once('?').unwrap_or((path, ""));
    let number = |k: &str| {
        let v = query.split('&').find_map(|p| p.strip_prefix(k)?.strip_prefix('='));
        v.and_then(|v| v.parse::<usize>().ok())
    };
    let (per, at) = (number("per_page").unwrap_or(30).clamp(1, 100), number("page").unwrap_or(1).max(1));
    let pages = list.len().div_ceil(per).max(1);
    *list = list.iter().skip((at - 1) * per).take(per).cloned().collect();
    let others: Vec<&str> = query.split('&').filter(|p| !p.starts_with("page=") && !p.is_empty()).collect();
    let link = |n: usize, rel: &str| {
        let query = others.iter().map(|p| format!("{p}&")).collect::<String>();
        format!("<{base}{short}?{query}page={n}>; rel=\"{rel}\"")
    };
    let mut all = vec![];
    if at > 1 {
        all.push(link(at - 1, "prev"));
    }
    if at < pages {
        all.extend([link(at + 1, "next"), link(pages, "last")]);
    }
    (!all.is_empty()).then(|| all.join(", "))
}
fn decode(s: &str) -> String {
    let mut out = vec![];
    let mut rest = s.bytes();
    while let Some(b) = rest.next() {
        let hex = |b: Option<u8>| (b.unwrap_or(b'0') as char).to_digit(16).unwrap_or(0) as u8;
        out.push(if b == b'%' { hex(rest.next()) * 16 + hex(rest.next()) } else { b });
    }
    String::from_utf8_lossy(&out).into()
}
