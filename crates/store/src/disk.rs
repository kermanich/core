//! The store on a disk: one thread writes the log in groups, then the state, then tells watchers.
use crate::log::{self, AppendError, Log, LogError, Record, io_at, name, numbered};
use crate::saved::{self, SaveError};
use crate::state::{Redb, State, View, check};
use crate::*;
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::oneshot;

/// Share of the disk that is free, 0 to 1. `None` when it cannot be found out.
pub type FreeSpace = Arc<dyn Fn(&Path) -> Option<f64> + Send + Sync>;

#[derive(Clone)]
pub struct Options {
    /// Most batches in one flush.
    pub group: usize,
    /// Longest wait for more batches.
    pub wait: Duration,
    /// Size at which a new log file starts.
    pub file_bytes: u64,
    pub snapshot_records: u64,
    pub snapshot_bytes: u64,
    /// What a watcher may fall behind.
    pub history: usize,
    pub history_bytes: u64,
    pub check_every: Duration,
    /// How often the state is flushed. More often only makes the next start faster.
    pub state_every: Duration,
    pub cache: usize,
    /// New keys in this table are refused below 10% of free space.
    pub objects: &'static str,
    /// Entries of this table are kept in `audit/` when their log file goes.
    pub audit: &'static str,
    pub free: FreeSpace,
}
impl Default for Options {
    fn default() -> Options {
        Options {
            group: 50,
            wait: Duration::from_millis(2),
            file_bytes: 64 << 20,
            snapshot_records: 100_000,
            snapshot_bytes: 256 << 20,
            history: 10_000,
            history_bytes: 64 << 20,
            check_every: Duration::from_secs(3600),
            state_every: Duration::from_secs(5),
            cache: 64 << 20,
            objects: "objects",
            audit: "audit",
            free: Arc::new(|p| {
                let s = rustix::fs::statvfs(p).ok()?;
                Some(s.f_bavail as f64 / s.f_blocks.max(1) as f64)
            }),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error("another program uses {}", .0.display())]
    Busy(PathBuf),
    #[error("cannot use {}: {error}", path.display())]
    Io { path: PathBuf, error: std::io::Error },
    #[error(
        "the store does not start: {what}. No record was changed. Restore the whole folder {} from a backup taken \
         after record {good}, or the newest one there is. {snapshot}",
        dir.display()
    )]
    Damaged { what: String, good: u64, dir: PathBuf, snapshot: String },
}

enum Job {
    Commit(Batch, oneshot::Sender<Result<u64, CommitError>>),
    /// The helper thread is done. An error stops the store.
    Helped(Result<(), String>),
    Close,
}

struct Told {
    change: Change,
    /// Bytes of all changes up to and including this one.
    bytes: u64,
}
#[derive(Default)]
struct Hub {
    revision: u64,
    history: VecDeque<Told>,
    watchers: Vec<mpsc::Sender<Change>>,
}
struct Shared {
    view: Mutex<Arc<dyn View>>,
    hub: Mutex<Hub>,
    stopped: OnceLock<String>,
    /// Commits that wait for an answer.
    waiting: AtomicUsize,
}

struct Inner {
    jobs: Sender<Job>,
    shared: Arc<Shared>,
    history: usize,
    writer: Option<JoinHandle<()>>,
    _lock: File,
}
impl Drop for Inner {
    fn drop(&mut self) {
        let _ = self.jobs.send(Job::Close);
        if let Some(w) = self.writer.take() {
            let _ = w.join();
        }
    }
}
/// Cloning shares the store. It closes when the last clone goes.
#[derive(Clone)]
pub struct DiskStore(Arc<Inner>);

impl DiskStore {
    pub fn open(dir: &Path, o: Options) -> Result<DiskStore, OpenError> {
        Self::start(dir, o).map(|x| x.0)
    }
    /// Why the store stopped, if it did. From then on only reading works, and the program should exit.
    pub fn stopped(&self) -> Option<&str> {
        self.0.shared.stopped.get().map(String::as_str)
    }

    pub(crate) fn start(dir: &Path, o: Options) -> Result<(DiskStore, TestHook), OpenError> {
        let d = Dirs::new(dir)?;
        let lock = File::create(dir.join("lock")).map_err(io(dir))?;
        lock.try_lock().map_err(|_| OpenError::Busy(dir.into()))?;
        let opened = open_files(&d, &o).map_err(|e| match e {
            LogError::Io { path, error } => OpenError::Io { path, error },
            e @ LogError::Damaged { .. } => {
                let good = if let LogError::Damaged { record, .. } = &e { record - 1 } else { 0 };
                let last = numbered(&d.snapshots, "snap").ok().and_then(|s| s.last().cloned());
                let snapshot = match last {
                    Some((r, p)) => {
                        format!("Newest snapshot: {} with everything up to record {r}", p.display())
                    }
                    None => "There is no snapshot yet".into(),
                };
                OpenError::Damaged { what: e.to_string(), good, dir: dir.into(), snapshot }
            }
        })?;
        let Opened { state, log, history } = opened;
        let failed = |e: String| OpenError::Io { path: d.state.clone(), error: std::io::Error::other(e) };
        let view = state.view().map_err(failed)?;
        let hub = Hub { revision: state.revision(), history, watchers: vec![] };
        let shared = Arc::new(Shared {
            view: Mutex::new(view),
            hub: Mutex::new(hub),
            stopped: OnceLock::new(),
            waiting: AtomicUsize::new(0),
        });
        #[cfg(test)]
        let hook = log.fail_sync.clone();
        #[cfg(not(test))]
        let hook = ();
        let saved = numbered(&d.snapshots, "snap").ok().and_then(|s| s.last().map(|x| x.0)).unwrap_or(0);
        let (jobs, from) = std::sync::mpsc::channel();
        let now = Instant::now();
        let w = Writer {
            unsaved_records: state.revision() - saved.min(state.revision()),
            unsaved_bytes: log.size(),
            log,
            state,
            d,
            shared: shared.clone(),
            jobs: jobs.clone(),
            helper: None,
            unflushed: None,
            next_check: now + o.check_every,
            room: (now, Room::Enough),
            last_group: 1,
            history_bytes: shared.hub.lock().unwrap().history.back().map_or(0, |t| t.bytes),
            o: o.clone(),
        };
        let writer =
            std::thread::Builder::new().name("store".into()).spawn(move || w.run(from)).map_err(io(dir))?;
        let inner = Inner { jobs, shared, history: o.history, writer: Some(writer), _lock: lock };
        Ok((DiskStore(Arc::new(inner)), hook))
    }
}
#[cfg(test)]
type TestHook = Arc<std::sync::atomic::AtomicBool>;
#[cfg(not(test))]
type TestHook = ();

impl Store for DiskStore {
    fn commit(&self, b: Batch) -> Commit<'_> {
        Box::pin(async move {
            let s = &self.0.shared;
            let stopped = || {
                let why = s.stopped.get().cloned().unwrap_or_else(|| "its thread ended".into());
                CommitError::Stopped(why)
            };
            if s.stopped.get().is_some() {
                return Err(stopped());
            }
            let (tx, rx) = oneshot::channel();
            s.waiting.fetch_add(1, Ordering::SeqCst);
            self.0.jobs.send(Job::Commit(b, tx)).map_err(|_| stopped())?;
            rx.await.unwrap_or_else(|_| Err(stopped()))
        })
    }
    fn snapshot(&self) -> Arc<dyn Snapshot> {
        self.0.shared.view.lock().unwrap().clone().as_snapshot()
    }
    fn watch(&self, from: u64) -> Result<mpsc::Receiver<Change>, TooOld> {
        let mut h = self.0.shared.hub.lock().unwrap();
        let oldest = h.history.front().map_or(h.revision, |t| t.change.revision - 1);
        if from < oldest {
            return Err(TooOld { oldest });
        }
        let (tx, rx) = mpsc::channel(2 * self.0.history);
        for t in h.history.iter().filter(|t| t.change.revision > from) {
            let _ = tx.try_send(t.change.clone());
        }
        if self.0.shared.stopped.get().is_none() {
            h.watchers.push(tx);
        }
        Ok(rx)
    }
}

#[derive(Clone)]
struct Dirs {
    root: PathBuf,
    log: PathBuf,
    snapshots: PathBuf,
    audit: PathBuf,
    state: PathBuf,
    /// Written when the state turned out to be wrong: the next start builds it again.
    rebuild: PathBuf,
}
fn io(p: &Path) -> impl Fn(std::io::Error) -> OpenError + '_ {
    move |error| OpenError::Io { path: p.into(), error }
}
impl Dirs {
    fn new(root: &Path) -> Result<Dirs, OpenError> {
        let d = Dirs {
            root: root.into(),
            log: root.join("log"),
            snapshots: root.join("snapshots"),
            audit: root.join("audit"),
            state: root.join("state.redb"),
            rebuild: root.join("state.rebuild"),
        };
        for x in [&d.log, &d.snapshots, &d.audit] {
            fs::create_dir_all(x).map_err(io(x))?;
        }
        Ok(d)
    }
}

struct Opened {
    state: Box<dyn State>,
    log: Log,
    history: VecDeque<Told>,
}
fn open_files(d: &Dirs, o: &Options) -> Result<Opened, LogError> {
    let first = numbered(&d.log, "seg")?.first().map(|f| f.0);
    let snapshots = numbered(&d.snapshots, "snap")?;
    let old = if d.rebuild.exists() {
        Err("it did not match its checksums".to_owned())
    } else if !d.state.exists() {
        Err("it is missing".to_owned())
    } else {
        Redb::open(&d.state, o.cache).and_then(|s| match first {
            Some(f) if f > s.revision() + 1 => Err("it is older than the log".into()),
            _ => Ok(s),
        })
    };
    let mut state: Box<dyn State> = match old {
        Ok(s) => Box::new(s),
        Err(why) => {
            if first.is_some() || !snapshots.is_empty() || d.state.exists() {
                eprintln!("store: building the state again, because {why}");
            }
            Box::new(rebuild(d, o, &snapshots)?)
        }
    };
    // Both are written after the log, so whatever they hold was confirmed.
    let known = state.revision().max(snapshots.last().map_or(0, |s| s.0));
    let start = state.revision();
    if start < known && first.is_none_or(|f| f > start + 1) {
        let what =
            format!("the snapshot of record {known} cannot be read and the log no longer has all of it");
        return Err(LogError::Damaged { path: d.snapshots.clone(), at: 0, record: start + 1, what });
    }
    let (mut history, mut bytes, mut batch) = (VecDeque::new(), 0, Vec::new());
    let state_io = |e: String| LogError::Io { path: d.state.clone(), error: std::io::Error::other(e) };
    // The log may begin before the state, but must reach it.
    let (log, _) = Log::open(&d.log, known, |r| {
        let c = Change { revision: r.number, writes: r.writes };
        remember(&mut history, &mut bytes, c.clone(), o);
        if c.revision > start {
            batch.push(c);
            if batch.len() >= 1000 {
                state.apply(&batch, false).map_err(state_io)?;
                batch.clear();
            }
        }
        Ok(())
    })?;
    state.apply(&batch, true).map_err(state_io)?;
    let _ = fs::remove_file(&d.rebuild);
    Ok(Opened { state, log, history })
}

/// Makes the state from the newest good snapshot. The log is applied on top by the caller.
fn rebuild(d: &Dirs, o: &Options, snapshots: &[(u64, PathBuf)]) -> Result<Redb, LogError> {
    let failed = |e: String| LogError::Io { path: d.state.clone(), error: std::io::Error::other(e) };
    if d.state.exists() {
        fs::rename(&d.state, d.root.join("state.redb.damaged")).map_err(io_at(&d.state))?;
    }
    let new = d.root.join("state.new");
    for s in snapshots.iter().map(Some).rev().chain([None]) {
        let _ = fs::remove_file(&new);
        let mut state = Redb::open(&new, o.cache).map_err(failed)?;
        if let Some((_, path)) = s
            && let Err(e) = saved::restore(path, &mut state)
        {
            eprintln!("store: the snapshot {} cannot be used: {e}", path.display());
            continue;
        }
        drop(state);
        fs::rename(&new, &d.state).map_err(io_at(&new))?;
        return Redb::open(&d.state, o.cache).map_err(failed);
    }
    unreachable!("the last round always returns")
}

fn remember(h: &mut VecDeque<Told>, total: &mut u64, change: Change, o: &Options) {
    *total += log::size_of(&change.writes) as u64;
    h.push_back(Told { change, bytes: *total });
    // The first entry's own bytes do not count: what matters is how far its reader is behind.
    while h.len() > o.history || (h.len() > 1 && *total - h[0].bytes > o.history_bytes) {
        h.pop_front();
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Room {
    Enough,
    NoNewObjects,
    UrgentOnly,
}

struct Writer {
    o: Options,
    d: Dirs,
    log: Log,
    state: Box<dyn State>,
    shared: Arc<Shared>,
    jobs: Sender<Job>,
    helper: Option<JoinHandle<()>>,
    /// Since when the state has changes that are not flushed.
    unflushed: Option<Instant>,
    unsaved_records: u64,
    unsaved_bytes: u64,
    history_bytes: u64,
    next_check: Instant,
    room: (Instant, Room),
    last_group: usize,
}
type Asked = (Batch, oneshot::Sender<Result<u64, CommitError>>);

impl Writer {
    fn run(mut self, from: Receiver<Job>) {
        loop {
            let due = self.unflushed.map_or(self.next_check, |t| self.next_check.min(t + self.o.state_every));
            let job = match from.recv_timeout(due.saturating_duration_since(Instant::now())) {
                Ok(j) => Some(j),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            match job {
                Some(Job::Commit(b, tx)) => {
                    let (group, close) = self.collect((b, tx), &from);
                    self.commit(group);
                    if close {
                        break;
                    }
                }
                Some(Job::Helped(r)) => self.helped(r),
                Some(Job::Close) => break,
                None => {}
            }
            self.housekeeping();
        }
        if self.shared.stopped.get().is_none() && self.unflushed.is_some() {
            let _ = self.state.apply(&[], true);
        }
        if let Some(h) = self.helper.take() {
            let _ = h.join();
        }
    }

    /// Waits for more batches only while somebody is likely to send one: a lone writer is not delayed.
    fn collect(&mut self, first: Asked, from: &Receiver<Job>) -> (Vec<Asked>, bool) {
        let end = Instant::now() + self.o.wait;
        let (mut group, mut close) = (vec![first], false);
        while group.len() < self.o.group && !close {
            let expected = self.shared.waiting.load(Ordering::SeqCst).max(self.last_group);
            let wait = match group.len() < expected {
                true => end.saturating_duration_since(Instant::now()),
                false => Duration::ZERO,
            };
            match from.recv_timeout(wait) {
                Ok(Job::Commit(b, tx)) => group.push((b, tx)),
                Ok(Job::Helped(r)) => self.helped(r),
                Ok(Job::Close) => close = true,
                Err(_) => break,
            }
        }
        self.last_group = group.len();
        (group, close)
    }

    fn commit(&mut self, group: Vec<Asked>) {
        let view = self.shared.view.lock().unwrap().clone();
        let room = self.room();
        let time =
            SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let first = self.state.revision() + 1;
        // Revisions of keys that accepted batches of this group wrote.
        let mut fresh: HashMap<Key, Option<u64>> = HashMap::new();
        let mut records: Vec<Record> = Vec::new();
        let mut answers = Vec::with_capacity(group.len());
        for (b, tx) in group {
            let decide = || {
                if let Some(why) = self.shared.stopped.get() {
                    return Err(CommitError::Stopped(why.clone()));
                }
                let now = |k: &Key| match fresh.get(k) {
                    Some(r) => *r,
                    None => view.get(fixed(&k.table), &k.key).map(|e| e.revision),
                };
                for c in &b.conditions {
                    let (key, want) = match c {
                        Condition::Is(k, r) => (k, Some(*r)),
                        Condition::Absent(k) => (k, None),
                    };
                    let found = now(key);
                    if found != want {
                        return Err(CommitError::Conflict { key: key.clone(), found });
                    }
                }
                let urgent = b.urgent || b.writes.iter().all(|w| matches!(w, Write::Delete(_)));
                let new_object = |w: &Write| matches!(w, Write::Put(k, _) if k.table == self.o.objects && now(k).is_none());
                let refused = match room {
                    Room::Enough => false,
                    Room::NoNewObjects => !urgent && b.writes.iter().any(new_object),
                    Room::UrgentOnly => !urgent,
                };
                if refused || log::size_of(&b.writes) > log::MAX_RECORD {
                    return Err(CommitError::Full);
                }
                let number = first + records.len() as u64;
                for w in &b.writes {
                    fresh.insert(w.key().clone(), matches!(w, Write::Put(..)).then_some(number));
                }
                records.push(Record { number, group: first, term: 1, time, writes: b.writes.into() });
                Ok(number)
            };
            answers.push((tx, decide()));
        }
        if !records.is_empty() {
            let failed = match self.log.append(&records) {
                Ok(()) => self.publish(records).err().map(|e| self.stop(e)),
                Err(AppendError::NoRoom) => {
                    self.room = (Instant::now(), Room::UrgentOnly);
                    Some(CommitError::Full)
                }
                Err(AppendError::Broken(e)) => Some(self.stop(e)),
            };
            // A conflict may have been with a batch of this group, so it is no longer true either.
            if let Some(e) = failed {
                answers.iter_mut().for_each(|a| a.1 = Err(e.clone()));
            }
        }
        for (tx, a) in answers {
            self.shared.waiting.fetch_sub(1, Ordering::SeqCst);
            let _ = tx.send(a);
        }
    }

    /// The group is safe in the log. Now the state, then readers and watchers.
    fn publish(&mut self, records: Vec<Record>) -> Result<(), String> {
        let changes: Vec<Change> =
            records.into_iter().map(|r| Change { revision: r.number, writes: r.writes }).collect();
        let state = |e| format!("cannot update the state file: {e}");
        self.state.apply(&changes, false).map_err(state)?;
        self.unflushed.get_or_insert_with(Instant::now);
        self.unsaved_records += changes.len() as u64;
        self.unsaved_bytes += changes.iter().map(|c| log::size_of(&c.writes) as u64).sum::<u64>();
        *self.shared.view.lock().unwrap() = self.state.view().map_err(state)?;

        let mut guard = self.shared.hub.lock().unwrap();
        let hub = &mut *guard;
        hub.revision = self.state.revision();
        for c in changes {
            remember(&mut hub.history, &mut self.history_bytes, c.clone(), &self.o);
            let kept = hub.history.len();
            hub.watchers.retain(|w| {
                // What a reader has not taken yet are the newest changes, so the history tells its size.
                let unread = w.max_capacity() - w.capacity();
                unread < kept && w.try_send(c.clone()).is_ok()
            });
        }
        Ok(())
    }

    fn stop(&self, why: String) -> CommitError {
        eprintln!("store: stopped: {why}");
        let _ = self.shared.stopped.set(why.clone());
        self.shared.hub.lock().unwrap().watchers.clear();
        CommitError::Stopped(why)
    }

    fn room(&mut self) -> Room {
        if self.room.1 == Room::Enough && self.room.0 > Instant::now() {
            return Room::Enough;
        }
        let r = match (self.o.free)(&self.d.root) {
            Some(f) if f < 0.05 => Room::UrgentOnly,
            Some(f) if f < 0.10 => Room::NoNewObjects,
            _ => Room::Enough,
        };
        if r != self.room.1 {
            let word =
                ["has enough room", "is below 10%: no new objects", "is below 5%: only deletes and status"];
            eprintln!("store: the disk {}", word[r as usize]);
        }
        self.room = (Instant::now() + Duration::from_secs(1), r);
        r
    }

    fn housekeeping(&mut self) {
        if self.shared.stopped.get().is_some() {
            self.next_check = Instant::now() + self.o.check_every;
            self.unflushed = None;
            return;
        }
        let next = self.state.revision() + 1;
        if self.unflushed.is_some_and(|t| t.elapsed() >= self.o.state_every) {
            if let Err(e) = self.state.apply(&[], true) {
                self.stop(format!("cannot flush the state file: {e}"));
                return;
            }
            self.unflushed = None;
        }
        let save =
            self.unsaved_records >= self.o.snapshot_records || self.unsaved_bytes >= self.o.snapshot_bytes;
        let roll = (save && self.helper.is_none()) || self.log.size() >= self.o.file_bytes;
        if roll && let Err(e) = self.log.roll(next) {
            self.stop(e.to_string());
            return;
        }
        let look = Instant::now() >= self.next_check;
        if self.helper.is_some() || !(save || look) {
            if look {
                self.next_check = Instant::now() + Duration::from_secs(1);
            }
            return;
        }
        if save {
            (self.unsaved_records, self.unsaved_bytes) = (0, 0);
        }
        // A saved copy compares the same checksums.
        self.next_check = Instant::now() + self.o.check_every;
        let view = self.shared.view.lock().unwrap().clone();
        let (d, audit, back) = (self.d.clone(), self.o.audit, self.jobs.clone());
        let work = move || {
            let r = match save {
                true => save_and_clean(&d, &*view, audit),
                false => check(&*view).map_err(SaveError::State),
            };
            let _ = back.send(Job::Helped(match r {
                Ok(()) => Ok(()),
                Err(SaveError::State(e)) => {
                    let _ = fs::write(&d.rebuild, &e);
                    Err(format!(
                        "the state file is damaged: {e}. It is built again from the log at the next start"
                    ))
                }
                // The log keeps everything, so this can wait for the next round.
                Err(SaveError::File(e)) => {
                    eprintln!("store: no snapshot this time: {e}");
                    Ok(())
                }
            }));
        };
        match std::thread::Builder::new().name("store-helper".into()).spawn(work) {
            Ok(h) => self.helper = Some(h),
            Err(e) => eprintln!("store: cannot start a helper: {e}"),
        }
    }
    fn helped(&mut self, r: Result<(), String>) {
        if let Some(h) = self.helper.take() {
            let _ = h.join();
        }
        if let Err(e) = r {
            self.stop(e);
        }
    }
}

/// `Snapshot` wants fixed table names. There are only a few, so each is kept once for good.
fn fixed(t: &str) -> Table {
    static KNOWN: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut k = KNOWN.lock().unwrap();
    k.iter().find(|x| **x == t).copied().unwrap_or_else(|| {
        let new: &'static str = String::leak(t.to_owned());
        k.push(new);
        new
    })
}

fn save_and_clean(d: &Dirs, v: &dyn View, audit: &str) -> Result<(), SaveError> {
    saved::save(&d.snapshots, v)?;
    clean(d, audit).map_err(SaveError::File)
}
/// Keeps two snapshots and every log file that the older one needs.
fn clean(d: &Dirs, audit: &str) -> Result<(), LogError> {
    let snapshots = numbered(&d.snapshots, "snap")?;
    let [old @ .., (keep, _), _] = &snapshots[..] else { return Ok(()) };
    let files = numbered(&d.log, "seg")?;
    for w in files.windows(2).take_while(|w| w[1].0 <= keep + 1) {
        let (first, path) = &w[0];
        export(*first, path, &d.audit, audit)?;
        fs::remove_file(path).map_err(io_at(path))?;
        let _ = fs::remove_file(path.with_extension("torn"));
    }
    for (_, p) in old {
        fs::remove_file(p).map_err(io_at(p))?;
    }
    Ok(())
}
/// Copies the audit entries of a log file, in the same format.
fn export(first: u64, from: &Path, to: &Path, table: &str) -> Result<(), LogError> {
    let mut out = Vec::new();
    for mut r in log::read_file(from)? {
        r.writes = r.writes.iter().filter(|w| w.key().table == table).cloned().collect();
        if !r.writes.is_empty() {
            r.encode(&mut out);
        }
    }
    if out.is_empty() {
        return Ok(());
    }
    let (tmp, path) = (to.join("new.tmp"), to.join(name(first, "audit")));
    fs::write(&tmp, out).and_then(|()| File::open(&tmp)?.sync_all()).map_err(io_at(&tmp))?;
    fs::rename(&tmp, &path).map_err(io_at(&path))?;
    log::sync_dir(to)
}
