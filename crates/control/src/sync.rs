//! From what Git sync finds to changes in the store. Anything but a complete set of files holds
//! the target where it is.
use crate::{
    db::{Db, SourceRow, WriteError},
    plan::{From, Planner, Refusal},
    sources::{Applied, Found, Look, Sources},
    world::sleep_ms,
};
use kermanich_file::FileError;
use kermanich_model::{PlanLine, Value};
use kermanich_proto::{BoxFuture, Fault};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, OnceLock},
    task::Poll,
};

const EVERY_MS: u64 = 30_000;
const WARN_MS: u64 = 600_000;

/// The last look at one target folder. In memory only: a look without news writes nothing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SourceNow {
    pub seen: String,
    /// `Applied`, `Held`, `Detached`, `HistoryChanged`, `Unreachable` or `Refused`.
    pub state: String,
    pub text: String,
    pub fix: String,
    pub errors: Vec<FileError>,
    /// Since when it cannot be reached.
    pub lost_since: Option<u64>,
}
type Folder = (String, String);
/// A fix must get through while GitHub is away.
const UNKNOWN_MS: u64 = 600_000;

/// Knows which plan people saw for a commit.
pub trait Expect: Send + Sync {
    /// `None`: the commit came without a pull request. An error: it cannot be found out now, and the
    /// commit waits.
    fn of<'a>(
        &'a self,
        repository: &'a str,
        folder: &'a str,
        commit: &'a str,
        applied: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<String>, Fault>>;
}

pub struct Syncer {
    pub db: Db,
    pub planner: Arc<Planner>,
    pub sources: Arc<dyn Sources>,
    now: Mutex<BTreeMap<Folder, SourceNow>>,
    one: tokio::sync::Mutex<()>,
    expect: OnceLock<Arc<dyn Expect>>,
    applied: Mutex<BTreeMap<Folder, Vec<PlanLine>>>,
    /// Commits about which nobody can say whether they were reviewed, and since when.
    unknown: Mutex<BTreeMap<Folder, (String, u64)>>,
    held: Mutex<Option<Fault>>,
}
impl Syncer {
    pub fn new(db: Db, planner: Arc<Planner>, sources: Arc<dyn Sources>) -> Syncer {
        Syncer {
            db,
            planner,
            sources,
            now: Mutex::default(),
            one: Default::default(),
            expect: OnceLock::new(),
            applied: Mutex::default(),
            unknown: Mutex::default(),
            held: Mutex::default(),
        }
    }
    /// As long as there is a reason, nothing is read and nothing applied, and the status shows the reason.
    pub fn hold(&self, why: Option<Fault>) {
        *self.held.lock().unwrap() = why;
    }
    pub fn held(&self) -> Option<Fault> {
        self.held.lock().unwrap().clone()
    }
    /// Asked before every apply from now on.
    pub fn ask(&self, e: Arc<dyn Expect>) {
        let _ = self.expect.set(e);
    }
    /// What the last apply changed, as long as this core runs.
    pub fn applied(&self, repository: &str, folder: &str) -> Vec<PlanLine> {
        let all = self.applied.lock().unwrap();
        all.get(&(repository.to_owned(), folder.to_owned())).cloned().unwrap_or_default()
    }
    pub async fn run(&self) {
        loop {
            self.look().await;
            sleep_ms(self.db.world.spread(EVERY_MS, 10)).await;
        }
    }
    pub fn state(&self) -> BTreeMap<Folder, SourceNow> {
        self.now.lock().unwrap().clone()
    }

    /// Fetches and acts on everything that was found.
    pub async fn look(&self) {
        let _one = self.one.lock().await;
        let rows: Vec<SourceRow> = self.db.view().rows("");
        let git = rows.iter().filter(|s| !s.repository.is_empty());
        let held = self.held.lock().unwrap().clone();
        if let Some(f) = held {
            let wait = |s: &SourceRow| {
                let now = SourceNow {
                    state: "Waits".into(),
                    text: f.text.clone(),
                    fix: f.fix.clone(),
                    ..SourceNow::default()
                };
                ((s.repository.clone(), s.folder.clone()), now)
            };
            *self.now.lock().unwrap() = git.map(wait).collect();
            return;
        }
        let applied: Vec<Applied> = git
            .map(|s| Applied {
                repository: s.repository.clone(),
                folder: s.folder.clone(),
                commit: s.commit.clone(),
                accept: s.accept.clone(),
                again: s.again,
            })
            .collect();
        let looks = self.sources.look(&applied).await;
        // All at once: one target that waits for a slow cloud holds up no other.
        let mut work: Vec<_> = looks
            .iter()
            .map(|l| {
                Some(Box::pin(async move {
                    let key = (l.repository.clone(), l.folder.clone());
                    let old = self.now.lock().unwrap().get(&key).cloned().unwrap_or_default();
                    let new = self.act(l, &old).await;
                    self.now.lock().unwrap().insert(key, new);
                }))
            })
            .collect();
        std::future::poll_fn(|cx| {
            for w in &mut work {
                if w.as_mut().is_some_and(|f| f.as_mut().poll(cx).is_ready()) {
                    *w = None;
                }
            }
            if work.iter().all(Option::is_none) { Poll::Ready(()) } else { Poll::Pending }
        })
        .await;
        drop(work);
        let seen: BTreeSet<Folder> = looks.iter().map(|l| (l.repository.clone(), l.folder.clone())).collect();
        // Every look tells about everything. What it leaves out is over, such as "cannot be read" of
        // a repository that had no commit yet.
        self.now.lock().unwrap().retain(|k, _| seen.contains(k));
    }
    async fn act(&self, l: &Look, old: &SourceNow) -> SourceNow {
        let row = || {
            let all: Vec<SourceRow> = self.db.view().rows("");
            all.into_iter().find(|s| (&s.repository, &s.folder) == (&l.repository, &l.folder))
        };
        let mut s = SourceNow { seen: l.seen.clone(), ..SourceNow::default() };
        let mut say = |state: &str, text: String, fix: &str| {
            (s.state, s.text, s.fix) = (state.into(), text, fix.into());
        };
        // Whatever the repository has now waits, also a folder that is gone. Mistakes and a lost repository are said as
        // always, and change nothing either.
        if let Some((why, fix)) =
            row().and_then(|r| crate::patch::waits(&self.db.view(), &r, self.db.world.now()))
        {
            let new = match &l.found {
                Found::Unchanged => Some(String::new()),
                Found::Loaded(_) => {
                    Some(format!("the commit {} waits: ", l.seen.get(..8).unwrap_or(&l.seen)))
                }
                Found::Removed => Some("the folder is gone, and that waits: ".into()),
                _ => None,
            };
            if let Some(new) = new {
                say("Patched", new + &why, &fix);
                return s;
            }
        }
        match &l.found {
            Found::Unchanged if row().is_some_and(|r| r.detached) => {
                say(
                    "Detached",
                    "the folder is gone. Its objects stay as they are".into(),
                    "bring the folder back, or retire the target",
                );
            }
            Found::Unchanged => say("Applied", String::new(), ""),
            Found::Loaded(files) => {
                let from = From {
                    repository: l.repository.clone(),
                    folder: l.folder.clone(),
                    commit: l.seen.clone(),
                    by: String::new(),
                };
                let before = row().map(|r| r.commit);
                let seen = match self.expect.get() {
                    Some(e) => e.of(&l.repository, &l.folder, &l.seen, before.as_deref()).await,
                    None => Ok(None),
                };
                let seen = match seen {
                    Ok(x) => {
                        self.unknown.lock().unwrap().remove(&(l.repository.clone(), l.folder.clone()));
                        x
                    }
                    Err(f) => {
                        let now = self.db.world.now();
                        let since = {
                            let mut all = self.unknown.lock().unwrap();
                            let e = all
                                .entry((l.repository.clone(), l.folder.clone()))
                                .or_insert_with(|| (l.seen.clone(), now));
                            if e.0 != l.seen {
                                *e = (l.seen.clone(), now);
                            }
                            e.1
                        };
                        if now < since + UNKNOWN_MS {
                            let text = format!("nobody can say whether this commit was reviewed: {}", f.text);
                            let fix = "it is tried again. After 10 minutes it is applied as a commit whose plan nobody saw: deletes and replacements then wait for a person";
                            say("Waits", text, fix);
                            return s;
                        }
                        // No plan has this name, so everything that loses something waits for a person.
                        Some(String::new())
                    }
                };
                match self.planner.apply(files, &from, seen.as_deref()).await {
                    Ok(p) => {
                        let key = (l.repository.clone(), l.folder.clone());
                        self.applied.lock().unwrap().insert(key, p.lines);
                        say("Applied", String::new(), "");
                    }
                    Err(Refusal::Files(errors)) => {
                        say(
                            "Held",
                            "the files cannot be applied. Nothing was changed".into(),
                            "correct the files and commit",
                        );
                        s.errors = errors;
                    }
                    Err(Refusal::Other(f)) => say("Refused", f.text, &f.fix),
                }
            }
            Found::Broken(errors) => {
                say(
                    "Held",
                    "some files cannot be read. The target keeps its last state".into(),
                    "correct the files and commit",
                );
                s.errors = errors.clone();
            }
            Found::Removed => {
                let result = match row() {
                    Some(r) if !r.detached => self.planner.detach(&r, &l.seen).await,
                    _ => Ok(()),
                };
                match result {
                    Ok(()) => say(
                        "Detached",
                        "the folder is gone. Its objects stay as they are".into(),
                        "bring the folder back, or retire the target",
                    ),
                    Err(e) => say("Refused", e.to_string(), "it is tried again"),
                }
            }
            Found::HistoryChanged => {
                say(
                    "HistoryChanged",
                    format!("the commit {} does not follow the applied one. Nothing was changed", l.seen),
                    &format!(
                        "look at the history, then `kermanich source accept --target {} {}`",
                        l.folder, l.seen
                    ),
                );
            }
            Found::Unreachable(why) => {
                let now = self.db.world.now();
                let since = old.lost_since.unwrap_or(now);
                let long = if now - since >= WARN_MS {
                    format!(" for {} minutes", (now - since) / 60_000)
                } else {
                    String::new()
                };
                say(
                    "Unreachable",
                    format!("the repository cannot be read{long}: {why}"),
                    "check the address and the network. Nothing changes meanwhile",
                );
                s.lost_since = Some(since);
                s.seen = old.seen.clone();
            }
        }
        s
    }

    /// `kermanich sync`: looks now, and answers once that has been applied, held or refused.
    pub async fn sync(&self, target: Option<&str>) -> Result<String, Fault> {
        self.look().await;
        let all = self.state();
        let mine = |k: &Folder| target.is_none_or(|t| k.1 == t || k.1.ends_with(&format!("/{t}")));
        let found: Vec<_> = all.iter().filter(|(k, _)| mine(k)).collect();
        if found.is_empty() {
            return Err(Fault::new("NotFound", "no trusted repository has such a target folder")
                .fix("look at `sources.yaml`, and at the branch that it names"));
        }
        if let Some((k, s)) = found.iter().find(|(_, s)| s.state == "Refused") {
            return Err(Fault::new("Refused", format!("{}: {}", k.1, s.text)).fix(s.fix.clone()));
        }
        let line = |(k, s): &(&Folder, &SourceNow)| {
            let mut out = format!(
                "{} {} {}",
                if k.1.is_empty() { &k.0 } else { &k.1 },
                s.state,
                s.seen.get(..8).unwrap_or_default()
            );
            for e in &s.errors {
                out += &format!("\n  {e}");
            }
            out
        };
        Ok(found.iter().map(line).collect::<Vec<_>>().join("\n"))
    }

    /// A person accepts a commit that does not follow the applied one.
    pub async fn accept(&self, who: &str, target: &str, commit: &str) -> Result<String, Fault> {
        loop {
            let rows: Vec<SourceRow> = self.db.view().rows("");
            let names = |s: &SourceRow| {
                s.target.as_str() == target || s.folder == target || s.folder.ends_with(&format!("/{target}"))
            };
            let Some(mut row) = rows.into_iter().find(names) else {
                return Err(Fault::new("NotFound", format!("no target {target} has been applied")));
            };
            row.accept = Some(commit.into());
            let mut tx = self.db.tx(who);
            tx.audit(
                None,
                "history accepted",
                Value::map([("target", target.into()), ("commit", commit.into())]),
            );
            tx.put(row);
            match self.db.commit(tx).await {
                Ok(_) => break,
                Err(WriteError::Conflict(_)) => sleep_ms(5).await,
                Err(e) => return Err(e.into()),
            }
        }
        self.sync(None).await
    }
}
