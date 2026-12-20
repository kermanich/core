//! Pull requests on GitHub: every installation plans its own targets and leaves the plan where the
//! others see it. One of them writes the single check and the single comment for all.
//!
//! GitHub decides nothing here. Without it the plan is made again at the apply, and whatever nobody
//! has seen waits for a person.
use crate::{
    builtin::Context,
    db::{SourceRow, Tx, View, WriteError},
    plan::{From, Refusal, risky},
    promote::Promoter,
    sources::{Found, Wanted},
    sync::{Expect, Syncer},
    world::sleep_ms,
};
use kermanich_github::{Client, Pull, Put, Repo, render};
use kermanich_model::{Action, Loss, PlanLine, Value};
use kermanich_proto::{
    BoxFuture, Fault,
    exchange::{PlanFile, PlannedTarget},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

pub const EVERY_MS: u64 = 60_000;
/// The world changes without a commit, so a plan is made again after this time.
const OLD_MS: u64 = 600_000;
/// Each installation after the first one waits this much longer before it writes in its place.
const TURN_MS: u64 = 180_000;
/// How long we look at what came of a merge.
const AFTER_MS: u64 = 3_600_000;
/// Of one folder, between two applies.
const MAX_COMMITS: usize = 50;
const MAX_OPEN: usize = 50;

#[derive(Clone, Debug)]
pub struct Repository {
    pub name: Repo,
    /// The address as it is written in `sources.yaml`.
    pub address: String,
    pub branch: String,
    /// Names of objects may be shown although everybody can read them.
    pub names: bool,
}
/// What we know about one pull request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PullRow {
    #[serde(skip)]
    pub rev: u64,
    pub repository: String,
    pub number: u64,
    /// The commit at its top that was planned.
    pub head: String,
    pub branch: String,
    pub since: u64,
    pub planned_at: u64,
    pub targets: Vec<PlannedTarget>,
    pub merged: Option<String>,
    pub merged_at: u64,
}
impl PullRow {
    pub fn name(&self) -> String {
        format!("{}/{}", self.repository, self.number)
    }
}
/// What the client has to know after a restart.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KeptRow {
    #[serde(skip)]
    pub rev: u64,
    pub writes: Vec<u64>,
    pub quiet_until: u64,
}

pub struct Pulls {
    pub c: Context,
    pub syncer: Arc<Syncer>,
    pub promoter: Arc<Promoter>,
    pub client: Arc<Client>,
    pub repositories: Vec<Repository>,
    /// Installations that have to answer, in the order in which they write.
    pub expected: Vec<String>,
    pub wake: tokio::sync::Notify,
    /// What was posted last, so that a look without news asks GitHub nothing more.
    posted: Mutex<BTreeMap<String, String>>,
    public: Mutex<BTreeMap<String, bool>>,
    pub trouble: Mutex<BTreeMap<String, String>>,
}

/// One line of a plan in words. The same words after the merge.
fn words(l: &PlanLine) -> String {
    let verb = match l.action {
        Action::None => "nothing for",
        Action::Create => "create",
        Action::Change => "change",
        Action::Restart => "restart",
        Action::Replace => "replace",
        Action::Delete => "delete",
        Action::Move => "move",
        Action::Detach => "detach",
    };
    let mut t = format!("{verb} {}", l.object);
    if !l.path.is_empty() {
        t += &format!(" {}", l.path);
    }
    if l.before != Value::Null || l.after != Value::Null {
        let short = |v: &Value| match v {
            Value::Null => "nothing".to_owned(),
            v => {
                let t = v.as_text().map_or_else(|| kermanich_file::write(v, None), str::to_owned);
                t.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect()
            }
        };
        t += &format!(": {} -> {}", short(&l.before), short(&l.after));
    }
    match &l.loss {
        Loss::Nothing => {}
        Loss::Data => t += ". Its data would be lost",
        Loss::Named(w) => t += &format!(". Lost: {w}"),
    }
    t
}
fn counts(lines: &[PlanLine]) -> BTreeMap<String, u32> {
    let mut all: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for l in lines.iter().filter(|l| l.action != Action::None) {
        let kind = l.object.split('/').next().unwrap_or_default();
        let verb = words(l).split(' ').next().unwrap_or_default().to_owned();
        all.entry(format!("{verb} {kind}")).or_default().insert(&l.object);
    }
    all.into_iter().map(|(k, v)| (k, v.len() as u32)).collect()
}
fn planned(folder: &str, hash: &str, lines: &[PlanLine]) -> PlannedTarget {
    let real: Vec<&PlanLine> = lines.iter().filter(|l| l.action != Action::None).collect();
    PlannedTarget {
        folder: folder.into(),
        hash: hash.into(),
        broken: vec![],
        lines: real.iter().map(|l| words(l)).collect(),
        counts: counts(lines),
        loses: real.iter().filter(|l| l.loss.is_loss()).map(|l| words(l)).collect(),
        risky: real.iter().filter(|l| risky(l)).map(|l| l.object.clone()).collect(),
        happened: vec![],
    }
}
fn broken(folder: &str, why: Vec<String>) -> PlannedTarget {
    PlannedTarget {
        folder: folder.into(),
        hash: String::new(),
        broken: why,
        lines: vec![],
        counts: BTreeMap::new(),
        loses: vec![],
        risky: vec![],
        happened: vec![],
    }
}
pub fn file_of(repository: &str, number: u64) -> String {
    format!("plans/{repository}/{number}.yaml")
}

impl Pulls {
    pub fn new(
        c: Context,
        syncer: Arc<Syncer>,
        promoter: Arc<Promoter>,
        client: Arc<Client>,
        repositories: Vec<Repository>,
        mut expected: Vec<String>,
    ) -> Pulls {
        expected.sort();
        expected.dedup();
        Pulls {
            c,
            syncer,
            promoter,
            client,
            repositories,
            expected,
            wake: Default::default(),
            posted: Mutex::default(),
            public: Mutex::default(),
            trouble: Mutex::default(),
        }
    }
    pub async fn run(&self) {
        loop {
            self.tick().await;
            // A webhook only makes the next look come sooner.
            tokio::select! {
                () = sleep_ms(self.c.db.world.spread(EVERY_MS, 10)) => {}
                () = self.wake.notified() => sleep_ms(1_000).await,
            }
        }
    }
    fn now(&self) -> u64 {
        self.c.db.world.now()
    }
    pub async fn tick(&self) {
        for r in &self.repositories {
            let told = self.look(r).await.err().map(|f| f.text);
            let mut all = self.trouble.lock().unwrap();
            match told {
                Some(t) => all.insert(r.name.to_string(), t),
                None => all.remove(&r.name.to_string()),
            };
        }
        self.tell();
        for r in &self.repositories {
            for row in self.c.db.view().rows::<PullRow>(&format!("{}/", r.name)) {
                if let Err(f) = self.post(r, &row).await {
                    self.trouble.lock().unwrap().insert(r.name.to_string(), f.text);
                }
            }
        }
        self.keep().await;
    }
    async fn look(&self, r: &Repository) -> Result<(), Fault> {
        let open = self.client.open_pulls(&r.name).await?;
        let mine = |p: &&Pull| !p.fork && p.base == r.branch;
        for p in open.iter().filter(mine).take(MAX_OPEN) {
            let old = self.row(r, p.number);
            let news = old.as_ref().is_none_or(|o| o.head != p.head || self.now() > o.planned_at + OLD_MS);
            if news {
                self.plan(r, p, old).await;
            }
        }
        for row in self.c.db.view().rows::<PullRow>(&format!("{}/", r.name)) {
            if row.merged.is_some() {
                self.after(r, row).await;
            } else if !open.iter().any(|p| p.number == row.number) {
                // Missing in a list is no proof. The pull request itself tells.
                let p = self.client.pull(&r.name, row.number).await?;
                if let (true, Some(m)) = (p.merged, p.merge_commit.clone()) {
                    self.save(PullRow { merged: Some(m), merged_at: self.now(), ..row }).await;
                } else if !p.open {
                    self.drop(row).await;
                }
            }
        }
        Ok(())
    }
    fn row(&self, r: &Repository, number: u64) -> Option<PullRow> {
        self.c.db.view().row(&format!("{}/{number}", r.name))
    }
    async fn save(&self, row: PullRow) {
        self.write(|tx| tx.put(row.clone())).await;
    }
    async fn drop(&self, row: PullRow) {
        self.write(|tx| tx.drop_row(row.clone())).await;
    }
    /// Who was faster has newer news, and the next look reads them.
    async fn write(&self, f: impl Fn(&mut Tx)) {
        let mut tx = self.c.db.tx("github");
        f(&mut tx);
        if !tx.is_empty() {
            let _: Result<_, WriteError> = self.c.db.commit(tx).await.map(drop);
        }
    }
    async fn plan(&self, r: &Repository, p: &Pull, old: Option<PullRow>) {
        let now = self.now();
        let targets = match self.syncer.sources.proposed(&r.address, &p.branch, &p.head).await {
            // Half a plan would read like a whole one.
            Ok(looks) if looks.iter().any(|l| matches!(l.found, Found::Unreachable(_))) => return,
            Ok(looks) => {
                let mut all = vec![];
                for l in looks {
                    all.extend(self.target(r, p, &l.folder, &l.found).await);
                }
                all
            }
            // The branch moved meanwhile, or Git is away. Nothing is said about it yet.
            Err(f) if f.code != "Conflict" => return,
            Err(f) => vec![broken("", vec![f.text])],
        };
        let same = old.as_ref().filter(|o| o.head == p.head);
        let row = PullRow {
            rev: old.as_ref().map_or(0, |o| o.rev),
            repository: r.name.to_string(),
            number: p.number,
            head: p.head.clone(),
            branch: p.branch.clone(),
            since: same.map_or(now, |o| o.since),
            planned_at: now,
            targets,
            merged: None,
            merged_at: 0,
        };
        self.save(row).await;
    }
    async fn target(&self, r: &Repository, p: &Pull, folder: &str, found: &Found) -> Option<PlannedTarget> {
        match found {
            Found::Loaded(l) if l.target.installation != self.c.installation => None,
            Found::Loaded(l) => {
                let from = From {
                    repository: r.address.clone(),
                    folder: folder.into(),
                    commit: p.head.clone(),
                    by: String::new(),
                };
                Some(match self.syncer.planner.plan(l, &from).await {
                    Ok(x) => planned(folder, &x.hash, &x.lines),
                    Err(Refusal::Files(e)) => broken(folder, e.iter().map(ToString::to_string).collect()),
                    Err(Refusal::Other(f)) => broken(folder, vec![f.text]),
                })
            }
            Found::Broken(e) => Some(broken(folder, e.iter().map(ToString::to_string).collect())),
            Found::Removed => {
                let gone = "its folder is gone. The objects would be detached and keep running";
                Some(PlannedTarget { lines: vec![gone.into()], ..broken(folder, vec![]) })
            }
            Found::Unreachable(_) | Found::Unchanged | Found::HistoryChanged => None,
        }
    }

    // ---- after the merge ----

    async fn after(&self, r: &Repository, row: PullRow) {
        let Some(merge) = row.merged.clone() else { return };
        if self.now() > row.merged_at + 24 * AFTER_MS {
            return self.drop(row).await;
        }
        if self.now() > row.merged_at + AFTER_MS {
            return;
        }
        let v = self.c.db.view();
        let mut new = row.clone();
        for t in &mut new.targets {
            let sources = v.rows::<SourceRow>("");
            let Some(s) = sources.iter().find(|s| s.repository == r.address && s.folder == t.folder) else {
                continue;
            };
            if !self.syncer.sources.contains(&r.address, &merge, &s.commit).await.unwrap_or(false) {
                continue;
            }
            let applied = self.syncer.applied(&r.address, &t.folder);
            let mut all: Vec<String> = t.lines.iter().filter(|l| done(&v, s, l)).cloned().collect();
            for l in applied.iter().filter(|l| l.action != Action::None).map(words) {
                if !t.lines.contains(&l) && done(&v, s, &l) {
                    all.push(l);
                }
            }
            // What was seen once stays true, also when the next commit changes it again.
            all.extend(t.happened.iter().cloned());
            all.sort();
            all.dedup();
            t.happened = all;
        }
        if new != row {
            self.save(new).await;
        }
    }

    // ---- what others see ----

    fn tell(&self) {
        let mut files = BTreeMap::new();
        for row in self.c.db.view().rows::<PullRow>("") {
            let f = PlanFile {
                installation: self.c.installation.clone(),
                commit: row.merged.clone().unwrap_or(row.head),
                targets: row.targets,
            };
            files.insert(file_of(&row.repository, row.number), f);
        }
        self.promoter.plans(files);
    }
    /// Writes the check and the comment, when it is our turn.
    async fn post(&self, r: &Repository, row: &PullRow) -> Result<(), Fault> {
        let place = self.expected.iter().position(|e| *e == self.c.installation);
        let Some(place) = place else { return Ok(()) };
        let commit = row.merged.clone().unwrap_or_else(|| row.head.clone());
        let begun = if row.merged.is_some() { row.merged_at } else { row.since };
        let name = file_of(&row.repository, row.number);
        let plans: Vec<PlanFile> =
            self.expected.iter().filter_map(|i| self.promoter.plan_of(i, &name)).collect();
        // Somebody before us who has an answer is there, and writes.
        let before = self.expected[..place]
            .iter()
            .any(|i| plans.iter().any(|p| p.installation == *i && p.commit == commit));
        let waits = if before { 4 * TURN_MS * place as u64 } else { TURN_MS * place as u64 };
        if self.now() < begun + waits {
            return Ok(());
        }
        let known = self.public.lock().unwrap().get(&row.repository).copied();
        let public = match known {
            Some(p) => p,
            None => self.client.is_public(&r.name).await?,
        };
        self.public.lock().unwrap().insert(row.repository.clone(), public);
        let view = render::View {
            commit: &commit,
            expected: &self.expected,
            plans: &plans,
            show: render::Show::of(public, r.names),
        };
        let check = row.merged.is_none().then(|| render::check(&view));
        let text = if row.merged.is_some() { render::after_merge(&view) } else { render::comment(&view) };
        let digest = Value::text(format!("{check:?}{text}")).digest();
        if self.posted.lock().unwrap().get(&row.name()) == Some(&digest) {
            return Ok(());
        }
        let p = self.client.pull(&r.name, row.number).await?;
        if row.merged.is_none() && (p.head != row.head || !p.open) {
            return Ok(());
        }
        if let Some(c) = &check {
            self.client.put_check(&r.name, &p, c).await?;
        }
        let _: Put = self.client.put_comment(&r.name, &p, "plans", &text).await?;
        self.posted.lock().unwrap().insert(row.name(), digest);
        Ok(())
    }
    async fn keep(&self) {
        let k = self.client.kept().await;
        let old = self.c.db.view().row::<KeptRow>("github");
        let new =
            KeptRow { rev: old.as_ref().map_or(0, |o| o.rev), writes: k.writes, quiet_until: k.quiet_until };
        // Writes that are older than an hour leave the list. That alone is no reason to write.
        let news = old.is_none_or(|o| {
            o.quiet_until != new.quiet_until || new.writes.iter().any(|w| !o.writes.contains(w))
        });
        if news && (!new.writes.is_empty() || new.quiet_until > 0) {
            self.write(|tx| tx.put(new.clone())).await;
        }
    }
}
/// Whether reality is as this line says: the object is there and ready, or gone.
fn done(v: &View, s: &SourceRow, line: &str) -> bool {
    let mut w = line.split(' ');
    let (verb, label) =
        (w.next().unwrap_or_default(), w.next().unwrap_or_default().trim_end_matches(['.', ':']));
    let all = v.of_target(&s.target);
    let o = all.iter().find(|o| o.label() == label);
    if verb == "delete" { o.is_none() } else { o.is_some_and(kermanich_model::Object::is_ready) }
}

impl Pulls {
    /// Whether a pull request came in between that we never planned: from a fork, one too many, or
    /// opened and merged while nobody looked. People may believe that they have seen its plan.
    async fn unplanned(
        &self,
        r: &Repository,
        folder: &str,
        commit: &str,
        applied: &str,
        known: &[u64],
    ) -> Result<bool, Fault> {
        let sources = &self.syncer.sources;
        let w = Wanted { repository: r.address.clone(), folder: folder.into(), ..Wanted::default() };
        let all = sources.commits(&w, MAX_COMMITS).await?;
        let mut new = 0;
        for c in &all {
            let ours = sources.contains(&r.address, &c.id, commit).await?;
            if !ours || sources.contains(&r.address, &c.id, applied).await? {
                continue;
            }
            new += 1;
            let brought = self.client.pulls_of(&r.name, &c.id).await?;
            if brought.iter().any(|p| p.merged && p.base == r.branch && !known.contains(&p.number)) {
                return Ok(true);
            }
        }
        // More than we look at: nobody knows what is in the rest.
        Ok(new == MAX_COMMITS)
    }
}

impl Expect for Pulls {
    /// The plan that people saw for what this commit brings.
    fn of<'a>(
        &'a self,
        address: &'a str,
        folder: &'a str,
        commit: &'a str,
        applied: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<String>, Fault>> {
        Box::pin(async move {
            let Some(r) = self.repositories.iter().find(|r| r.address == address) else { return Ok(None) };
            let (mut seen, mut known) = (vec![], vec![]);
            for row in self.c.db.view().rows::<PullRow>(&format!("{}/", r.name)) {
                let merge = match &row.merged {
                    Some(m) => Some(m.clone()),
                    None => self
                        .client
                        .pull(&r.name, row.number)
                        .await
                        .map(|p| p.merge_commit.filter(|_| p.merged))?,
                };
                let Some(merge) = merge else { continue };
                known.push(row.number);
                let sources = &self.syncer.sources;
                let old = match applied {
                    Some(a) => sources.contains(address, &merge, a).await?,
                    None => false,
                };
                if old || !sources.contains(address, &merge, commit).await? {
                    continue;
                }
                let t = row.targets.iter().find(|t| t.folder == folder);
                if let Some(t) = t {
                    self.syncer.planner.remember(&t.hash, t.risky.iter().cloned().collect());
                }
                // A target that nobody planned has changes that nobody saw.
                seen.push(t.map(|t| t.hash.clone()).unwrap_or_default());
            }
            if let Some(applied) = applied
                && self.unplanned(r, folder, commit, applied, &known).await?
            {
                seen.push(String::new());
            }
            Ok(match seen.as_slice() {
                // A commit without a pull request: somebody who may push has decided.
                [] => None,
                [one] => Some(one.clone()),
                // Two at once were never seen together.
                _ => Some("several".into()),
            })
        })
    }
}
