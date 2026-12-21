//! `Promotion`: a new version goes from group to group, over several installations.
//!
//! There is no leader. Whoever is first to write the branch of a run is its home and decides one
//! step after the other. Each installation raises its own pins, judges its own health, and answers
//! on its own branch. `drive` is the whole decision, without side effects.
//!
//! No answer is an answer of its own: a run that nobody answers stops, and never goes on.
use crate::{
    builtin::Context,
    compile::compile,
    db::{PromotedRow, RolloutRow, SourceRow, View, WatchRow},
    exchange::{Pins, Raise, Raised},
    sync::Syncer,
};
use kermanich_model::{Object, State, Value, units};
use kermanich_proto::{
    Fault,
    change::{Asked, AskedFrom, ClaimKind, Phase, RunView, Step},
    exchange::{
        Ask, Branch, Exchange, Files, PlanFile, RequestFile, ResultFile, RunFile, Status, TargetStatus,
        Written, installation_branch, run_branch,
    },
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
};

/// A home that did not decide something for so long has gone.
pub const SILENT_MS: u64 = 600_000;

/// What a run does, copied into it at the start: a later change of the files does not reach it.
/// A run that was over when we last saw it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EndedRow {
    #[serde(skip)]
    pub rev: u64,
    pub run: String,
    /// Until then a request in it could still look open.
    pub until: u64,
}
impl crate::db::Row for EndedRow {
    const TABLE: kermanich_store::Table = "ended";
    fn key(&self) -> String {
        self.run.clone()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Recipe {
    pub repository: String,
    pub package: String,
    pub groups: Vec<Group>,
    pub watch_ms: u64,
    pub deadline_ms: u64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub name: String,
    pub policy: String,
    /// Folder and installation.
    pub targets: BTreeMap<String, String>,
}
impl Group {
    fn installations(&self) -> Vec<String> {
        self.targets.values().cloned().collect::<BTreeSet<_>>().into_iter().collect()
    }
}

/// One protection switched off, for tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    /// No answer by the deadline stops the run.
    SilenceStops,
    /// The next group only after the previous one was healthy.
    HealthFirst,
    /// Results of somebody else's branch do not count.
    OwnBranchOnly,
    /// Nothing that somebody else wrote is signed by us.
    SignOnlyOwn,
    /// The home must have signed the run.
    HomeSigns,
    /// The branch must still be as it was read.
    Unchanged,
    /// Only a home that was silent for long is replaced.
    Patience,
}
#[cfg(test)]
thread_local! {
    pub static OFF: std::cell::Cell<Option<Rule>> = const { std::cell::Cell::new(None) };
}
fn on(_r: Rule) -> bool {
    #[cfg(test)]
    return OFF.with(std::cell::Cell::get) != Some(_r);
    #[cfg(not(test))]
    true
}

pub fn stopped(p: Phase) -> bool {
    p.is_over() || p == Phase::Unknown
}

/// The next state of a run, or `None` while there is nothing to decide.
pub fn drive(
    run: &RunFile,
    r: &Recipe,
    result: &dyn Fn(&str, u64) -> Option<ResultFile>,
    now: u64,
) -> Option<RunFile> {
    if stopped(run.phase) {
        return None;
    }
    let mut run = run.clone();
    if let Some(q) = run.requests.last_mut().filter(|q| q.outcome.is_none()) {
        let (phase, text) = answered(q, result, now)?;
        q.outcome = Some(phase);
        if phase != Phase::Done {
            (run.phase, run.text) = (phase, format!("{}: {text}", q.step));
            return Some(run);
        }
    }
    let n = run.requests.len();
    let per_group = if on(Rule::HealthFirst) { 2 } else { 1 };
    let Some(g) = r.groups.get(n / per_group) else {
        (run.phase, run.text) = (Phase::Done, "every group has it and is healthy".into());
        return Some(run);
    };
    let commit = run.inputs.get("commit").and_then(Value::as_text).unwrap_or_default().to_owned();
    let targets: Vec<String> = g.targets.keys().cloned().collect();
    let package = r.package.clone();
    let (step, ask, time) = if n.is_multiple_of(per_group) {
        let (repository, policy) = (r.repository.clone(), g.policy.clone());
        (format!("raise {}", g.name), Ask::RaisePin { repository, package, commit, targets, policy }, 0)
    } else {
        let repository = r.repository.clone();
        let ask = Ask::Healthy { repository, package, commit, targets, for_ms: r.watch_ms };
        (format!("watch {}", g.name), ask, r.watch_ms)
    };
    run.number += 1;
    run.requests.push(RequestFile {
        number: run.number,
        step,
        to: g.installations(),
        ask,
        asked_at: now,
        deadline: now + time + r.deadline_ms,
        outcome: None,
    });
    Some(run)
}
/// What the answers to one request come to.
fn answered(
    q: &RequestFile,
    result: &dyn Fn(&str, u64) -> Option<ResultFile>,
    now: u64,
) -> Option<(Phase, String)> {
    let mut missing = vec![];
    for i in &q.to {
        match result(i, q.number) {
            None => missing.push(i.as_str()),
            Some(x) if x.phase != Phase::Done => return Some((Phase::Failed, format!("{i}: {}", x.text))),
            Some(_) => {}
        }
    }
    if missing.is_empty() {
        return Some((Phase::Done, String::new()));
    }
    if now <= q.deadline {
        return None;
    }
    if !on(Rule::SilenceStops) {
        return Some((Phase::Done, String::new()));
    }
    Some((Phase::Unknown, format!("no answer from {}", missing.join(", "))))
}

/// A reference such as `@shop` needs none of this: labels are unique within a namespace.
fn what(v: &View, o: &Object) -> String {
    format!("{} {}", v.path(&o.namespace), o.label())
}

pub struct Promoter {
    pub c: Context,
    pub syncer: Arc<Syncer>,
    pub exchange: Arc<dyn Exchange>,
    pub pins: Arc<dyn Pins>,
    /// Branches as they were read last.
    known: Mutex<BTreeMap<String, Branch>>,
    /// No state repository: nobody wants to know our state.
    pub alone: bool,
    /// Our state as of a revision of the store. To work it out takes time with ten thousand objects.
    state: Mutex<(u64, Vec<TargetStatus>)>,
    /// Plans of pull requests for the others, by file. `None`: not known yet after a start.
    plans: Mutex<Option<Files>>,
    /// Why the exchange cannot be reached.
    pub trouble: Mutex<Option<String>>,
    one: tokio::sync::Mutex<()>,
    /// Something could not be written, so what is there has to be read again.
    unsure: AtomicBool,
}

const RUN: &str = "run.yaml";
fn yaml<T: Serialize>(t: &T) -> Vec<u8> {
    let v = Value::from_typed(t).expect("these are plain data");
    kermanich_file::write(&v, None).into_bytes()
}
fn parse<T: DeserializeOwned>(file: &str, b: &[u8]) -> Option<T> {
    kermanich_file::parse(file, b).ok()?.first()?.value.parse().ok()
}
/// Only its home may speak for a run.
fn run_of(branch: &str, b: &Branch) -> Option<RunFile> {
    let r: RunFile = parse(RUN, b.files.get(RUN)?)?;
    let signed = b.by.as_ref() == Some(&r.home) || !on(Rule::HomeSigns);
    (signed && run_branch(&r.id) == branch).then_some(r)
}
fn result_file(run: &str, number: u64) -> String {
    format!("results/{run}/{number}.yaml")
}

impl Promoter {
    pub fn new(
        c: Context,
        syncer: Arc<Syncer>,
        exchange: Arc<dyn Exchange>,
        pins: Arc<dyn Pins>,
        alone: bool,
    ) -> Promoter {
        Promoter {
            c,
            syncer,
            exchange,
            pins,
            known: Mutex::default(),
            alone,
            state: Mutex::default(),
            plans: Mutex::default(),
            trouble: Mutex::default(),
            one: Default::default(),
            unsure: AtomicBool::new(false),
        }
    }
    /// What the next writing gives to the others.
    pub fn plans(&self, files: BTreeMap<String, PlanFile>) {
        *self.plans.lock().unwrap() = Some(files.into_iter().map(|(k, f)| (k, yaml(&f))).collect());
    }
    /// Only what an installation says about itself.
    pub fn plan_of(&self, installation: &str, file: &str) -> Option<PlanFile> {
        let text = if installation == self.me() {
            self.plans.lock().unwrap().as_ref()?.get(file)?.clone()
        } else {
            let known = self.known.lock().unwrap();
            let b = known.get(&installation_branch(installation))?;
            if b.by.as_deref() != Some(installation) {
                return None;
            }
            b.files.get(file)?.clone()
        };
        parse::<PlanFile>(file, &text).filter(|p| p.installation == installation)
    }
    fn me(&self) -> &str {
        &self.c.installation
    }
    /// All runs that can be trusted.
    pub fn runs(&self) -> BTreeMap<String, RunFile> {
        let known = self.known.lock().unwrap();
        known.iter().filter_map(|(k, b)| run_of(k, b)).map(|r| (r.id.clone(), r)).collect()
    }
    /// Two installations can begin runs for two commits at the same moment. The older one goes first,
    /// and the other one has asked for nothing yet.
    fn turn(r: &RunFile, all: &BTreeMap<String, RunFile>) -> bool {
        !all.values()
            .any(|x| x.what == r.what && !stopped(x.phase) && (x.started, &x.id) < (r.started, &r.id))
    }
    fn result(&self, installation: &str, run: &str, number: u64) -> Option<ResultFile> {
        let known = self.known.lock().unwrap();
        let b = known.get(&installation_branch(installation))?;
        if b.by.as_deref() != Some(installation) && on(Rule::OwnBranchOnly) {
            return None;
        }
        let file = result_file(run, number);
        let r: ResultFile = parse(&file, b.files.get(&file)?)?;
        (r.run == run && r.number == number).then_some(r)
    }
    /// Reads what has changed. Without it nothing is decided.
    async fn refresh(&self) -> Result<(), Fault> {
        let heads = self.exchange.changes("").await?;
        self.known.lock().unwrap().retain(|k, _| heads.contains_key(k));
        for (branch, at) in heads {
            if self.known.lock().unwrap().get(&branch).is_some_and(|b| b.at == at) {
                continue;
            }
            if !branch.starts_with("run/") && !branch.starts_with("installation/") {
                continue;
            }
            if let Some(b) = self.exchange.read(&branch).await? {
                self.known.lock().unwrap().insert(branch, b);
            }
        }
        Ok(())
    }
    /// `true`: it is written, and what we know is what is there.
    async fn write(&self, branch: &str, files: Files, message: &str) -> bool {
        let mut old = self.known.lock().unwrap().get(branch).map(|b| b.at.clone());
        if !on(Rule::Unchanged) {
            old = self.exchange.read(branch).await.ok().flatten().map(|b| b.at);
        }
        let written = self.exchange.write_if_unchanged(branch, old.as_deref(), &files, message).await;
        if let Written::Yes { at } = written {
            let (by, time) = (Some(self.me().to_owned()), self.c.db.world.now());
            self.known.lock().unwrap().insert(branch.into(), Branch { at, files, by, time });
            return true;
        }
        // Somebody was faster, or nobody knows. Either way it is read again before anything else.
        self.known.lock().unwrap().remove(branch);
        self.unsure.store(true, SeqCst);
        false
    }
    async fn write_run(&self, r: &RunFile, message: &str) -> bool {
        self.write(&run_branch(&r.id), Files::from([(RUN.into(), yaml(r))]), message).await
    }

    pub async fn tick(&self) {
        if self.alone && self.promotions(&self.c.db.view()).is_empty() && self.runs().is_empty() {
            return;
        }
        let _one = self.one.lock().await;
        if let Err(f) = self.refresh().await {
            *self.trouble.lock().unwrap() = Some(f.text);
            return;
        }
        *self.trouble.lock().unwrap() = None;
        self.serve().await;
        self.decide().await;
        // A run that we cannot see now must not be overtaken by a second one.
        if self.unsure.swap(false, SeqCst) && self.refresh().await.is_err() {
            return;
        }
        self.start().await;
        self.remember().await;
    }

    // ---- as one of the installations ----

    fn own(&self, branch: &str) -> Option<Branch> {
        let b = self.known.lock().unwrap().get(branch).cloned()?;
        (b.by.as_deref() == Some(self.me()) || !on(Rule::SignOnlyOwn)).then_some(b)
    }

    /// Notes which runs have ended, for longer than any request in them can be open.
    async fn remember_ends(&self, runs: &BTreeMap<String, RunFile>) {
        let (v, now) = (self.c.db.view(), self.c.db.world.now());
        let mut tx = self.c.db.tx("core");
        for r in runs.values().filter(|r| stopped(r.phase) && v.row::<EndedRow>(&r.id).is_none()) {
            let until = r.requests.iter().map(|q| q.deadline).max().unwrap_or(0).max(now) + 86_400_000;
            tx.put(EndedRow { rev: 0, run: r.id.clone(), until });
        }
        for old in v.rows::<EndedRow>("").into_iter().filter(|e| e.until < now && !runs.contains_key(&e.run))
        {
            tx.drop_row(old);
        }
        if !tx.is_empty() {
            let _ = self.c.db.commit(tx).await; // The next turn writes it.
        }
    }

    /// Does what homes ask of us, and writes the answers with our state in one commit.
    async fn serve(&self) {
        let branch = installation_branch(self.me());
        // Only what we have signed ourselves. Anything else on our branch is replaced, because with the
        // next write we would sign it.
        let old = self.own(&branch).map(|b| b.files).unwrap_or_default();
        let mut files = old.clone();
        let runs = self.runs();
        self.remember_ends(&runs).await;
        let (v, now) = (self.c.db.view(), self.c.db.world.now());
        // An old commit has a good signature as well. What was over once does not begin again.
        let over = |r: &RunFile| v.row::<EndedRow>(&r.id).is_some();
        for r in runs.values().filter(|r| !stopped(r.phase) && !over(r) && Self::turn(r, &runs)) {
            let open = |q: &&RequestFile| q.outcome.is_none() && q.deadline >= now;
            for q in r.requests.iter().filter(open).filter(|q| q.to.iter().any(|t| t == self.me())) {
                let file = result_file(&r.id, q.number);
                if files.contains_key(&file) {
                    continue;
                }
                if let Some((phase, text)) = self.answer(r, q).await {
                    let at = self.c.db.world.now();
                    let x = ResultFile { run: r.id.clone(), number: q.number, phase, text, at };
                    files.insert(file, yaml(&x));
                }
            }
        }
        // A run that is over needs its answers no more. One that we cannot see now may come back.
        files.retain(|k, _| {
            let run = k.strip_prefix("results/").and_then(|k| k.split('/').next());
            run.and_then(|r| runs.get(r)).is_none_or(|r| !stopped(r.phase))
        });
        if let Some(plans) = self.plans.lock().unwrap().clone() {
            files.retain(|k, _| !k.starts_with("plans/"));
            files.extend(plans);
        }
        let status = Status { installation: self.me().into(), targets: self.targets() };
        files.insert("status.yaml".into(), yaml(&status));
        if files != old {
            self.write(&branch, files, "what is here now").await;
        }
    }
    /// `None`: not known yet.
    async fn answer(&self, r: &RunFile, q: &RequestFile) -> Option<(Phase, String)> {
        let now = self.c.db.world.now();
        match &q.ask {
            Ask::RaisePin { repository, package, commit, targets, policy } => {
                let pins = self.pins.read(repository, package, targets, None).await;
                let mine: Vec<String> = match pins {
                    Ok(p) => {
                        p.into_iter().filter(|(_, p)| p.installation == self.me()).map(|x| x.0).collect()
                    }
                    Err(f) if f.code == "NotAllowed" => return Some((Phase::Failed, f.text)),
                    Err(_) => return None,
                };
                if mine.is_empty() {
                    return Some((Phase::Failed, "none of these targets is ours".into()));
                }
                let raise = Raise {
                    repository,
                    package,
                    folders: &mine,
                    commit,
                    pull_request: policy == "pullRequest",
                    run: &r.id,
                };
                match self.pins.raise(raise).await {
                    Ok(Raised::Yes) => {
                        // Only so that nobody waits half a minute.
                        self.syncer.look().await;
                        Some((Phase::Done, String::new()))
                    }
                    Ok(Raised::Never(why)) => Some((Phase::Failed, why)),
                    Ok(Raised::Waits(_)) | Err(_) => None,
                }
            }
            Ask::Healthy { repository, package, commit, targets, for_ms } => {
                let v = self.c.db.view();
                let key = format!("{}/{}", r.id, q.number);
                let row = v.row::<WatchRow>(&key);
                let found = self.healthy(&v, (repository, package), commit, targets).await;
                let mut tx = self.c.db.tx("core");
                let out = match (found, row) {
                    (Err((true, why)), _) => Some((Phase::Failed, why)),
                    (Err((false, _)), Some(row)) => {
                        tx.drop_row(row);
                        None
                    }
                    (Err((false, _)), None) => None,
                    (Ok(()), None) => {
                        tx.put(WatchRow { rev: 0, key, since: now });
                        None
                    }
                    // While we did not run, nobody watched.
                    (Ok(()), Some(w)) if now - w.since.max(self.c.up_since) >= *for_ms => {
                        Some((Phase::Done, String::new()))
                    }
                    (Ok(()), Some(_)) => None,
                };
                if !tx.is_empty() {
                    let _ = self.c.db.commit(tx).await;
                }
                out
            }
        }
    }
    /// `Err((true, …))`: it will not become healthy by itself.
    async fn healthy(
        &self,
        v: &View,
        (repository, package): (&str, &str),
        commit: &str,
        targets: &[String],
    ) -> Result<(), (bool, String)> {
        let sources = v.rows::<SourceRow>("");
        let mine: Vec<&SourceRow> =
            sources.iter().filter(|s| s.repository == repository && targets.contains(&s.folder)).collect();
        if mine.is_empty() {
            return Err((false, "none of these targets is applied here".into()));
        }
        // One that is ours and was never applied has no row, and is not healthy either.
        let pins = self.pins.read(repository, package, targets, None).await.map_err(|f| (false, f.text))?;
        let ours = |p: &crate::exchange::Pin| p.installation == self.me();
        if let Some((f, _)) = pins.iter().find(|(f, p)| ours(p) && !mine.iter().any(|s| s.folder == **f)) {
            return Err((false, format!("{f} was never applied here")));
        }
        let state = self.syncer.state();
        for s in mine {
            let at = state.get(&(s.repository.clone(), s.folder.clone())).cloned().unwrap_or_default();
            if at.state != "Applied" || at.seen.is_empty() {
                return Err((false, format!("{} is not applied: {}", s.folder, at.text)));
            }
            let folder = [s.folder.clone()];
            let pins = self.pins.read(&s.repository, package, &folder, Some(&at.seen)).await;
            let pin = pins.map_err(|f| (false, f.text))?.remove(&s.folder);
            if pin.and_then(|p| p.commit).as_deref() != Some(commit) {
                return Err((false, format!("{} does not have this version yet", s.folder)));
            }
            self.objects_healthy(v, s)?;
        }
        Ok(())
    }
    fn objects_healthy(&self, v: &View, s: &SourceRow) -> Result<(), (bool, String)> {
        for o in v.of_target(&s.target) {
            // The promotion itself says that its last run failed. That must not stop the next one.
            if o.state == State::Detached || o.kind == "Promotion" {
                continue;
            }
            let label = o.label();
            if o.kind == "Service" && o.state == State::Wanted {
                let wanted =
                    compile(v, &o, &self.c.installation).map_err(|b| (false, b.text))?.template.version;
                let row = v.row::<RolloutRow>(o.id.as_str()).unwrap_or_default();
                if let Some(x) = row.rejected.iter().find(|x| x.version == wanted) {
                    return Err((true, format!("{label} went back: {}", x.why)));
                }
                if row.run.is_some() || row.stable.is_none_or(|k| k.version != wanted) {
                    return Err((false, format!("{label} is not stable yet: {}", row.last)));
                }
            }
            if !o.is_ready() {
                let why = o.condition("Ready").map_or_else(String::new, |c| c.text.clone());
                return Err((false, format!("{label}: {why}")));
            }
        }
        Ok(())
    }
    fn targets(&self) -> Vec<TargetStatus> {
        let v = self.c.db.view();
        let mut state = self.state.lock().unwrap();
        if state.0 != v.revision() {
            *state = (v.revision(), self.targets_now(&v));
        }
        state.1.clone()
    }
    fn targets_now(&self, v: &View) -> Vec<TargetStatus> {
        let before: Status = {
            let b = self.own(&installation_branch(self.me()));
            b.and_then(|b| parse("status.yaml", b.files.get("status.yaml")?)).unwrap_or_default()
        };
        let one = |s: &SourceRow| {
            let mut t = TargetStatus {
                folder: s.folder.clone(),
                commit: s.commit.clone(),
                since: s.at,
                ..TargetStatus::default()
            };
            t.health = match self.objects_healthy(v, s) {
                _ if s.detached => "detached",
                Ok(()) => "healthy",
                Err((true, _)) => "broken",
                Err((false, _)) => "changing",
            }
            .into();
            for o in v.of_target(&s.target).iter().filter(|o| o.kind == "Service") {
                t.namespace = v.path(&o.namespace);
                let Some(r) = v.row::<RolloutRow>(o.id.as_str()) else { continue };
                r.stable.into_iter().for_each(|k| drop(t.versions.insert(o.label(), k.version)));
                r.rejected.last().into_iter().for_each(|x| drop(t.rejected.insert(o.label(), x.why.clone())));
            }
            // The time changes only together with something else.
            let old = before.targets.iter().find(|b| b.folder == t.folder);
            if let Some(b) = old {
                let since = std::mem::replace(&mut t.since, b.since);
                if t != *b {
                    t.since = if t.health == b.health { since } else { self.c.db.world.now() };
                }
            }
            t
        };
        v.rows::<SourceRow>("").iter().filter(|s| !s.repository.is_empty()).map(one).collect()
    }

    // ---- as a home ----

    fn promotions(&self, v: &View) -> Vec<Object> {
        v.of_kind("Promotion").into_iter().filter(|o| o.state == State::Wanted).collect()
    }
    async fn decide(&self) {
        let v = self.c.db.view();
        let now = self.c.db.world.now();
        let here: BTreeMap<String, Object> =
            self.promotions(&v).into_iter().map(|o| (what(&v, &o), o)).collect();
        let runs = self.runs();
        for r in runs.values().filter(|r| !stopped(r.phase) && Self::turn(r, &runs)) {
            // Workflow runs decide about their own requests, and only their installation can.
            let Ok(recipe) = r.definition.parse::<Recipe>() else { continue };
            let o = here.get(&r.what);
            let paused = o.is_some_and(|o| {
                v.claims(&o.id, now).iter().any(|c| matches!(c.0, ClaimKind::Pause | ClaimKind::Freeze))
            });
            if paused {
                continue;
            }
            let result = |i: &str, n: u64| self.result(i, &r.id, n);
            let Some(mut next) = drive(r, &recipe, &result, now) else { continue };
            if r.home != self.me() {
                // Only an installation with the same `Promotion` may take its place.
                if o.is_none() || (now < self.due(r) + SILENT_MS && on(Rule::Patience)) {
                    continue;
                }
                (next.home, next.term) = (self.me().into(), r.term + 1);
            }
            let text = format!("{}: {:?} {}", next.what, next.phase, next.text);
            self.write_run(&next, &text).await;
        }
    }
    /// Since when its home could have decided something.
    fn due(&self, r: &RunFile) -> u64 {
        let written = self.known.lock().unwrap().get(&run_branch(&r.id)).map_or(0, |b| b.time);
        let Some(q) = r.requests.last().filter(|q| q.outcome.is_none()) else { return written };
        let at: Vec<Option<ResultFile>> = q.to.iter().map(|i| self.result(i, &r.id, q.number)).collect();
        let last = match at.iter().flatten().map(|x| x.at).max() {
            Some(last) if at.iter().all(Option::is_some) => last,
            Some(_) if at.iter().flatten().any(|x| x.phase != Phase::Done) => {
                at.iter().flatten().filter(|x| x.phase != Phase::Done).map(|x| x.at).min().unwrap_or(0)
            }
            _ => q.deadline,
        };
        last.max(written)
    }

    /// The groups of a `TargetSet`, with the installation of each target.
    pub async fn recipe(&self, v: &View, set: &Object, p: &Object) -> Result<Recipe, Fault> {
        let repository = match set.spec.get("repository").and_then(Value::as_text) {
            Some(r) => r.to_owned(),
            None => {
                let s = set.origin.target.as_ref().and_then(|t| v.row::<SourceRow>(t.as_str()));
                s.map(|s| s.repository).filter(|r| !r.is_empty()).ok_or_else(|| {
                    Fault::new("NoRepository", format!("{} does not come from Git", set.label()))
                        .fix("name a `repository`")
                })?
            }
        };
        let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_text).unwrap_or_default().to_owned();
        let package = text(&set.spec, "package").trim_matches('/').to_owned();
        let mut groups = vec![];
        for g in set.spec.get("groups").and_then(Value::as_list).unwrap_or_default() {
            let folders = g.get("targets").and_then(Value::as_list).unwrap_or_default();
            let folders: Vec<String> =
                folders.iter().filter_map(Value::as_text).map(|t| t.trim_matches('/').to_owned()).collect();
            let pins = self.pins.read(&repository, &package, &folders, None).await?;
            groups.push(Group {
                name: text(g, "name"),
                policy: text(g, "policy"),
                targets: pins.into_iter().map(|(f, p)| (f, p.installation)).collect(),
            });
        }
        let time =
            |k: &str, d: u64| p.spec.get(k).and_then(Value::as_text).and_then(units::duration).unwrap_or(d);
        Ok(Recipe {
            repository,
            package,
            groups,
            watch_ms: time("watch", 1_800_000),
            deadline_ms: time("deadline", 7_200_000),
        })
    }
    pub fn set_of(&self, v: &View, p: &Object) -> Option<Object> {
        let label = p.spec.get("targets").and_then(Value::as_text)?;
        v.named(&p.namespace, label).filter(|s| s.kind == "TargetSet")
    }

    async fn start(&self) {
        let v = self.c.db.view();
        let now = self.c.db.world.now();
        for o in self.promotions(&v) {
            let follows = o.spec.get("follow").and_then(Value::as_bool) != Some(false);
            let held =
                v.claims(&o.id, now).iter().any(|c| matches!(c.0, ClaimKind::Pause | ClaimKind::Freeze));
            if follows && !held {
                // What is wrong is said by the status of the object, and tried again.
                let _ = self.first(&v, &o, None, "").await;
            }
        }
    }
    /// For a person: also when there was a run for this commit already.
    pub async fn begin(&self, o: &Object, by: &str) -> Result<String, Fault> {
        let _one = self.one.lock().await;
        self.refresh().await?;
        let again = self.c.db.world.now().to_string();
        self.first(&self.c.db.view(), o, Some(&again), by).await
    }
    /// Starts a run for the newest commit.
    async fn first(&self, v: &View, o: &Object, again: Option<&str>, by: &str) -> Result<String, Fault> {
        let what = what(v, o);
        let runs = self.runs();
        if let Some(r) = runs.values().find(|r| r.what == what && !stopped(r.phase)) {
            return Err(Fault::new("Running", format!("run {} is not over yet", r.id)));
        }
        let Some(set) = self.set_of(v, o) else {
            return Err(Fault::new("NotFound", "its TargetSet does not exist"));
        };
        let recipe = self.recipe(v, &set, o).await?;
        let commit = self.pins.newest(&recipe.repository, &recipe.package).await?;
        // The same in every installation, so that only one of them can begin it.
        let name = Value::text(format!("{what}/{commit}/{}", again.unwrap_or_default())).digest();
        let id = format!("r{}", &name[..11]);
        if runs.contains_key(&id) {
            return Ok(id);
        }
        let folders: Vec<String> = recipe.groups.iter().flat_map(|g| g.targets.keys().cloned()).collect();
        let pins = self.pins.read(&recipe.repository, &recipe.package, &folders, None).await?;
        if again.is_none() && pins.values().all(|p| p.commit.as_ref() == Some(&commit)) {
            return Ok(String::new());
        }
        let now = self.c.db.world.now();
        let run = RunFile {
            id: id.clone(),
            what,
            definition: Value::from_typed(&recipe).map_err(|e| Fault::new("Bug", e.to_string()))?,
            inputs: Value::map([("commit", commit.as_str().into()), ("by", by.into())]),
            home: self.me().into(),
            term: 1,
            phase: Phase::Running,
            text: String::new(),
            number: 0,
            requests: vec![],
            started: now,
        };
        if self.write_run(&run, &format!("{}: {}", run.what, &commit[..commit.len().min(8)])).await {
            Ok(id)
        } else {
            Err(Fault::new("Busy", "another installation began it, or nobody knows")
                .fix("look again in a moment"))
        }
    }

    // ---- for workflow runs, which ask the same questions ----

    /// Asks once per step, and gives the answer when there is one. Can be repeated.
    pub async fn ask(
        &self,
        run: &RunFile,
        step: &str,
        to: Vec<String>,
        ask: Ask,
        deadline: u64,
    ) -> Result<Option<(Phase, String)>, Fault> {
        let _one = self.one.lock().await;
        let now = self.c.db.world.now();
        let mut r = self.runs().remove(&run.id).unwrap_or_else(|| run.clone());
        let Some(q) = r.requests.iter_mut().find(|q| q.step == step) else {
            r.number += 1;
            let number = r.number;
            r.requests.push(RequestFile {
                number,
                step: step.into(),
                to,
                ask,
                asked_at: now,
                deadline,
                outcome: None,
            });
            self.write_run(&r, &format!("{}: {step}", r.what)).await;
            return Ok(None);
        };
        if let Some(p) = q.outcome {
            return Ok(Some((p, String::new())));
        }
        let result = |i: &str, n: u64| self.result(i, &run.id, n);
        let Some((phase, text)) = answered(q, &result, now) else { return Ok(None) };
        q.outcome = Some(phase);
        // Only what is written counts, so that a restart comes to the same answer.
        Ok(self.write_run(&r, &format!("{}: {step} {phase:?}", r.what)).await.then_some((phase, text)))
    }
    pub async fn close(&self, id: &str, phase: Phase, text: &str) {
        let _one = self.one.lock().await;
        let Some(mut r) = self.runs().remove(id).filter(|r| !stopped(r.phase)) else { return };
        (r.phase, r.text) = (phase, text.into());
        self.write_run(&r, &format!("{}: {phase:?}", r.what)).await;
    }

    // ---- for people ----

    /// Keeps the last run of each `Promotion` where its status can show it.
    async fn remember(&self) {
        let v = self.c.db.view();
        let mut tx = self.c.db.tx("core");
        for o in self.promotions(&v) {
            let what = what(&v, &o);
            let runs = self.runs();
            let Some(r) = runs.values().filter(|r| r.what == what).max_by_key(|r| r.started) else {
                continue;
            };
            let old = v.row::<PromotedRow>(o.id.as_str());
            let last = r.requests.last().map(|q| q.step.clone()).unwrap_or_default();
            let new = PromotedRow {
                rev: old.as_ref().map_or(0, |o| o.rev),
                object: o.id.to_string(),
                run: r.id.clone(),
                home: r.home.clone(),
                phase: r.phase,
                step: last,
                text: r.text.clone(),
            };
            if old.as_ref() != Some(&new) {
                tx.put(new);
            }
        }
        if !tx.is_empty() {
            let _ = self.c.db.commit(tx).await;
        }
    }
    /// What every installation said last about its targets, and when. Only from branches that their
    /// owner signed.
    pub fn told(&self) -> Vec<(String, u64, Vec<TargetStatus>)> {
        let mut all = vec![];
        for (k, b) in self.known.lock().unwrap().iter() {
            let Some(name) = k.strip_prefix("installation/") else { continue };
            let status: Option<Status> = b.files.get("status.yaml").and_then(|f| parse("status.yaml", f));
            if let Some(s) = status.filter(|_| b.by.as_deref() == Some(name)) {
                all.push((name.to_owned(), b.time, s.targets));
            }
        }
        all
    }
    pub fn views(&self, of: Option<&str>) -> Vec<RunView> {
        let mut all: Vec<RunFile> =
            self.runs().into_values().filter(|r| of.is_none_or(|o| r.what == o)).collect();
        all.retain(|r| r.definition.parse::<Recipe>().is_ok());
        all.sort_by_key(|r| r.started);
        let one = |r: RunFile| {
            let step = |q: &RequestFile| {
                let answers = q.to.iter().filter_map(|i| self.result(i, &r.id, q.number));
                let told: Vec<ResultFile> = answers.collect();
                Step {
                    id: q.step.clone(),
                    phase: q.outcome.unwrap_or(Phase::Running),
                    started: q.asked_at,
                    ended: told.iter().map(|x| x.at).max().filter(|_| q.outcome.is_some()).unwrap_or(0),
                    text: format!("{} of {} installations answered", told.len(), q.to.len()),
                }
            };
            let open = r.requests.last().filter(|q| q.outcome != Some(Phase::Done));
            let waits = open.into_iter().flat_map(|q| {
                q.to.iter().filter(|i| self.result(i, &r.id, q.number).is_none()).cloned().collect::<Vec<_>>()
            });
            let (namespace, object) = r.what.split_once(' ').unwrap_or(("", &r.what));
            let by = r.inputs.get("by").and_then(Value::as_text).unwrap_or_default().to_owned();
            RunView {
                id: r.id.clone(),
                namespace: namespace.into(),
                object: object.into(),
                phase: r.phase,
                inputs: r.inputs.clone(),
                steps: r.requests.iter().map(step).collect(),
                text: r.text.clone(),
                started: r.started,
                ended: 0,
                asked: Asked {
                    from: if by.is_empty() { AskedFrom::Commit } else { AskedFrom::Person },
                    by,
                    reason: String::new(),
                },
                home: r.home.clone(),
                waits_for: if stopped(r.phase) && r.phase != Phase::Unknown {
                    vec![]
                } else {
                    waits.collect()
                },
            }
        };
        all.into_iter().map(one).collect()
    }
}
