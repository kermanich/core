//! Reads are cheap and may repeat. Writes go through one queue: never in parallel, at most one per
//! second and 400 per hour, and each looks first whether the thing is already there.
use crate::{
    Check, Clock, Need, Outcome, Repo, Signer,
    http::{Answer, Broken, Http},
};
use kermanich_proto::{Fault, secrets::Hidden};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value as Json, json};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};

/// Between two writes, as GitHub asks.
const PACE_MS: u64 = 1_000;
const HOUR_MS: u64 = 3_600_000;
/// So long a write whose answer was lost may still appear, and a new thing be missing in a list. A
/// guess: GitHub promises nothing here.
const SETTLE_MS: u64 = 60_000;
/// Tokens live for an hour and are replaced this long before their end.
const SPARE_MS: u64 = 300_000;
/// The longest text that GitHub takes, for comments and for the summary of a check.
pub(crate) const MAX_TEXT: usize = 65_535;
const PAGES: usize = 100;
/// GitHub lists no more changed files than this.
const MAX_FILES: usize = 3_000;
const REMEMBER: usize = 1_000;

/// One rule switched off, to prove that the tests notice.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Protection {
    Pace,
    Hour,
    OneByOne,
    Look,
    Settle,
    SettleAtStart,
    OnlyOurs,
    NoForks,
    Obey,
    RefreshEarly,
    Etag,
    Stranger,
}

#[derive(Clone, Debug)]
pub struct Options {
    /// Only for tests: `http://127.0.0.1:<port>`.
    pub base: Option<String>,
    /// For one answer.
    pub patience: Duration,
    /// A call waits this long for its turn. If it would take longer, it fails with `Throttled`.
    pub wait_ms: u64,
    /// For the whole App. Installations that share an App have to share this number too.
    pub writes_per_hour: usize,
    /// From `Client::kept` before a restart. Without it the hour starts empty, and a wish of GitHub
    /// that we wait is forgotten.
    pub kept: Kept,
    /// A write just before a restart may still appear, so nothing new is made in the first minute.
    /// `false` only where no earlier process can have written.
    pub settle_at_start: bool,
}
impl Default for Options {
    fn default() -> Options {
        Options {
            base: None,
            patience: Duration::from_secs(20),
            wait_ms: 5_000,
            writes_per_hour: 400,
            kept: Kept::default(),
            settle_at_start: true,
        }
    }
}

/// What a client should still know after a restart.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    /// Times of the writes of the last hour.
    pub writes: Vec<u64>,
    /// GitHub asked us to send nothing before this time.
    pub quiet_until: u64,
}

/// Title, branch and author are text from strangers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pull {
    pub number: u64,
    pub title: String,
    /// Commit at its top.
    pub head: String,
    pub branch: String,
    pub base: String,
    /// From another repository, or from one that is gone. Never planned automatically.
    pub fork: bool,
    pub author: String,
    pub changed_ms: u64,
    pub open: bool,
    pub merged: bool,
    /// Only once it is merged. Before that GitHub gives a test merge under the same name.
    pub merge_commit: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changed {
    /// Old and new path of renamed files.
    pub paths: Vec<String>,
    /// `false`: GitHub lists no more than 3,000 files, so a path that is missing here may have changed.
    pub complete: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Put {
    Created,
    Updated,
    Same,
}

pub struct Client {
    app: u64,
    signer: Arc<dyn Signer>,
    clock: Arc<dyn Clock>,
    http: Http,
    options: Options,
    doors: tokio::sync::Mutex<Doors>,
    pages: Mutex<Pages>,
    asked: Mutex<Asked>,
    queue: tokio::sync::Mutex<Queue>,
    #[cfg(test)]
    pub(crate) off: Vec<Protection>,
}
#[derive(Default)]
struct Doors {
    installations: HashMap<Repo, u64>,
    tokens: HashMap<(Repo, Need), Token>,
}
struct Token {
    text: Arc<Hidden>,
    ends: u64,
}
#[derive(Default)]
struct Pages {
    /// By address: ETag, content reduced to what we need, next page, last use.
    known: HashMap<String, (String, String, Option<String>, u64)>,
    uses: u64,
}
/// GitHub asked us to wait.
#[derive(Default)]
struct Asked {
    until: u64,
    /// Refusals in a row, for reads and for writes.
    strikes: [u32; 2],
}
#[derive(Default)]
struct Queue {
    times: VecDeque<u64>,
    last: Option<u64>,
    /// Things that may have been made, by name, with the time.
    unclear: BTreeMap<String, u64>,
    /// Things that were made, with the time: a list may not show them yet.
    made: BTreeMap<String, (u64, u64)>,
    /// What we made did not come back as ours, so looking first would never find it.
    stranger: bool,
}

/// What exists at most once.
enum Thing<'a> {
    Comment { pull: u64, marker: String, body: String },
    Check { commit: &'a str, check: &'a Check },
    Pull { head: &'a str, base: &'a str, title: &'a str, body: &'a str },
}

fn throttled(ms: u64, why: &str) -> Fault {
    let s = ms.div_ceil(1000).max(1);
    Fault::new("Throttled", format!("{why}: look again in {s} seconds"))
        .fix("nothing to do: it goes on by itself")
}
fn unclear(ms: u64, why: &str) -> Fault {
    let s = ms.div_ceil(1000).max(1);
    Fault::new("Unclear", format!("{why}, so it may have worked: look again in {s} seconds"))
        .fix("nothing to do: it goes on by itself")
}
/// How long to wait before the same call makes sense again, if the fault says so.
pub fn seconds(f: &Fault) -> Option<u64> {
    f.text.rsplit_once("look again in ")?.1.strip_suffix(" seconds")?.parse().ok()
}

impl Client {
    /// `app`: the number of the App ("App ID"). Our own comments and checks are recognised by it.
    pub fn new(
        app: u64,
        signer: Arc<dyn Signer>,
        clock: Arc<dyn Clock>,
        options: Options,
    ) -> Result<Client, Fault> {
        let http = Http::new(&options)?;
        let started = clock.now();
        let asked = Asked { until: options.kept.quiet_until, strikes: [0; 2] };
        let mut queue = Queue { times: options.kept.writes.iter().copied().collect(), ..Queue::default() };
        queue.last = queue.times.back().copied();
        if options.settle_at_start {
            queue.unclear.insert(String::new(), started);
        }
        Ok(Client {
            app,
            signer,
            clock,
            http,
            options,
            doors: Default::default(),
            pages: Default::default(),
            asked: Mutex::new(asked),
            queue: tokio::sync::Mutex::new(queue),
            #[cfg(test)]
            off: vec![],
        })
    }
    fn off(&self, _what: Protection) -> bool {
        #[cfg(test)]
        return self.off.contains(&_what);
        #[cfg(not(test))]
        false
    }

    // ---- Reading ----

    /// In the order of their creation. One that is missing may have been closed or moved to another
    /// page while we read: ask `pull` before believing that it is closed.
    pub async fn open_pulls(&self, repo: &Repo) -> Result<Vec<Pull>, Fault> {
        let path = "/pulls?state=open&sort=created&direction=asc&per_page=100";
        let all: Vec<RawPull> = self.all(repo, path, |p| p).await?;
        let mut pulls: Vec<Pull> = all.into_iter().map(RawPull::pull).collect::<Result<_, _>>()?;
        pulls.sort_by_key(|p| p.number);
        pulls.dedup_by_key(|p| p.number);
        Ok(pulls)
    }
    pub async fn pull(&self, repo: &Repo, number: u64) -> Result<Pull, Fault> {
        self.get::<RawPull>(repo, self.url(repo, &format!("/pulls/{number}"))).await?.0.pull()
    }
    /// Pull requests that brought this commit, or that contain it.
    pub async fn pulls_of(&self, repo: &Repo, commit: &str) -> Result<Vec<Pull>, Fault> {
        if commit.len() != 40 || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Fault::new("Bug", "this is not the name of a commit"));
        }
        let all: Vec<RawPull> =
            self.all(repo, &format!("/commits/{commit}/pulls?per_page=100"), |p| p).await?;
        all.into_iter().map(RawPull::pull).collect()
    }
    /// Only a clear "private" is private.
    pub async fn is_public(&self, repo: &Repo) -> Result<bool, Fault> {
        let r: RawRepo = self.get(repo, self.url(repo, "")).await?.0;
        Ok(r.private != Some(true))
    }
    pub async fn changed_files(&self, repo: &Repo, number: u64) -> Result<Changed, Fault> {
        let all: Vec<RawFile> = self.all(repo, &format!("/pulls/{number}/files?per_page=100"), |p| p).await?;
        let complete = all.len() < MAX_FILES;
        let paths = all.into_iter().flat_map(|f| [f.previous_filename, Some(f.filename)]).flatten().collect();
        Ok(Changed { paths, complete })
    }

    // ---- Writing ----

    /// The check `check.id` at the top commit of a pull request. Repeating it never makes a second one.
    pub async fn put_check(&self, repo: &Repo, pull: &Pull, check: &Check) -> Result<Put, Fault> {
        self.no_fork(pull)?;
        Ok(self.put(repo, &Thing::Check { commit: &pull.head, check }).await?.1)
    }
    /// The one comment `key` on a pull request. Repeating it never makes a second one.
    pub async fn put_comment(&self, repo: &Repo, pull: &Pull, key: &str, text: &str) -> Result<Put, Fault> {
        self.no_fork(pull)?;
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(Fault::new("BadKey", "the key of a comment has only letters and digits"));
        }
        let marker = format!("<!-- kermanich:{key} -->");
        let body = format!("{marker}\n{text}");
        Ok(self.put(repo, &Thing::Comment { pull: pull.number, marker, body }).await?.1)
    }
    /// A pull request from a branch of the same repository. An open one for the same branches is
    /// taken as it is. One that a person closed does not count, so ask for each only once.
    pub async fn open_pull(
        &self,
        repo: &Repo,
        head: &str,
        base: &str,
        title: &str,
        body: &str,
    ) -> Result<(Pull, Put), Fault> {
        let (number, how) = self.put(repo, &Thing::Pull { head, base, title, body }).await?;
        Ok((self.pull(repo, number).await?, how))
    }
    /// For Git over HTTPS: user `x-access-token`, and this as the password. Ends within the hour, so
    /// ask again for every use.
    pub async fn token(&self, repo: &Repo, need: Need) -> Result<Arc<Hidden>, Fault> {
        self.rest().await?;
        self.sign_in(repo, need).await
    }
    /// To be stored now and then, for `Options::kept`.
    pub async fn kept(&self) -> Kept {
        let writes = self.queue.lock().await.times.iter().copied().collect();
        Kept { writes, quiet_until: self.asked.lock().unwrap().until }
    }

    fn no_fork(&self, pull: &Pull) -> Result<(), Fault> {
        if pull.fork && !self.off(Protection::NoForks) {
            return Err(Fault::new("Fork", "a pull request from a fork is never planned automatically")
                .fix("push the branch to this repository after reading it"));
        }
        Ok(())
    }

    /// Looks, then writes what is missing or different. The queue is held from the look to the
    /// answer: otherwise two callers could both see nothing and both create.
    async fn put(&self, repo: &Repo, t: &Thing<'_>) -> Result<(u64, Put), Fault> {
        let (text, name) = match t {
            Thing::Comment { pull, marker, body } => {
                (body.as_str(), format!("{repo} comment {pull} {marker}"))
            }
            Thing::Check { commit, check } => {
                (check.summary.as_str(), format!("{repo} check {commit} {}", check.id))
            }
            Thing::Pull { head, base, body, .. } => (*body, format!("{repo} pull {head} {base}")),
        };
        if text.chars().count() > MAX_TEXT {
            return Err(Fault::new("TooLong", "GitHub takes no more than 65,535 characters"));
        }
        let wait = Duration::from_millis(self.options.wait_ms);
        let mut own = Queue::default();
        let mut shared;
        let q = if self.off(Protection::OneByOne) {
            &mut own
        } else {
            shared = tokio::time::timeout(wait, self.queue.lock())
                .await
                .map_err(|_| throttled(self.options.wait_ms, "other writes to GitHub come first"))?;
            &mut *shared
        };
        let mut first = true;
        loop {
            // Before the look: what it did not see may have appeared while it waited for its turn.
            let now = self.clock.now();
            let found = match self.off(Protection::Look) {
                false => self.look(repo, t).await?,
                true => None,
            };
            if let Some((id, same)) = found {
                q.unclear.remove(&name);
                if same {
                    return Ok((id, Put::Same));
                }
            }
            let young = |at: u64| now.saturating_sub(at) < SETTLE_MS;
            let made = q.made.get(&name).filter(|(_, at)| young(*at) && !self.off(Protection::Settle));
            let id = found.map(|f| f.0).or(made.map(|m| m.0));
            let r = match (id, self.request(repo, t, id)) {
                (Some(id), None) => return Ok((id, Put::Same)),
                (Some(id), Some(r)) => self.write(q, None, repo, r).await.map(|_| (id, Put::Updated)),
                (None, None) => unreachable!("everything can be created"),
                (None, Some(r)) => {
                    self.may_create(q, &name, now)?;
                    self.write(q, Some(&name), repo, r).await.and_then(|j| self.created(q, &name, t, &j))
                }
            };
            match r {
                Err(f) if f.code == "Unclear" && first => first = false,
                // Whoever deleted it wins; the next call starts anew.
                Err(f) if f.code == "NotFound" => {
                    q.made.remove(&name);
                    return Err(f);
                }
                r => return r,
            }
        }
    }
    fn may_create(&self, q: &Queue, name: &str, now: u64) -> Result<(), Fault> {
        if q.stranger && !self.off(Protection::Stranger) {
            return Err(Fault::new("NotOurs", "GitHub says that another App wrote what we wrote")
                .fix("check the App ID in the configuration, then restart"));
        }
        for (key, rule, why) in [
            (name, Protection::Settle, "the answer to an earlier write was lost"),
            ("", Protection::SettleAtStart, "a write before the restart may have had no answer"),
        ] {
            let age = q.unclear.get(key).map(|at| now.saturating_sub(*at));
            if let Some(age) = age.filter(|a| *a < SETTLE_MS && !self.off(rule)) {
                return Err(unclear(SETTLE_MS - age, why));
            }
        }
        Ok(())
    }
    fn created(&self, q: &mut Queue, name: &str, t: &Thing<'_>, j: &Json) -> Result<(u64, Put), Fault> {
        let (id, app) = match t {
            Thing::Comment { .. } => (&j["id"], Some(&j["performed_via_github_app"]["id"])),
            Thing::Check { .. } => (&j["id"], Some(&j["app"]["id"])),
            Thing::Pull { .. } => (&j["number"], None),
        };
        q.stranger |= app.is_some_and(|a| a.as_u64() != Some(self.app));
        let id = id.as_u64().ok_or_else(|| Fault::new("Unreadable", "GitHub gave no number"))?;
        let now = self.clock.now();
        q.made.retain(|_, (_, at)| now.saturating_sub(*at) < SETTLE_MS);
        q.made.insert(name.into(), (id, now));
        Ok((id, Put::Created))
    }

    /// Its number, and whether it is already as wanted.
    async fn look(&self, repo: &Repo, t: &Thing<'_>) -> Result<Option<(u64, bool)>, Fault> {
        let ours = |a: &Option<RawId>| {
            a.as_ref().is_some_and(|a| a.id == self.app) || self.off(Protection::OnlyOurs)
        };
        match t {
            Thing::Comment { pull, marker, body } => {
                let path = format!("/issues/{pull}/comments?per_page=100");
                let all: Vec<RawComment> = self.all(repo, &path, |p| p).await?;
                let mut all =
                    all.into_iter().filter_map(|c| Some((c.body?, c.id, c.performed_via_github_app)));
                let found = all.find(|(b, _, app)| ours(app) && b.starts_with(marker.as_str()));
                Ok(found.map(|(b, id, _)| (id, same(&b, body))))
            }
            Thing::Check { commit, check } => {
                let path = format!(
                    "/commits/{}/check-runs?check_name={}&app_id={}&filter=all&per_page=100",
                    encode(commit),
                    encode(&check.name),
                    self.app
                );
                let all: Vec<RawRun> = self.all(repo, &path, |p: RawRuns| p.check_runs).await?;
                let mine = all
                    .into_iter()
                    .filter(|r| ours(&r.app) && r.external_id.as_deref() == Some(check.id.as_str()));
                Ok(mine.min_by_key(|r| r.id).map(|r| {
                    let (status, conclusion) = words(check.outcome);
                    let o = &r.output;
                    let as_wanted = r.status == status
                        && r.conclusion.as_deref() == conclusion
                        && same(o.title.as_deref().unwrap_or_default(), &check.title)
                        && same(o.summary.as_deref().unwrap_or_default(), &check.summary);
                    (r.id, as_wanted)
                }))
            }
            Thing::Pull { head, base, .. } => {
                let path = format!(
                    "/pulls?state=open&head={}:{}&base={}&per_page=100",
                    repo.owner(),
                    encode(head),
                    encode(base)
                );
                let all: Vec<RawPull> = self.all(repo, &path, |p| p).await?;
                // A filter that GitHub does not understand is ignored by it, so we compare ourselves.
                let mut all = all.into_iter().map(RawPull::pull);
                let found =
                    all.find_map(|p| p.ok().filter(|p| !p.fork && p.branch == *head && p.base == *base));
                Ok(found.map(|p| (p.number, true)))
            }
        }
    }
    /// The write that makes it as wanted; `None`: what exists stays as it is.
    fn request(&self, repo: &Repo, t: &Thing<'_>, id: Option<u64>) -> Option<Write> {
        let (need, create, update, body) = match t {
            Thing::Comment { pull, body, .. } => (
                Need::WritePulls,
                format!("/issues/{pull}/comments"),
                id.map(|id| format!("/issues/comments/{id}")),
                json!({ "body": body }),
            ),
            Thing::Check { commit, check } => {
                let (status, conclusion) = words(check.outcome);
                let mut body = json!({
                    "name": check.name, "external_id": check.id, "status": status,
                    "output": {"title": check.title, "summary": check.summary},
                });
                if let Some(c) = conclusion {
                    body["conclusion"] = c.into();
                }
                if id.is_none() {
                    body["head_sha"] = (*commit).into();
                }
                (Need::WriteChecks, "/check-runs".into(), id.map(|id| format!("/check-runs/{id}")), body)
            }
            Thing::Pull { head, base, title, body } => (
                Need::WritePulls,
                "/pulls".into(),
                None,
                json!({"head": head, "base": base, "title": title, "body": body}),
            ),
        };
        match (id, update) {
            (None, _) => Some(Write { need, method: "POST", url: self.url(repo, &create), body }),
            (_, Some(path)) => Some(Write { need, method: "PATCH", url: self.url(repo, &path), body }),
            _ => None,
        }
    }

    /// One write in its turn. `creates` is the name of what it makes: if the answer gets lost, the
    /// queue remembers that it may exist. That is noted before the request, because the caller may
    /// stop waiting at any moment.
    async fn write(
        &self,
        q: &mut Queue,
        creates: Option<&str>,
        repo: &Repo,
        w: Write,
    ) -> Result<Json, Fault> {
        let mut again = true;
        loop {
            self.rest().await?;
            let token = self.sign_in(repo, w.need).await?;
            self.my_turn(q).await?;
            let now = self.clock.now();
            q.times.push_back(now);
            q.last = Some(now);
            if let Some(name) = creates {
                q.unclear.retain(|_, at| now.saturating_sub(*at) < SETTLE_MS);
                q.unclear.insert(name.into(), now);
            }
            let a = self.http.send(w.method, &w.url, text(&token), None, Some(w.body.to_string())).await;
            q.last = Some(self.clock.now());
            let r = match a {
                Ok(a) if a.status == 401 && again => {
                    again = false;
                    self.forget(repo, w.need).await;
                    continue;
                }
                Ok(a) => self.judge(&a, true).and_then(|()| read(&a)),
                Err(Broken::NotSent(e)) => Err(Fault::new("Unavailable", e)),
                Err(Broken::Unclear(e)) => Err(unclear(SETTLE_MS, &e)),
            };
            // An answer that says yes or no settles it. One that cannot be read does not.
            if let Some(name) = creates
                && !r.as_ref().is_err_and(|f| matches!(f.code.as_str(), "Unclear" | "Unreadable"))
            {
                q.unclear.remove(name);
            }
            return r;
        }
    }
    async fn my_turn(&self, q: &mut Queue) -> Result<(), Fault> {
        loop {
            let now = self.clock.now();
            q.times.retain(|t| now.saturating_sub(*t) < HOUR_MS);
            let pace = q.last.map_or(0, |l| PACE_MS.saturating_sub(now.saturating_sub(l)));
            let full = q.times.len().checked_sub(self.options.writes_per_hour.max(1));
            let hour = full.map_or(0, |i| HOUR_MS.saturating_sub(now.saturating_sub(q.times[i])));
            let pace = if self.off(Protection::Pace) { 0 } else { pace };
            let hour = if self.off(Protection::Hour) { 0 } else { hour };
            if pace.max(hour) == 0 {
                return Ok(());
            }
            self.wait(pace.max(hour), "our own limit of writes to GitHub is reached").await?;
        }
    }

    // ---- Waiting when GitHub asks for it ----

    async fn rest(&self) -> Result<(), Fault> {
        loop {
            let left = self.asked.lock().unwrap().until.saturating_sub(self.clock.now());
            if left == 0 || self.off(Protection::Obey) {
                return Ok(());
            }
            self.wait(left, "GitHub asks us to wait").await?;
        }
    }
    async fn wait(&self, ms: u64, why: &str) -> Result<(), Fault> {
        if ms > self.options.wait_ms {
            return Err(throttled(ms, why));
        }
        self.clock.sleep(ms).await;
        Ok(())
    }
    /// Reads the limits in an answer. A fault: this request was refused because of them.
    fn listen(&self, a: &Answer, write: bool) -> Result<(), Fault> {
        let now = self.clock.now();
        let empty = a.number("x-ratelimit-remaining") == Some(0);
        // The clocks may differ. A time that is over already means: soon, but not at once.
        let reset = a.number("x-ratelimit-reset").map_or(60, |r| r.saturating_sub(now / 1000).clamp(5, 3600));
        let after = a.number("retry-after");
        let refused = a.status == 429
            || a.status == 403
                && (empty || after.is_some() || complaint(a).to_lowercase().contains("rate limit"));
        let mut asked = self.asked.lock().unwrap();
        let strikes = &mut asked.strikes[write as usize];
        let seconds = match (refused, after) {
            (false, _) => {
                if a.status < 400 {
                    *strikes = 0;
                }
                if !empty {
                    return Ok(());
                }
                reset
            }
            (true, after) => {
                let grown = 60u64 << (*strikes).min(6);
                let first = *strikes == 0;
                *strikes += 1;
                match after {
                    Some(s) if first => s.clamp(1, 3600),
                    Some(s) => s.max(grown).min(3600),
                    None if empty => reset,
                    None => grown.min(3600),
                }
            }
        };
        asked.until = asked.until.max(now + seconds * 1000);
        if refused { Err(throttled(seconds * 1000, "GitHub asks us to wait")) } else { Ok(()) }
    }
    fn judge(&self, a: &Answer, write: bool) -> Result<(), Fault> {
        self.listen(a, write)?;
        let why = || format!("GitHub said: {} ({})", complaint(a), a.status);
        Err(match a.status {
            200..300 | 304 => return Ok(()),
            401 => Fault::new("SignIn", why()).fix("check the App ID, its private key and the clock"),
            403 => Fault::new("NotAllowed", why()).fix("check the permissions of the GitHub App"),
            404 | 410 => Fault::new("NotFound", why()).fix("is the GitHub App installed on this repository?"),
            500.. if write => unclear(SETTLE_MS, &why()),
            500.. => Fault::new("Unavailable", why()),
            _ => Fault::new("Refused", why()),
        })
    }

    // ---- Signing in ----

    async fn sign_in(&self, repo: &Repo, need: Need) -> Result<Arc<Hidden>, Fault> {
        let mut doors = self.doors.lock().await;
        let now = self.clock.now();
        let key = (repo.clone(), need);
        let fresh = |t: &&Token| now + SPARE_MS < t.ends || self.off(Protection::RefreshEarly);
        if let Some(t) = doors.tokens.get(&key).filter(fresh) {
            return Ok(t.text.clone());
        }
        let app = self.signer.token(&self.app.to_string(), now / 1000).await?;
        let as_app = async |method, url: String, body: Option<Json>| {
            match self.http.send(method, &url, &app, None, body.map(|b| b.to_string())).await {
                Ok(a) => self.judge(&a, false).map(|()| a),
                // Nothing comes from a token that nobody received.
                Err(Broken::NotSent(e) | Broken::Unclear(e)) => Err(Fault::new("Unavailable", e)),
            }
        };
        let id = match doors.installations.get(repo) {
            Some(id) => *id,
            None => {
                let a = as_app("GET", self.url(repo, "/installation"), None).await?;
                read::<RawId>(&a)?.id
            }
        };
        doors.installations.insert(repo.clone(), id);
        let url = format!("{}/app/installations/{id}/access_tokens", self.http.base);
        let body = json!({"repositories": [repo.name()], "permissions": need.permissions()});
        let a = as_app("POST", url, Some(body)).await.inspect_err(|f| {
            if f.code == "NotFound" {
                doors.installations.remove(repo); // Removed and installed again: it has a new number.
            }
        })?;
        let t: RawToken = read(&a)?;
        let text = Arc::new(Hidden::new(t.token.into_bytes()));
        doors.tokens.insert(key, Token { text: text.clone(), ends: time(&t.expires_at)? });
        Ok(text)
    }
    async fn forget(&self, repo: &Repo, need: Need) {
        self.doors.lock().await.tokens.remove(&(repo.clone(), need));
    }

    // ---- One address, or all pages of a list ----

    fn url(&self, repo: &Repo, path: &str) -> String {
        format!("{}/repos/{repo}{path}", self.http.base)
    }
    async fn all<T, P: Serialize + DeserializeOwned>(
        &self,
        repo: &Repo,
        path: &str,
        items: fn(P) -> Vec<T>,
    ) -> Result<Vec<T>, Fault> {
        let mut all = vec![];
        let mut next = Some(self.url(repo, path));
        for _ in 0..PAGES {
            let Some(url) = next else { return Ok(all) };
            let (page, then) = self.get::<P>(repo, url).await?;
            all.extend(items(page));
            next = then;
        }
        match next {
            None => Ok(all),
            Some(_) => Err(Fault::new("TooMany", "this list has more than 10,000 entries")),
        }
    }
    /// The content, and the address of the next page. What did not change costs GitHub and us nearly nothing.
    async fn get<T: Serialize + DeserializeOwned>(
        &self,
        repo: &Repo,
        url: String,
    ) -> Result<(T, Option<String>), Fault> {
        let mut at = url;
        let (mut moves, mut again) = (0, true);
        loop {
            self.rest().await?;
            let token = self.sign_in(repo, Need::Read).await?;
            let known = self.pages.lock().unwrap().known.get(&at).cloned();
            let known = known.filter(|_| !self.off(Protection::Etag));
            let etag = known.as_ref().map(|k| k.0.as_str());
            let a = match self.http.send("GET", &at, text(&token), etag, None).await {
                Ok(a) => a,
                Err(Broken::NotSent(e) | Broken::Unclear(e)) => return Err(Fault::new("Unavailable", e)),
            };
            match a.status {
                401 if again => {
                    again = false;
                    self.forget(repo, Need::Read).await;
                    continue;
                }
                301 | 302 | 307 | 308 if moves < 3 => {
                    moves += 1;
                    at = a.header("location").unwrap_or_default().into();
                    continue;
                }
                _ => self.judge(&a, false)?,
            }
            let (content, next) = match known {
                Some((_, text, next, _)) if a.status == 304 => {
                    (serde_json::from_str(&text).map_err(|_| unreadable())?, next)
                }
                _ => (read::<T>(&a)?, a.header("link").and_then(next_page)),
            };
            if let (200, Some(etag)) = (a.status, a.header("etag")) {
                let text = serde_json::to_string(&content).map_err(|_| unreadable())?;
                self.pages.lock().unwrap().keep(at, etag, text, next.clone());
            }
            return Ok((content, next));
        }
    }
}
impl Pages {
    fn keep(&mut self, url: String, etag: &str, text: String, next: Option<String>) {
        self.uses += 1;
        self.known.insert(url, (etag.into(), text, next, self.uses));
        if self.known.len() > REMEMBER
            && let Some(old) = self.known.iter().min_by_key(|(_, k)| k.3).map(|(u, _)| u.clone())
        {
            self.known.remove(&old);
        }
    }
}

struct Write {
    need: Need,
    method: &'static str,
    url: String,
    body: Json,
}

#[derive(Serialize, Deserialize)]
struct RawId {
    id: u64,
}
#[derive(Serialize, Deserialize)]
struct RawRepo {
    private: Option<bool>,
}
#[derive(Deserialize)]
struct RawToken {
    token: String,
    expires_at: String,
}
#[derive(Serialize, Deserialize)]
struct RawFile {
    filename: String,
    previous_filename: Option<String>,
}
#[derive(Serialize, Deserialize)]
struct RawComment {
    id: u64,
    body: Option<String>,
    performed_via_github_app: Option<RawId>,
}
#[derive(Serialize, Deserialize)]
struct RawRuns {
    check_runs: Vec<RawRun>,
}
#[derive(Serialize, Deserialize)]
struct RawRun {
    id: u64,
    external_id: Option<String>,
    status: String,
    conclusion: Option<String>,
    output: RawOutput,
    app: Option<RawId>,
}
#[derive(Serialize, Deserialize)]
struct RawOutput {
    title: Option<String>,
    summary: Option<String>,
}
#[derive(Serialize, Deserialize)]
struct RawUser {
    login: String,
}
#[derive(Serialize, Deserialize)]
struct RawSide {
    sha: String,
    #[serde(rename = "ref")]
    name: String,
    repo: Option<RawId>,
}
#[derive(Serialize, Deserialize)]
struct RawPull {
    number: u64,
    title: String,
    state: String,
    head: RawSide,
    base: RawSide,
    user: Option<RawUser>,
    updated_at: String,
    merged_at: Option<String>,
    merge_commit_sha: Option<String>,
}
impl RawPull {
    fn pull(self) -> Result<Pull, Fault> {
        let same = matches!((&self.head.repo, &self.base.repo), (Some(h), Some(b)) if h.id == b.id);
        let merged = self.merged_at.is_some();
        Ok(Pull {
            number: self.number,
            title: self.title,
            head: self.head.sha,
            branch: self.head.name,
            base: self.base.name,
            fork: !same,
            author: self.user.map(|u| u.login).unwrap_or_default(),
            changed_ms: time(&self.updated_at)?,
            open: self.state == "open",
            merged,
            merge_commit: self.merge_commit_sha.filter(|_| merged),
        })
    }
}

fn words(o: Outcome) -> (&'static str, Option<&'static str>) {
    match o {
        Outcome::Waiting => ("in_progress", None),
        Outcome::Success => ("completed", Some("success")),
        Outcome::Failure => ("completed", Some("failure")),
    }
}
/// GitHub may change line ends and the space around a text. That is no reason to write again.
fn same(a: &str, b: &str) -> bool {
    a.replace("\r\n", "\n").trim() == b.replace("\r\n", "\n").trim()
}
fn text(t: &Hidden) -> &str {
    std::str::from_utf8(t.reveal()).unwrap_or_default()
}
fn unreadable() -> Fault {
    Fault::new("Unreadable", "GitHub gave an answer that cannot be read")
}
fn read<T: DeserializeOwned>(a: &Answer) -> Result<T, Fault> {
    serde_json::from_slice(&a.body).map_err(|_| unreadable())
}
fn complaint(a: &Answer) -> String {
    let j: Json = serde_json::from_slice(&a.body).unwrap_or_default();
    let text = j["message"].as_str().unwrap_or("no reason given");
    text.chars().filter(|c| !c.is_control()).take(200).collect()
}
fn time(s: &str) -> Result<u64, Fault> {
    let t: jiff::Timestamp = s.parse().map_err(|_| unreadable())?;
    Ok(t.as_millisecond().max(0) as u64)
}
/// `<https://…?page=2>; rel="next", <…>; rel="last"`
fn next_page(link: &str) -> Option<String> {
    let part = link.split(',').find(|p| p.contains("rel=\"next\""))?;
    Some(part.split_once('<')?.1.split_once('>')?.0.into())
}
fn encode(s: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.~".contains(&b);
    s.bytes().map(|b| if plain(b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}
