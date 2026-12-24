//! The store on a disk, as one of one to five members.
//!
//! Openraft says which records are confirmed. They are applied here, in order, to the state file;
//! then readers and watchers see them.
use crate::files::{Disk, Files, io_at, name, numbered, replace};
use crate::log::{self, At, LogError, Writer};
use crate::member::{FILE, Member, MemberFile};
use crate::net::{Factory, Peers, Status, Wires};
use crate::raft::*;
use crate::record::{Content, MAX_RECORD, Record, size_of_batch};
use crate::saved::{self, Known, SaveError};
use crate::state::{FORMAT, HISTORY, MEMBERS, OWN, Redb, State, Step, TERM, View, check, whole};
use crate::*;
use kermanich_proto::{
    cluster::Beside,
    tls::PublicKey,
    version::{self, Program},
};
use openraft::async_runtime::Instant as _;
use openraft::async_runtime::WatchReceiver;
use openraft::errors::{ClientWriteError, LinearizableReadError, RaftError};
use openraft::{AsyncRuntime, Config, ReadPolicy, ServerState, SnapshotPolicy};
use std::any::Any;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};
use tokio::sync::{mpsc::UnboundedReceiver, watch};
use tokio::time::Instant;

/// Share of the disk that is free, 0 to 1. `None` when it cannot be found out.
pub type FreeSpace = Arc<dyn Fn(&Path) -> Option<f64> + Send + Sync>;

/// Members compare their content when the number of a record is a multiple of this.
pub const COMPARE: u64 = 10_000;
const HEARTBEAT: Duration = Duration::from_millis(250);
const SILENCE: Duration = Duration::from_millis(1000);
/// A leader that no majority has answered for this long no longer says that it leads. Shorter than the
/// silence after which others elect a new one.
const LEASE: Duration = Duration::from_millis(800);

/// What an empty folder becomes. With data in the folder it does not matter.
#[derive(Clone, Debug)]
pub enum Start {
    /// The first and only member of a new store.
    Alone,
    /// Waits until one of these members adds it.
    Join { friends: Vec<PublicKey> },
}

#[derive(Clone)]
pub struct Options {
    pub start: Start,
    /// Where others reach this member.
    pub place: Place,
    /// How to reach the others. `None`: this member stays alone.
    pub wires: Option<Arc<dyn Wires>>,
    /// Longest wait for a majority.
    pub commit_wait: Duration,
    /// Size at which a new log file starts.
    pub file_bytes: u64,
    pub snapshot_records: u64,
    pub snapshot_bytes: u64,
    /// Records before the newest snapshot that stay for members that are a little behind.
    pub keep_records: u64,
    /// What a watcher may fall behind.
    pub history: usize,
    pub history_bytes: u64,
    pub check_every: Duration,
    /// How often the state is flushed. More often only makes the next start faster.
    pub state_every: Duration,
    pub cache: usize,
    /// New keys in this table are refused below 10% of free space.
    pub objects: &'static str,
    /// Looks at every change before this member applies it.
    pub keeper: Option<Arc<dyn Keeper>>,
    /// Entries of this table are kept in `audit/` when their log file goes.
    pub audit: &'static str,
    /// What this member tells the others about its program.
    pub program: Program,
    pub free: FreeSpace,
    pub(crate) files: Arc<dyn Files>,
    /// Slow work gets threads of its own. The simulator does everything in one.
    pub(crate) threads: bool,
    pub(crate) compare: u64,
    #[cfg(test)]
    pub(crate) flaw: Option<crate::sim::Flaw>,
    #[cfg(test)]
    pub(crate) truth: Option<Arc<Mutex<crate::sim::check::Truth>>>,
    /// This member writes something of its own with this record, or the next one that writes.
    #[cfg(test)]
    pub(crate) differs: Option<u64>,
    /// An empty folder gets this number again instead of a new one.
    #[cfg(test)]
    pub(crate) old_id: Option<u64>,
}
impl Default for Options {
    fn default() -> Options {
        Options {
            start: Start::Alone,
            place: Place { name: "local".into(), address: String::new(), key: crate::net::NOBODY },
            wires: None,
            commit_wait: Duration::from_secs(5),
            file_bytes: 64 << 20,
            snapshot_records: 100_000,
            snapshot_bytes: 256 << 20,
            keep_records: 10_000,
            history: 10_000,
            history_bytes: 16 << 20,
            check_every: Duration::from_secs(3600),
            state_every: Duration::from_secs(5),
            cache: 32 << 20,
            objects: "objects",
            keeper: None,
            audit: "audit",
            program: Program::this(),
            free: Arc::new(|p| Disk.free(p)),
            files: Arc::new(Disk),
            threads: true,
            compare: COMPARE,
            #[cfg(test)]
            flaw: None,
            #[cfg(test)]
            truth: None,
            #[cfg(test)]
            differs: None,
            #[cfg(test)]
            old_id: None,
        }
    }
}

#[cfg(test)]
use crate::sim::Flaw;
#[cfg(test)]
impl Options {
    pub(crate) fn has(&self, f: Flaw) -> bool {
        self.flaw == Some(f)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error("another program uses {}", .0.display())]
    Busy(PathBuf),
    #[error("cannot use {}: {error}", path.display())]
    Io { path: PathBuf, error: io::Error },
    #[error(
        "the store does not start: {what}. No record was changed. With other members: remove this one, empty its \
         folder and add it again. Without: restore the whole folder {} from a backup taken after record {good}, or \
         the newest one there is. {snapshot}",
        dir.display()
    )]
    Damaged { what: String, good: u64, dir: PathBuf, snapshot: String },
    #[error(
        "the store in {} has format {format}, and this program reads formats up to {}. Nothing was changed. \
         Install the newer programs again: after `kermanich upgrade finish` there is no way back",
        dir.display(),
        version::FORMAT
    )]
    Newer { dir: PathBuf, format: u32 },
}

/// Who leads, as this member knows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Leading {
    /// This member leads, in this term: a majority answered a moment ago, and everything from earlier
    /// terms has been applied.
    pub me: Option<u64>,
    pub leader: Option<Place>,
}
#[derive(Clone, Debug)]
pub struct MemberState {
    pub id: u64,
    pub place: Place,
    /// Others are still catching up and count for nothing.
    pub voter: bool,
    pub leads: bool,
    /// Last applied record, and how long ago the member said so. `None`: it has not answered since
    /// this one started.
    pub applied: Option<(u64, Duration)>,
    pub program: Option<Program>,
    /// `None`: it has not said it in the last seconds. What it said before may not be true any more.
    pub beside: Option<Beside>,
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
    bytes: u64,
    watchers: Vec<mpsc::Sender<Change>>,
}
struct Unsaved {
    records: u64,
    bytes: u64,
    /// Since when the state has changes that are not flushed.
    since: Option<Instant>,
}
pub struct Shared {
    pub o: Options,
    pub d: Dirs,
    pub id: u64,
    skip: Vec<u64>,
    pub friends: Vec<PublicKey>,
    state: Mutex<Box<dyn State>>,
    view: Mutex<Arc<dyn View>>,
    hub: Mutex<Hub>,
    newest: Mutex<Option<(Meta, SnapFile)>>,
    unsaved: Mutex<Unsaved>,
    pub digests: Mutex<VecDeque<(u64, u128)>>,
    /// What this member tells the others about the OpenBao beside it.
    pub beside: Mutex<Option<Beside>>,
    /// The last record at which the others had the same content.
    pub agreed: AtomicU64,
    stopped: OnceLock<String>,
    pub wake: tokio::sync::Notify,
    /// Another member was asked to take over. It does not wait until our lease has ended, so this one must
    /// not say that it leads, at least until that message can no longer arrive. Only in the term of that order: once
    /// there was another vote, nobody can win with it any more.
    pub quiet_until: Mutex<Option<(Instant, u64)>>,
    log: OnceLock<LogStore>,
    /// Two snapshots must not use the same folder at once.
    saving: tokio::sync::Mutex<()>,
    room: Mutex<(Instant, Room)>,
    closed: AtomicBool,
    /// Work on files in other threads. It goes on when nobody waits for it any more.
    busy: Arc<watch::Sender<usize>>,
    lock: Mutex<Option<Box<dyn Any + Send + Sync>>>,
    #[cfg(test)]
    spoilt: AtomicBool,
}

pub(crate) struct Inner {
    pub shared: Arc<Shared>,
    pub raft: Raft,
    pub peers: Arc<Peers>,
    pub leading: watch::Receiver<Leading>,
    writer: Mutex<Option<std::thread::JoinHandle<()>>>,
    ended: watch::Receiver<bool>,
}
/// Cloning shares the store. Call `close` at the end; without it the next start has more to do.
#[derive(Clone)]
pub struct DiskStore(pub(crate) Arc<Inner>);

fn other(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

impl Shared {
    pub async fn blocking<T: Send + 'static>(&self, f: impl FnOnce() -> T + Send + 'static) -> T {
        if !self.o.threads {
            tokio::task::yield_now().await;
            return f();
        }
        struct Busy(Arc<watch::Sender<usize>>);
        impl Drop for Busy {
            fn drop(&mut self) {
                self.0.send_modify(|n| *n -= 1);
            }
        }
        self.busy.send_modify(|n| *n += 1);
        let busy = Busy(self.busy.clone());
        let f = move || {
            let _busy = busy;
            f()
        };
        match tokio::task::spawn_blocking(f).await {
            Ok(x) => x,
            Err(e) => {
                std::panic::resume_unwind(e.try_into_panic().unwrap_or_else(|e| Box::new(e.to_string())))
            }
        }
    }
    pub fn stop(&self, why: String) -> CommitError {
        if self.stopped.set(why.clone()).is_ok() && !self.closed.load(Ordering::SeqCst) {
            eprintln!("store: stopped: {why}");
        }
        self.hub.lock().unwrap().watchers.clear();
        self.wake.notify_waiters();
        CommitError::Stopped(self.stopped.get().cloned().unwrap_or(why))
    }
    pub fn stopped(&self) -> Option<&str> {
        self.stopped.get().map(String::as_str)
    }
    pub fn view(&self) -> Arc<dyn View> {
        self.view.lock().unwrap().clone()
    }
    pub fn log(&self) -> &LogStore {
        self.log.get().expect("set before anything runs")
    }
    pub fn applied(&self) -> io::Result<(Option<LogId>, StoredMembers)> {
        applied(&*self.view()).map_err(io::Error::other)
    }
    pub fn newest(&self) -> Option<(Meta, SnapFile)> {
        self.newest.lock().unwrap().clone()
    }
    /// Which store this is. `None`: still empty.
    pub fn history(&self) -> Option<u64> {
        history(&*self.view())
    }

    /// Decides and applies records that are confirmed. Every member decides the same.
    pub fn apply(&self, records: &[Record]) -> io::Result<Vec<Verdict>> {
        if let Some(why) = self.stopped() {
            return Err(io::Error::other(why));
        }
        let mut verdicts = Vec::with_capacity(records.len());
        let mut state = self.state.lock().unwrap();
        let mut rest = records;
        while let Some(first) = rest.first() {
            // Members compare at fixed records, so a transaction ends there.
            let next = first.number.next_multiple_of(self.o.compare);
            let (now, later) = rest.split_at(rest.partition_point(|r| r.number <= next));
            rest = later;
            let view = self.view();
            let (changes, v) = decide(&*view, now, &self.skip);
            #[cfg(test)]
            if let Some(t) = &self.o.truth {
                t.lock().unwrap().applied(self.id, now, &changes, &v);
            }
            verdicts.extend(v);
            let last = now.last().expect("has a first").number;
            let failed = |e| other(format!("cannot update the state file: {e}"));
            #[cfg(test)]
            let changes = self.spoil(changes);
            if let Some(k) = &self.o.keeper {
                k.before(&*view.clone().as_snapshot(), &changes).map_err(|e| {
                    self.stop(e.clone());
                    other(e)
                })?;
            }
            let r = state.apply(&changes, last, false).map_err(failed);
            let new = r.and_then(|()| state.view().map_err(failed)).inspect_err(|e| {
                self.stop(e.to_string());
            })?;
            if last == next {
                let mut d = self.digests.lock().unwrap();
                d.push_back((last, whole(state.sums())));
                if d.len() > 8 {
                    d.pop_front();
                }
            }
            {
                let mut u = self.unsaved.lock().unwrap();
                u.records += now.len() as u64;
                u.bytes += now.iter().map(|r| r.size() as u64).sum::<u64>();
                u.since.get_or_insert_with(Instant::now);
                if u.records >= self.o.snapshot_records || u.bytes >= self.o.snapshot_bytes {
                    self.wake.notify_waiters();
                }
            }
            *self.view.lock().unwrap() = new;
            self.tell(changes, last);
        }
        Ok(verdicts)
    }
    #[cfg(test)]
    fn spoil(&self, mut changes: Vec<Step>) -> Vec<Step> {
        let from = self.o.differs.unwrap_or(u64::MAX);
        if let Some(c) = changes.iter_mut().find(|c| c.revision >= from && c.writes.len() == 1)
            && !self.spoilt.swap(true, Ordering::SeqCst)
        {
            let odd = Write::Put(crate::Key::new("odd", "x"), vec![1]);
            c.writes = c.writes.iter().cloned().chain([odd]).collect();
        }
        changes
    }
    fn tell(&self, changes: Vec<Step>, revision: u64) {
        let mut guard = self.hub.lock().unwrap();
        let hub = &mut *guard;
        hub.revision = revision;
        for c in changes {
            let c = Change::new(c.revision, &c.writes, OWN);
            if c.keys.is_empty() {
                continue;
            }
            #[cfg(test)]
            if self.o.has(Flaw::WatchGap) && fastrand::u8(..) < 3 {
                continue;
            }
            hub.bytes += c.keys.iter().map(|t| 64 + t.key.key.len() as u64).sum::<u64>();
            hub.history.push_back(Told { change: c.clone(), bytes: hub.bytes });
            // The first entry's own bytes do not count: what matters is how far its reader is behind.
            while hub.history.len() > self.o.history
                || (hub.history.len() > 1 && hub.bytes - hub.history[0].bytes > self.o.history_bytes)
            {
                hub.history.pop_front();
            }
            let kept = hub.history.len();
            hub.watchers.retain(|w| {
                // What a reader has not taken yet are the newest changes, so the history tells its size.
                let unread = w.max_capacity() - w.capacity();
                unread < kept && w.try_send(c.clone()).is_ok()
            });
        }
    }

    /// Everything applied so far survives a crash after this.
    async fn flush(self: &Arc<Self>) -> io::Result<()> {
        let me = self.clone();
        self.blocking(move || {
            me.unsaved.lock().unwrap().since = None;
            let mut s = me.state.lock().unwrap();
            let r = s.revision();
            s.apply(&[], r, true).map_err(|e| other(format!("cannot flush the state file: {e}")))
        })
        .await
        .inspect_err(|e| {
            self.stop(e.to_string());
        })
    }
    /// Writes a snapshot of what is applied now. An error changes nothing, and it can be tried again. openraft
    /// has to be told afterwards: only then does it give up the beginning of the log.
    pub async fn saved(self: &Arc<Self>) -> io::Result<(Meta, SnapFile)> {
        let _one = self.saving.lock().await;
        let (records, bytes) = {
            let u = self.unsaved.lock().unwrap();
            (u.records, u.bytes)
        };
        let view = self.view();
        // openraft would count record 0 as gone, and a member that starts with it finds nothing applied.
        if view.revision() == 0 {
            return Err(io::Error::other("nothing is applied yet"));
        }
        self.flush().await?;
        let me = self.clone();
        let r = self
            .blocking(move || {
                let path = saved::save(&*me.o.files, &me.d.snapshots, &*view)?;
                open_snapshot(&*me.o.files, &path, view.revision(), &Known::of(&*view))
                    .map_err(|error| SaveError::File(LogError::Io { path, error }))
            })
            .await;
        match r {
            Ok(s) => {
                *self.newest.lock().unwrap() = Some(s.clone());
                {
                    let mut u = self.unsaved.lock().unwrap();
                    (u.records, u.bytes) = (u.records.saturating_sub(records), u.bytes.saturating_sub(bytes));
                }
                if let Err(e) = self.clean().await {
                    eprintln!("store: cannot remove old files: {e}");
                }
                Ok(s)
            }
            Err(SaveError::State(e)) => {
                let _ = replace(&*self.o.files, &self.d.rebuild, b"");
                let why = format!(
                    "the state file is damaged: {e}. It is built again from the log at the next start"
                );
                self.stop(why.clone());
                Err(io::Error::other(why))
            }
            Err(SaveError::File(e)) => {
                let _ = self.o.files.remove(&self.d.snapshots.join("new.tmp"));
                Err(other(e))
            }
        }
    }
    /// Keeps two snapshots and every log file that the older one needs.
    async fn clean(self: &Arc<Self>) -> io::Result<()> {
        let me = self.clone();
        let keep = self
            .blocking(move || -> Result<Option<u64>, LogError> {
                let files = &*me.o.files;
                let snapshots = numbered(files, &me.d.snapshots, "snap")?;
                let [old @ .., (keep, _), _] = &snapshots[..] else { return Ok(None) };
                for (_, p) in old {
                    files.remove(p).map_err(io_at(p))?;
                }
                let purged = me.log().records.ends().0.map_or(0, |p| p.1);
                let first = (*keep).min(purged);
                let view = me.view();
                for (n, path) in me.log().records.files_up_to(first) {
                    export(files, n, &path, &me.d.audit, me.o.audit, &*view)?;
                }
                Ok(Some(first + 1))
            })
            .await
            .map_err(other)?;
        match keep {
            // Files that begin before `first` and end before it are finished.
            Some(first) => {
                let files = self.log().records.files_up_to(first - 1);
                match files.last() {
                    Some((n, _)) => self.log().order(|done| Job::Drop(n + 1, done)).await,
                    None => Ok(()),
                }
            }
            None => Ok(()),
        }
    }
    /// Takes over the state of another member, which is newer than everything here.
    pub async fn install(self: &Arc<Self>, meta: Meta, snap: SnapFile) -> io::Result<()> {
        let _one = self.saving.lock().await;
        let n = meta.last_log_id.as_ref().map_or(0, |l| l.index());
        // From now on it is no damage when the log ends before the state.
        self.log()
            .order(|done| Job::Remember(Box::new(move |m| m.installed = m.installed.max(n)), done))
            .await?;
        let me = self.clone();
        self.blocking(move || me.switch(meta, snap, n)).await.inspect_err(|e| {
            self.stop(format!("cannot take over the state of another member: {e}"));
        })?;
        let format = format_of(&*self.view());
        self.log()
            .order(|done| Job::Remember(Box::new(move |m| m.format = m.format.max(format)), done))
            .await?;
        if format > version::FORMAT {
            let why = LogError::Newer { format }.to_string();
            self.stop(format!("cannot use the state of another member: {why}"));
            return Err(other(why));
        }
        Ok(())
    }
    fn switch(&self, meta: Meta, snap: SnapFile, n: u64) -> io::Result<()> {
        let files = &*self.o.files;
        let path = self.d.snapshots.join(name(n, "snap"));
        if path != snap.path {
            files.rename(&snap.path, &path)?;
            files.sync_dir(&self.d.snapshots)?;
        }
        let mut state = self.state.lock().unwrap();
        // The old one stays open and readable for whoever still looks at it.
        let new = filled(files, &self.d, &self.o, Some(&path)).map_err(other)?;
        let (was, now) = (self.view(), new.view().map_err(other)?);
        if let Some(k) = &self.o.keeper {
            k.replaced(&*was.as_snapshot(), &*now.clone().as_snapshot()).map_err(other)?;
        }
        *self.view.lock().unwrap() = now;
        *state = Box::new(new);
        *self.newest.lock().unwrap() = Some((meta, SnapFile { path, ..snap }));
        self.digests.lock().unwrap().clear();
        crate::seen("a snapshot of another member taken over");
        #[cfg(test)]
        if self.o.has(Flaw::WatchOverInstall) {
            self.hub.lock().unwrap().revision = n;
            return Ok(());
        }
        let mut hub = self.hub.lock().unwrap();
        // Nobody can be told what changed in between, so everybody looks again.
        hub.watchers.clear();
        hub.history.clear();
        hub.revision = n;
        Ok(())
    }

    pub fn room(&self) -> Room {
        let mut room = self.room.lock().unwrap();
        if room.1 == Room::Enough && room.0 > Instant::now() {
            return Room::Enough;
        }
        let r = match (self.o.free)(&self.d.root) {
            Some(f) if f < 0.05 => Room::UrgentOnly,
            Some(f) if f < 0.10 => Room::NoNewObjects,
            _ => Room::Enough,
        };
        if r != room.1 {
            let word =
                ["has enough room", "is below 10%: no new objects", "is below 5%: only deletes and status"];
            eprintln!("store: the disk {}", word[r as usize]);
        }
        *room = (Instant::now() + Duration::from_secs(1), r);
        r
    }
    fn refuses(&self, b: &Batch) -> bool {
        let room = self.room();
        let urgent = b.urgent || b.writes.iter().all(|w| matches!(w, Write::Delete(_)));
        match room {
            Room::Enough => false,
            _ if urgent => false,
            Room::UrgentOnly => true,
            Room::NoNewObjects => {
                let v = self.view();
                b.writes.iter().any(|w| {
                    matches!(w, Write::Put(k, _) if k.table == self.o.objects && v.get(fixed(&k.table), &k.key).is_none())
                })
            }
        }
    }
    pub fn status(&self) -> Status {
        let members = self.applied().map(|x| x.1).unwrap_or_default();
        let digests = self.digests.lock().unwrap().iter().copied().collect();
        let places = members.nodes().map(|(_, p)| p.clone()).collect();
        let (applied, room) = (self.view().revision(), self.room());
        let beside = self.beside.lock().unwrap().clone();
        Status { id: self.id, applied, room, digests, places, program: self.o.program.clone(), beside }
    }
    /// This member applied something differently. The next start goes back to where all were equal.
    pub fn differs(&self, at: u64) {
        let good = self.agreed.load(Ordering::SeqCst);
        let _ = replace(&*self.o.files, &self.d.rebuild, good.to_string().as_bytes());
        self.stop(format!(
            "the content differs from the other members at record {at}. It is built again at the next start"
        ));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Room {
    Enough,
    NoNewObjects,
    UrgentOnly,
}

/// What records change, and the answer for each. Nothing but the records and the state may matter here.
fn decide(view: &dyn View, records: &[Record], skip: &[u64]) -> (Vec<Step>, Vec<Verdict>) {
    let mut term = Known::of(view).term;
    // Revisions of keys that earlier records of this group wrote.
    let mut fresh: HashMap<&Key, Option<u64>> = HashMap::new();
    let mut changes = Vec::new();
    let mut verdicts = Vec::with_capacity(records.len());
    for r in records {
        let mut own = Vec::new();
        if term != Some(r.term) {
            term = Some(r.term);
            own.push(Write::Put(Key::new(OWN, TERM), r.term.to_le_bytes().to_vec()));
        }
        let mut writes: &[Write] = &[];
        let verdict = match &r.content {
            _ if skip.contains(&r.number) => Verdict::Nothing,
            Content::Blank => Verdict::Nothing,
            Content::Members(m) => {
                if let Ok(members) = kermanich_proto::wire::decode(m) {
                    let m = MembersAt { at: Some((r.term, r.number)), members };
                    own.push(Write::Put(Key::new(OWN, MEMBERS), m.bytes()));
                }
                Verdict::Nothing
            }
            Content::Batch(b) if b.term.is_some_and(|t| t != r.term) => Verdict::OldTerm,
            Content::Batch(b) => {
                let wrong = b.conditions.iter().find_map(|c| {
                    let (key, want) = match c {
                        Condition::Is(k, r) => (k, Some(*r)),
                        Condition::Absent(k) => (k, None),
                    };
                    let found = match fresh.get(key) {
                        Some(r) => *r,
                        None => view.get(fixed(&key.table), &key.key).map(|e| e.revision),
                    };
                    (found != want).then(|| Verdict::Conflict { key: key.clone(), found })
                });
                wrong.unwrap_or_else(|| {
                    writes = &b.writes;
                    for w in writes {
                        fresh.insert(w.key(), matches!(w, Write::Put(..)).then_some(r.number));
                    }
                    Verdict::Written(r.number)
                })
            }
        };
        verdicts.push(verdict);
        if !writes.is_empty() || !own.is_empty() {
            let writes = writes.iter().cloned().chain(own).collect();
            changes.push(Step { revision: r.number, writes });
        }
    }
    (changes, verdicts)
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

pub(crate) fn applied(v: &dyn View) -> Result<(Option<LogId>, StoredMembers), String> {
    let k = Known::of(v);
    let id = k.term.map(|t| log_id((t, v.revision())));
    if k.members.is_empty() {
        return Ok((id, StoredMembers::default()));
    }
    let m = MembersAt::read(&k.members).ok_or("the state file has an unreadable list of members")?;
    Ok((id, m))
}
/// The row that `format_of` reads, in a store that has only ever had programs of this release.
pub fn newest_format(table: Table, key: &str) -> Option<crate::Entry> {
    let value = version::FORMAT.to_le_bytes().to_vec();
    (table == OWN && key == FORMAT).then(|| crate::Entry { value: value.into(), revision: 0 })
}
/// The newest format that may be written, as of this revision.
pub fn format_of(v: &dyn Snapshot) -> u32 {
    let row = v.get(OWN, FORMAT).and_then(|e| e.value[..].try_into().ok());
    row.map_or(1, u32::from_le_bytes)
}
pub(crate) fn raises_format(to: u32, term: u64) -> Batch {
    let writes = vec![Write::Put(Key::new(OWN, FORMAT), to.to_le_bytes().to_vec())];
    Batch { writes, urgent: true, term: Some(term), ..Batch::default() }
}
/// The format that this record allows, if it does.
pub(crate) fn raised_by(r: &Record) -> Option<u32> {
    let Content::Batch(b) = &r.content else { return None };
    let row = |w: &Write| match w {
        Write::Put(k, v) if k.table == OWN && k.key == FORMAT => {
            Some(u32::from_le_bytes(v[..].try_into().ok()?))
        }
        _ => None,
    };
    b.term.is_none_or(|t| t == r.term).then(|| b.writes.iter().find_map(row)).flatten()
}
fn history(v: &dyn View) -> Option<u64> {
    v.get(OWN, HISTORY).and_then(|e| e.value[..].try_into().ok()).map(u64::from_le_bytes)
}

pub(crate) fn open_snapshot(
    files: &dyn Files,
    path: &Path,
    revision: u64,
    known: &Known,
) -> io::Result<(Meta, SnapFile)> {
    let last_membership = match known.members.is_empty() {
        true => StoredMembers::default(),
        false => MembersAt::read(&known.members).ok_or_else(|| other("unreadable list of members"))?,
    };
    let file = files.open(path)?;
    let meta = Meta { last_log_id: known.term.map(|t| log_id((t, revision))), last_membership };
    Ok((meta, SnapFile { path: path.into(), size: file.len()?, file }))
}

#[derive(Clone)]
pub struct Dirs {
    pub root: PathBuf,
    pub log: PathBuf,
    pub snapshots: PathBuf,
    pub audit: PathBuf,
    pub state: PathBuf,
    /// Written when the state turned out to be wrong: the next start builds it again. A number in it
    /// means: from a snapshot no newer than this.
    pub rebuild: PathBuf,
}
fn io(p: &Path) -> impl Fn(io::Error) -> OpenError + '_ {
    move |error| OpenError::Io { path: p.into(), error }
}
impl Dirs {
    pub fn new(files: &dyn Files, root: &Path) -> Result<Dirs, OpenError> {
        let d = Dirs {
            root: root.into(),
            log: root.join("log"),
            snapshots: root.join("snapshots"),
            audit: root.join("audit"),
            state: root.join("state.redb"),
            rebuild: root.join("state.rebuild"),
        };
        for x in [&d.log, &d.snapshots, &d.audit] {
            files.make_dir(x).map_err(io(x))?;
        }
        files.sync_dir(root).map_err(io(root))?;
        Ok(d)
    }
}

/// Everything read and checked, but nothing running.
pub(crate) struct Opened {
    pub state: Box<dyn State>,
    pub hands: Hands,
    pub newest: Option<(Meta, SnapFile)>,
}
pub(crate) fn take_lock(files: &dyn Files, dir: &Path) -> Result<Box<dyn Any + Send + Sync>, OpenError> {
    files.make_dir(dir).map_err(io(dir))?;
    files.lock(&dir.join("lock")).map_err(|e| match e.kind() {
        io::ErrorKind::WouldBlock => OpenError::Busy(dir.into()),
        _ => OpenError::Io { path: dir.into(), error: e },
    })
}
pub(crate) fn open_files(d: &Dirs, o: &Options) -> Result<Opened, OpenError> {
    read_files(d, o).map_err(|e| match e {
        LogError::Io { path, error } => OpenError::Io { path, error },
        LogError::Newer { format } => OpenError::Newer { dir: d.root.clone(), format },
        e @ LogError::Damaged { record, .. } => {
            let last = numbered(&*o.files, &d.snapshots, "snap").ok().and_then(|s| s.last().cloned());
            let snapshot = match last {
                Some((r, p)) => format!("Newest snapshot: {} with everything up to record {r}", p.display()),
                None => "There is no snapshot yet".into(),
            };
            OpenError::Damaged {
                what: e.to_string(),
                good: record.saturating_sub(1),
                dir: d.root.clone(),
                snapshot,
            }
        }
    })
}
fn read_files(d: &Dirs, o: &Options) -> Result<Opened, LogError> {
    let files = &*o.files;
    let _ = files.remove(&d.snapshots.join("incoming"));
    let member = MemberFile::load(&o.files, &d.root)?;
    let now = member.as_ref().map(|m| m.now.clone());
    let purged = now.as_ref().and_then(|m| m.purged);
    let (floor, installed) = (purged.map_or(0, |p| p.1), now.as_ref().map_or(0, |m| m.installed));
    let first = numbered(files, &d.log, "seg")?.first().map(|f| f.0);

    let mut snapshots = numbered(files, &d.snapshots, "snap")?;
    let newest_name = snapshots.last().map_or(0, |s| s.0);
    // Only whole snapshots count: one of them may go to another member soon.
    while let Some((n, path)) = snapshots.last() {
        match saved::check(files, path) {
            Ok((r, _)) if r == *n => break,
            r => {
                let why = r.err().unwrap_or_else(|| "its name is wrong".into());
                crate::seen("a damaged snapshot");
                eprintln!("store: the snapshot {} cannot be used: {why}", path.display());
                files.rename(path, &path.with_extension("damaged")).map_err(io_at(path))?;
                snapshots.pop();
            }
        }
    }
    let state_io = |e: String| LogError::Io { path: d.state.clone(), error: other(e) };
    // The state needs every record after it that the log has given up.
    let reaches = |r: u64| r >= floor || first.is_some_and(|f| f <= r + 1);
    let mut trusted = u64::MAX;
    let old = if files.exists(&d.rebuild) {
        let b = files::read(files, &d.rebuild).map_err(io_at(&d.rebuild))?;
        trusted = std::str::from_utf8(&b).ok().and_then(|s| s.parse().ok()).unwrap_or(u64::MAX);
        Err("it did not match its checksums".to_owned())
    } else if !files.exists(&d.state) {
        Err("it is missing".to_owned())
    } else {
        Redb::open(files, &d.state, o.cache).and_then(|s| match s.revision() {
            // A new member applies record 0 (who the members are), saves it as a snapshot and gives it up in the log.
            // All that can happen before the state file is safe, and then an empty one looks like one at record 0.
            _ if purged.is_some() && Known::of(&*s.view()?).term.is_none() => {
                Err("it does not say who the members are".into())
            }
            r if !reaches(r) || first.is_some_and(|f| f > r + 1 && floor == 0) => {
                Err("it is older than the log".into())
            }
            r if r < installed && snapshots.last().is_some_and(|x| x.0 >= installed) => {
                Err("a newer one came from another member".into())
            }
            _ => Ok(s),
        })
    };
    let mut state = match old {
        Ok(s) => s,
        Err(why) => {
            if first.is_some() || !snapshots.is_empty() || files.exists(&d.state) {
                crate::seen("the state built again");
                eprintln!("store: building the state again, because {why}");
            }
            if files.exists(&d.state) {
                files.rename(&d.state, &d.root.join("state.redb.damaged")).map_err(io_at(&d.state))?;
            }
            // Later ones may have the same mistake, and raft would start from the newest.
            while let Some((_, path)) = snapshots.last().filter(|s| s.0 > trusted) {
                files.rename(path, &path.with_extension("differs")).map_err(io_at(path))?;
                snapshots.pop();
            }
            let good = snapshots.last();
            if trusted != u64::MAX && good.is_none_or(|s| !reaches(s.0)) && !reaches(0) {
                return Err(LogError::Damaged {
                    path: d.snapshots.clone(),
                    at: 0,
                    record: trusted + 1,
                    what:
                        "the content differs from the other members, and there is no older copy to start from"
                            .into(),
                });
            }
            filled(files, d, o, good.map(|s| &*s.1)).map_err(state_io)?
        }
    };
    // Both are written after the log, so whatever they hold was confirmed.
    let known = state.revision().max(newest_name);
    let file_bytes = o.file_bytes;
    let mut log = Writer::open(&o.files, &d.log, known, installed, purged, file_bytes)?;
    #[cfg(test)]
    {
        log.no_flush = o.has(Flaw::NoFlush);
    }
    let until = match &now {
        Some(_) => floor,
        // The log of build 1: one machine, so everything in it was confirmed.
        None => log.records.ends().1.map_or(0, |l| l.1),
    };
    let skip = now.as_ref().map_or(&[][..], |m| &m.skip);
    replay(d, o.keeper.as_deref(), &mut state, &log, until, skip)?;
    let mut member = match member {
        Some(m) => m,
        None => found(d, o, &mut state, &mut log)?,
    };
    let format = state.view().map(|v| format_of(&*v)).map_err(state_io)?;
    if format > member.now.format {
        // A snapshot of another member said so, and we ended before that was written down.
        let path = d.root.join(FILE);
        member.save(Member { format, ..member.now.clone() }).map_err(io_at(&path))?;
    }
    if format > version::FORMAT {
        return Err(LogError::Newer { format });
    }
    let _ = files.remove(&d.rebuild);
    let _ = files.sync_dir(&d.root);

    let view = state.view().map_err(state_io)?;
    let known = Known::of(&*view);
    // Number 0 counts too: it says who the members are, and stands only in the state and in snapshots.
    if known.term.is_none() && member.now.purged.is_some() {
        let what =
            "the state file and every snapshot are damaged or missing, and the log does not have this record";
        return Err(LogError::Damaged { path: d.root.clone(), at: 0, record: floor, what: what.into() });
    }
    // What the log does not have, a snapshot must have. When the log ends before the state, which came from another
    // member, openraft gives up the log up to the state (`get_initial_state`, `storage/helper.rs` of 0.10.2).
    let gone = match log.records.ends().1.map_or(0, |l| l.1) < view.revision() {
        true => view.revision(),
        false => member.now.purged.map_or(0, |p| p.1),
    };
    let newest = match snapshots.last() {
        Some((n, p)) if *n >= gone => {
            let (_, known) = saved::head(files, p).map_err(|e| io_at(p)(other(e)))?;
            // A snapshot of build 1 says nothing about members.
            (known.term.is_some())
                .then(|| open_snapshot(files, p, *n, &known).map_err(io_at(p)))
                .transpose()?
        }
        _ => None,
    };
    let newest = match newest {
        // A member may ask for records that the log has given up already.
        None if known.term.is_some() => {
            let p = saved::save(files, &d.snapshots, &*view).map_err(|e| match e {
                SaveError::State(e) => state_io(e),
                SaveError::File(e) => e,
            })?;
            Some(open_snapshot(files, &p, view.revision(), &known).map_err(io_at(&p))?)
        }
        n => n,
    };
    Ok(Opened { state: Box::new(state), hands: Hands { log, member }, newest })
}

/// Applies records that are confirmed for sure.
pub(crate) fn replay(
    d: &Dirs,
    keeper: Option<&dyn Keeper>,
    state: &mut Redb,
    log: &Writer,
    until: u64,
    skip: &[u64],
) -> Result<(), LogError> {
    let failed = |e: String| LogError::Io { path: d.state.clone(), error: other(e) };
    while state.revision() < until {
        let from = state.revision() + 1;
        let missing = |why: String| {
            let what = format!("record {from} is needed to build the state, but {why}");
            LogError::Damaged { path: d.log.clone(), at: 0, record: from, what }
        };
        let records = log.records.read_raw(from, until + 1).map_err(|e| missing(e.to_string()))?;
        let last = records.last().map(|r| r.number).ok_or_else(|| missing("it is not there".into()))?;
        let view = state.view().map_err(failed)?;
        let (changes, _) = decide(&*view, &records, skip);
        if let Some(k) = keeper {
            k.before(&*view.as_snapshot(), &changes).map_err(failed)?;
        }
        state.apply(&changes, last, last >= until).map_err(failed)?;
    }
    Ok(())
}

/// A new state file, empty or from a snapshot.
pub(crate) fn filled(files: &dyn Files, d: &Dirs, o: &Options, from: Option<&Path>) -> Result<Redb, String> {
    let new = d.root.join("state.new");
    files.create(&new).map_err(|e| e.to_string())?;
    let mut state = Redb::open(files, &new, o.cache)?;
    if let Some(path) = from {
        saved::restore(files, path, &mut state)?;
    }
    files.rename(&new, &d.state).and_then(|()| files.sync_dir(&d.root)).map_err(|e| e.to_string())?;
    Ok(state)
}

/// The rows that make the content belong to one store with these members.
pub(crate) fn claim(state: &mut Redb, at: At, id: u64, place: Place, history: u64) -> Result<(), String> {
    let members =
        Members::new([[id].into()].into(), BTreeMap::from([(id, place)])).map_err(|e| e.to_string())?;
    let writes = [
        Write::Put(Key::new(OWN, TERM), at.0.to_le_bytes().to_vec()),
        Write::Put(Key::new(OWN, MEMBERS), MembersAt { at: Some(at), members }.bytes()),
        Write::Put(Key::new(OWN, HISTORY), history.to_le_bytes().to_vec()),
    ];
    state.apply(&[Step { revision: at.1, writes: writes.into() }], at.1, true)
}
pub(crate) fn new_id() -> u64 {
    fastrand::u64(1..1 << 53)
}

/// This folder has no identity yet. It is empty, or comes from build 1.
fn found(d: &Dirs, o: &Options, state: &mut Redb, log: &mut Writer) -> Result<MemberFile, LogError> {
    let file = d.root.join(FILE);
    let view = state.view().map_err(|e| LogError::Io { path: d.state.clone(), error: other(e) })?;
    let before = applied(&*view).map(|x| x.1.voter_ids().count()).unwrap_or(usize::MAX);
    if log.raft || before > 1 {
        let what = "the file is missing, so nobody knows which member this is and for whom it voted".into();
        return Err(LogError::Damaged { path: file, at: 0, record: view.revision() + 1, what });
    }
    #[cfg(test)]
    let new_id = || o.old_id.unwrap_or_else(new_id);
    let mut member = Member {
        id: new_id(),
        vote: None,
        purged: None,
        installed: 0,
        skip: vec![],
        friends: vec![],
        format: format_of(&*view),
    };
    let last = log.records.ends().1;
    match &o.start {
        Start::Join { friends } if last.is_none() && view.revision() == 0 => member.friends = friends.clone(),
        _ => {
            let at = last.unwrap_or((0, 0));
            let at = (at.0, at.1.max(view.revision()));
            claim(state, at, member.id, o.place.clone(), new_id())
                .map_err(|e| LogError::Io { path: d.state.clone(), error: other(e) })?;
            member.purged = Some(at);
            // The next term has to be a new one.
            member.vote = Some((at.0, member.id, false));
            log.records.purge(at);
        }
    }
    MemberFile::create(&o.files, &d.root, member).map_err(io_at(&file))
}

impl DiskStore {
    pub async fn open(dir: &Path, o: Options) -> Result<DiskStore, OpenError> {
        let lock = take_lock(&*o.files, dir)?;
        let d = Dirs::new(&*o.files, dir)?;
        let (d2, o2) = (d.clone(), o.clone());
        let work = move || open_files(&d2, &o2);
        let opened = match o.threads {
            true => tokio::task::spawn_blocking(work).await.map_err(|e| io(dir)(other(e)))?,
            false => work(),
        }?;
        Self::run(d, o, opened, lock).await
    }
    async fn run(
        d: Dirs,
        o: Options,
        opened: Opened,
        lock: Box<dyn Any + Send + Sync>,
    ) -> Result<DiskStore, OpenError> {
        let Opened { state, hands, newest } = opened;
        let root = d.root.clone();
        let failed = |e: &dyn std::fmt::Display| io(&root)(other(e));
        let view = state.view().map_err(|e| failed(&e))?;
        let m = hands.member.now.clone();
        let (jobs, from) = tokio::sync::mpsc::unbounded_channel();
        let log = LogStore {
            records: hands.log.records.clone(),
            jobs,
            vote: Arc::new(Mutex::new(m.vote.map(vote_of))),
            #[cfg(test)]
            flaw: o.flaw,
        };
        let saved = newest.as_ref().and_then(|n| n.0.last_log_id.as_ref().map(|l| l.index())).unwrap_or(0);
        let shared = Arc::new(Shared {
            hub: Mutex::new(Hub { revision: view.revision(), ..Hub::default() }),
            unsaved: Mutex::new(Unsaved {
                records: view.revision().saturating_sub(saved),
                bytes: 0,
                since: None,
            }),
            view: Mutex::new(view),
            state: Mutex::new(state),
            id: m.id,
            skip: m.skip,
            friends: m.friends,
            newest: Mutex::new(newest),
            digests: Mutex::default(),
            beside: Mutex::default(),
            agreed: AtomicU64::new(0),
            stopped: OnceLock::new(),
            wake: tokio::sync::Notify::new(),
            quiet_until: Mutex::default(),
            log: log.clone().into(),
            saving: tokio::sync::Mutex::new(()),
            room: Mutex::new((Instant::now(), Room::Enough)),
            closed: AtomicBool::new(false),
            busy: Arc::new(watch::Sender::new(0)),
            #[cfg(test)]
            spoilt: AtomicBool::new(false),
            lock: Mutex::new(Some(lock)),
            d,
            o,
        });
        let (over, ended) = watch::channel(false);
        let writer = work(shared.clone(), hands, from, over).map_err(|e| failed(&e))?;

        let c = Config {
            cluster_name: "kermanich".into(),
            heartbeat_interval: HEARTBEAT.as_millis() as u64,
            election_timeout_min: SILENCE.as_millis() as u64,
            election_timeout_max: SILENCE.as_millis() as u64 * 3 / 2,
            // A new member may need a long time for the whole content.
            install_snapshot_timeout: 600_000,
            snapshot_policy: SnapshotPolicy::Never,
            max_in_snapshot_log_to_keep: shared.o.keep_records,
            enable_pre_vote: Some(true),
            ..Config::default()
        };
        let c = Arc::new(c.validate().map_err(|e| failed(&e))?);
        let peers = Arc::new(Peers::new(shared.clone()));
        let raft = Raft::new(m.id, c, Factory(peers.clone()), log, Machine(shared.clone()))
            .await
            .map_err(|e| failed(&e))?;
        // As the log says, not the state, which may not have the newest list yet. The metrics are empty until
        // the other task has started, so it is asked.
        let id = m.id;
        let alone = raft.with_raft_state(move |s| s.membership_state.effective().voter_ids().eq([id]));
        let alone = alone.await.map_err(|e| failed(&e))?;
        if alone {
            // There is nobody to wait for.
            let _ = raft.trigger().elect(false).await;
        }
        let (tell, leading) = watch::channel(Leading::default());
        let inner = Inner { shared, raft, peers, leading, writer: Mutex::new(writer), ended };
        let store = DiskStore(Arc::new(inner));
        Runtime::spawn(watch_leader(store.0.raft.clone(), store.0.shared.clone(), tell));
        Runtime::spawn(housekeeping(store.0.raft.clone(), store.0.shared.clone()));
        Runtime::spawn(crate::net::look_around(Arc::downgrade(&store.0)));
        if alone {
            // Everything in the log was confirmed, so whoever opens the store wants to see it.
            let mut l = store.leading();
            let _ = tokio::time::timeout(Duration::from_secs(20), l.wait_for(|l| l.me.is_some())).await;
        }
        Ok(store)
    }

    /// Why the store stopped, if it did. From then on only reading works, and the program should exit.
    pub fn stopped(&self) -> Option<&str> {
        self.0.shared.stopped()
    }
    /// Changes when the store was recovered from one member, so that others can tell the two apart.
    pub fn history(&self) -> Option<u64> {
        self.0.shared.history()
    }
    pub fn id(&self) -> u64 {
        self.0.shared.id
    }
    /// Reads everything again and compares it with the sums kept meanwhile. Gives the revision and one
    /// number for the whole content. Takes a while: call it outside of the async threads.
    pub fn content(&self) -> Result<(u64, u128), String> {
        let v = self.0.shared.view();
        crate::state::check(&*v)?;
        Ok((v.revision(), crate::state::whole(v.sums())))
    }
    /// Writes everything that is applied now into one file, reads it back and gives its path and revision.
    /// The file stays until two newer ones exist.
    pub async fn save(&self) -> io::Result<(PathBuf, u64)> {
        let (meta, file) = self.0.shared.saved().await?;
        // It finds what was just written, and shortens the log.
        let _ = self.0.raft.trigger().snapshot().await;
        Ok((file.path, meta.last_log_id.map_or(0, |l| l.index())))
    }
    /// Who leads. Work that must run once runs only while `me` is there, with its term in every batch.
    pub fn leading(&self) -> watch::Receiver<Leading> {
        self.0.leading.clone()
    }
    /// Returns when everything is safe and the folder is free again.
    pub async fn close(&self) {
        let s = &self.0.shared;
        s.closed.store(true, Ordering::SeqCst);
        let _ = self.0.raft.shutdown().await;
        if s.stopped().is_none() {
            let _ = s.flush().await;
        }
        s.stop("it was closed".into());
        let mut ended = self.0.ended.clone();
        let _ = ended.wait_for(|x| *x).await;
        if let Some(w) = self.0.writer.lock().unwrap().take() {
            let _ = w.join();
        }
        // A snapshot on its way would land in the folder of the next one who opens it.
        let _ = s.busy.subscribe().wait_for(|n| *n == 0).await;
        // Redb writes once more when it ends, so this comes before anybody else may open the file.
        let state = std::mem::replace(&mut *s.state.lock().unwrap(), Box::new(crate::state::Closed));
        drop(state);
        s.lock.lock().unwrap().take();
    }
}

/// The one place that writes the log and the member file.
fn work(
    shared: Arc<Shared>,
    mut hands: Hands,
    mut from: UnboundedReceiver<Job>,
    over: watch::Sender<bool>,
) -> io::Result<Option<std::thread::JoinHandle<()>>> {
    /// More at once would only delay the first ones.
    const PILE: usize = 1024;
    if shared.o.threads {
        let run = move || {
            let rest = tokio::runtime::Handle::current();
            loop {
                let mut jobs = Vec::new();
                let stop = shared.wake.notified();
                let got = rest.block_on(async {
                    if shared.stopped().is_some() && from.is_empty() {
                        return 0;
                    }
                    tokio::select! {
                        biased;
                        n = from.recv_many(&mut jobs, PILE) => n,
                        () = until_stopped(&shared, stop) => 0,
                    }
                });
                if got == 0 {
                    break;
                }
                hands.work(jobs, &shared);
            }
            let _ = over.send(true);
        };
        let h = tokio::runtime::Handle::current();
        let mut run = run;
        let run = move || {
            let _in = h.enter();
            run();
        };
        return std::thread::Builder::new().name("store-log".into()).spawn(run).map(Some);
    }
    Runtime::spawn(async move {
        loop {
            let mut jobs = Vec::new();
            let stop = shared.wake.notified();
            let got = tokio::select! {
                biased;
                n = from.recv_many(&mut jobs, PILE) => n,
                () = until_stopped(&shared, stop) => 0,
            };
            if got == 0 {
                break;
            }
            // A disk takes its time, and others go on meanwhile.
            tokio::time::sleep(Duration::from_micros(fastrand::u64(50..5000))).await;
            hands.work(jobs, &shared);
        }
        let _ = over.send(true);
    });
    Ok(None)
}
async fn until_stopped(s: &Shared, first: tokio::sync::futures::Notified<'_>) {
    let mut next = Box::pin(first);
    loop {
        if s.stopped().is_some() {
            return;
        }
        next.await;
        next = Box::pin(s.wake.notified());
    }
}

async fn watch_leader(raft: Raft, shared: Arc<Shared>, tell: watch::Sender<Leading>) {
    let mut metrics = raft.metrics();
    loop {
        let now = {
            let m = metrics.borrow_watched();
            let leads = m.state == ServerState::Leader
                && m.current_leader == Some(shared.id)
                && shared.stopped().is_none()
                && shared
                    .quiet_until
                    .lock()
                    .unwrap()
                    .is_none_or(|(t, term)| term != m.current_term || t < Instant::now());
            let heard = m.membership_config.voter_ids().eq([shared.id])
                || m.last_quorum_acked.is_some_and(|t| t.elapsed() < LEASE);
            // Records of its own term are applied, so everything from earlier terms is too.
            let caught_up = Known::of(&*shared.view()).term == Some(m.current_term);
            let leader =
                m.current_leader.and_then(|l| m.membership_config.membership().get_node(&l).cloned());
            Leading { me: (leads && heard && caught_up).then_some(m.current_term), leader }
        };
        tell.send_if_modified(|old| {
            let new = *old != now;
            *old = now;
            new
        });
        if shared.stopped().is_some() {
            return;
        }
        let stop = shared.wake.notified();
        tokio::select! {
            biased;
            r = metrics.changed() => if r.is_err() {
                tell.send_modify(|l| l.me = None);
                if shared.closed.load(Ordering::SeqCst) {
                    return;
                }
                // Nobody asked for it, so something is badly wrong. Its last words say what.
                let why = match &metrics.borrow_watched().running_state {
                    Err(e) => format!(": {e}"),
                    Ok(()) => String::new(),
                };
                shared.stop(format!("the part that talks to the other members ended{why}"));
                return;
            },
            () = stop => {}
            () = tokio::time::sleep(HEARTBEAT / 2) => {}
        }
    }
}

async fn housekeeping(raft: Raft, shared: Arc<Shared>) {
    let mut next_check = Instant::now() + shared.o.check_every;
    const PAUSE: Duration = Duration::from_secs(10);
    let (mut next_save, mut pause) = (Instant::now(), PAUSE);
    loop {
        let stop = shared.wake.notified();
        tokio::select! {
            biased;
            () = stop => {}
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
        if shared.stopped().is_some() {
            let _ = raft.shutdown().await;
            return;
        }
        let (save, flush) = {
            let u = shared.unsaved.lock().unwrap();
            let save = u.records >= shared.o.snapshot_records || u.bytes >= shared.o.snapshot_bytes;
            (save, u.since.is_some_and(|t| t.elapsed() >= shared.o.state_every))
        };
        if save && Instant::now() >= next_save && shared.view().revision() > 0 {
            match shared.saved().await {
                Ok(_) => {
                    // A saved copy compares the checksums too.
                    next_check = Instant::now() + shared.o.check_every;
                    pause = PAUSE;
                    let _ = raft.trigger().snapshot().await;
                }
                // Often a full disk. Deletes and status still work, and they are what helps.
                Err(e) => {
                    crate::seen("a snapshot that could not be written");
                    eprintln!("store: no snapshot, and the log stays longer: {e}");
                    next_save = Instant::now() + pause;
                    pause = (pause * 2).min(Duration::from_secs(600));
                }
            }
        } else if flush {
            let _ = shared.flush().await;
        }
        if Instant::now() >= next_check {
            next_check = Instant::now() + shared.o.check_every;
            let view = shared.view();
            if let Err(e) = shared.blocking(move || check(&*view)).await {
                let _ = replace(&*shared.o.files, &shared.d.rebuild, b"");
                shared.stop(format!(
                    "the state file is damaged: {e}. It is built again from the log at the next start"
                ));
            }
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::SeqCst);
        self.shared.stop("nobody uses it any more".into());
    }
}
impl Inner {
    fn stopped(&self) -> Result<(), CommitError> {
        self.shared.stopped().map_or(Ok(()), |why| Err(CommitError::Stopped(why.into())))
    }
    fn ended(&self, e: impl std::fmt::Display) -> CommitError {
        self.shared.stop(format!("the part that talks to the other members ended: {e}"))
    }
    /// Mistakes on purpose. `Err`: this is the answer already.
    #[cfg(test)]
    async fn careless(&self, mut b: Batch, time: u64) -> Result<(Batch, u64), Result<u64, CommitError>> {
        let s = &self.shared;
        if s.o.has(Flaw::AnyTerm) {
            b.term = None;
        }
        if s.o.has(Flaw::EarlyConditions) {
            let v = s.view();
            for c in std::mem::take(&mut b.conditions) {
                let (key, want) = match c {
                    Condition::Is(k, r) => (k, Some(r)),
                    Condition::Absent(k) => (k, None),
                };
                let found = v.get(fixed(&key.table), &key.key).map(|e| e.revision);
                if found != want {
                    return Err(Err(CommitError::Conflict { key, found }));
                }
            }
        }
        if s.o.has(Flaw::BeforeMajority) && b.conditions.is_empty() && b.term.is_none() {
            let records = s.log().records.clone();
            let first = records.ends().1.map_or(1, |l| l.1 + 1);
            let batch = Arc::new(b);
            let (raft, p) = (self.raft.clone(), Proposal { time, batch: batch.clone() });
            let asked = Runtime::spawn(async move { raft.client_write(p).await });
            for _ in 0..500 {
                tokio::time::sleep(Duration::from_millis(1)).await;
                let mine = |r: &Record| matches!(&r.content, Content::Batch(x) if Arc::ptr_eq(x, &batch));
                let found = records.read_raw(first, u64::MAX).unwrap_or_default().into_iter().find(mine);
                if let Some(n) = found.map(|r| r.number).filter(|n| *n <= records.safe()) {
                    return Err(Ok(n));
                }
                if asked.is_finished() {
                    break;
                }
            }
            return Err(Err(CommitError::Unclear("the careless one does not know".into())));
        }
        Ok((b, time))
    }
    pub(crate) async fn write(&self, b: Batch) -> Result<u64, CommitError> {
        self.stopped()?;
        let size = size_of_batch(&b);
        if size > MAX_RECORD {
            return Err(CommitError::TooLarge(size));
        }
        if self.shared.refuses(&b) {
            return Err(CommitError::Full);
        }
        // The simulator must do the same again tomorrow, and nothing may depend on this clock.
        let time = if self.shared.o.threads { now_ms() } else { fastrand::u64(..) };
        #[cfg(test)]
        let (b, time) = match self.careless(b, time).await {
            Ok(x) => x,
            Err(done) => return done,
        };
        let p = Proposal { time, batch: Arc::new(b) };
        let asked = tokio::time::timeout(self.shared.o.commit_wait, self.raft.client_write(p));
        let leader = |l: Option<Place>| CommitError::NotLeader { leader: l.map(|p| p.name) };
        match asked.await {
            Err(_) => Err(CommitError::Unclear("a majority did not answer in time".into())),
            Ok(Ok(r)) => match r.data {
                Verdict::Written(n) => Ok(n),
                Verdict::Conflict { key, found } => Err(CommitError::Conflict { key, found }),
                Verdict::OldTerm => Err(CommitError::OldTerm),
                Verdict::Nothing => Err(CommitError::Unclear("the record was left out on purpose".into())),
            },
            // It never reached the log.
            Ok(Err(RaftError::APIError(ClientWriteError::ForwardToLeader(f)))) => Err(leader(f.leader_node)),
            Ok(Err(RaftError::APIError(e))) => Err(CommitError::Unclear(e.to_string())),
            Ok(Err(RaftError::Fatal(e))) => Err(self.ended(e)),
        }
    }
    async fn confirm(&self) -> Result<Arc<dyn Snapshot>, CommitError> {
        self.stopped()?;
        let none = |leader| CommitError::NotLeader { leader };
        let asked = self.raft.ensure_linearizable(ReadPolicy::ReadIndex);
        match tokio::time::timeout(self.shared.o.commit_wait, asked).await {
            Err(_) => Err(none(None)),
            Ok(Ok(_)) => Ok(self.shared.view().as_snapshot()),
            Ok(Err(RaftError::APIError(LinearizableReadError::ForwardToLeader(f)))) => {
                Err(none(f.leader_node.map(|p| p.name)))
            }
            Ok(Err(RaftError::APIError(LinearizableReadError::QuorumNotEnough(_)))) => Err(none(None)),
            Ok(Err(RaftError::Fatal(e))) => Err(self.ended(e)),
        }
    }
}

impl Store for DiskStore {
    fn commit(&self, b: Batch) -> Commit<'_> {
        Box::pin(self.0.write(b))
    }
    fn snapshot(&self) -> Arc<dyn Snapshot> {
        #[cfg(test)]
        if self.0.shared.o.has(Flaw::ViewAhead) {
            return Arc::new(crate::sim::check::Ahead(self.0.shared.view().as_snapshot()));
        }
        self.0.shared.view().as_snapshot()
    }
    fn confirmed(&self) -> Confirmed<'_> {
        Box::pin(self.0.confirm())
    }
    fn watch(&self, from: u64) -> Result<mpsc::Receiver<Change>, TooOld> {
        let s = &self.0.shared;
        let mut h = s.hub.lock().unwrap();
        let oldest = h.history.front().map_or(h.revision, |t| t.change.revision - 1);
        if from < oldest {
            return Err(TooOld { oldest });
        }
        let (tx, rx) = mpsc::channel(2 * s.o.history);
        for t in h.history.iter().filter(|t| t.change.revision > from) {
            let _ = tx.try_send(t.change.clone());
        }
        if s.stopped().is_none() {
            h.watchers.push(tx);
        }
        Ok(rx)
    }
}

/// Copies the audit entries of a log file, in the same format. An entry is there only if its batch was
/// accepted, and the state knows that as long as the entry exists.
fn export(
    files: &dyn Files,
    first: u64,
    from: &Path,
    to: &Path,
    table: &str,
    view: &dyn View,
) -> Result<(), LogError> {
    let mut out = Vec::new();
    for mut r in log::read_file(files, from)? {
        let Content::Batch(b) = &r.content else { continue };
        let written = |w: &&Write| {
            w.key().table == table
                && view.get(fixed(table), &w.key().key).is_none_or(|e| e.revision == r.number)
        };
        let writes: Vec<Write> = b.writes.iter().filter(written).cloned().collect();
        if !writes.is_empty() {
            r.content = Content::Batch(Arc::new(Batch { writes, urgent: true, ..Batch::default() }));
            r.encode(&mut out);
        }
    }
    if out.is_empty() {
        return Ok(());
    }
    replace(files, &to.join(name(first, "audit")), &out).map_err(io_at(to))
}

/// Checksum over everything, for tests that compare members.
#[cfg(test)]
pub(crate) fn whole_of(s: &DiskStore) -> u128 {
    whole(s.0.shared.state.lock().unwrap().sums())
}
