//! The parts that openraft asks for: the types, the log and the state that records change.
//!
//! Openraft decides what is confirmed and who leads. Everything that touches a disk is ours.
use crate::disk::Shared;
use crate::files::Handle;
use crate::log::{At, Cached, Records, Writer};
use crate::member::{Member, MemberFile};
use crate::record::{Content, Record, size_of};
use crate::*;
use futures_util::{Stream, StreamExt};
use kermanich_proto::{tls::PublicKey, wire};
use openraft::entry::RaftEntry;
use openraft::storage::{
    ApplyResponder, EntryResponder, IOFlushed, LogState, RaftLogReader, RaftLogStorage, RaftSnapshotBuilder,
    RaftStateMachine,
};
use openraft::type_config::alias::{
    EntryOf, LogIdOf, MembershipOf, SnapshotMetaOf, SnapshotOf, StoredMembershipOf, VoteOf,
};
use openraft::{EntryPayload, OptionalSend};
use std::fmt;
use std::io;
use std::ops::{Bound, RangeBounds};
use std::path::PathBuf;
use tokio::sync::{mpsc::UnboundedSender, oneshot};

#[cfg(not(test))]
pub type Runtime = openraft_rt_tokio::TokioRuntime;
#[cfg(test)]
pub type Runtime = crate::sim::Runtime;

/// Where a member is, and the key that proves it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Place {
    pub name: String,
    /// `host:port` for the other members.
    pub address: String,
    pub key: PublicKey,
}

/// A batch, and when the leader took it in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    pub time: u64,
    pub batch: Arc<Batch>,
}
impl fmt::Display for Proposal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} writes", self.batch.writes.len())
    }
}
/// What became of a record when it was applied.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    Written(u64),
    Conflict {
        key: Key,
        found: Option<u64>,
    },
    OldTerm,
    /// It was no batch.
    Nothing,
}
impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

openraft::declare_raft_types!(
    pub Types:
        D = Proposal,
        R = Verdict,
        NodeId = u64,
        Node = Place,
        Term = u64,
        // One leader per term at most, so a term is a fence.
        LeaderId = openraft::impls::leader_id_std::LeaderId<u64, u64>,
        AsyncRuntime = Runtime,
);
pub type Raft = openraft::Raft<Types, Machine>;
pub type Entry = EntryOf<Types>;
pub type LogId = LogIdOf<Types>;
pub type Vote = VoteOf<Types>;
pub type Members = MembershipOf<Types>;
pub type StoredMembers = StoredMembershipOf<Types>;
pub type Meta = SnapshotMetaOf<Types>;
pub type Snap = SnapshotOf<Types, SnapFile>;

pub fn log_id(at: At) -> LogId {
    LogId::new_term_index(at.0, at.1)
}
pub fn at(id: &LogId) -> At {
    (id.committed_leader_id().term, id.index())
}
pub fn vote_of(v: (u64, u64, bool)) -> Vote {
    if v.2 { Vote::new_committed(v.0, v.1) } else { Vote::new(v.0, v.1) }
}

/// The members, with the record that made them so.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MembersAt {
    pub at: Option<At>,
    pub members: Members,
}
impl MembersAt {
    pub fn read(b: &[u8]) -> Option<StoredMembers> {
        let m: MembersAt = wire::decode(b).ok()?;
        Some(StoredMembers::new(m.at.map(log_id), m.members))
    }
    pub fn bytes(&self) -> Vec<u8> {
        wire::encode(self).expect("members can always be written")
    }
}

pub fn record_of(e: Entry) -> Record {
    let (term, number) = at(&e.log_id());
    let (time, content) = match e.payload {
        EntryPayload::Blank => (0, Content::Blank),
        EntryPayload::Normal(p) => (p.time, Content::Batch(p.batch)),
        EntryPayload::Membership(m) => {
            (0, Content::Members(wire::encode(&m).expect("members can always be written").into()))
        }
    };
    Record { number, group: number, term, time, content }
}
pub fn entry_of(r: &Record) -> io::Result<Entry> {
    let id = log_id((r.term, r.number));
    let payload = match &r.content {
        Content::Blank => EntryPayload::Blank,
        Content::Batch(b) => EntryPayload::Normal(Proposal { time: r.time, batch: b.clone() }),
        Content::Members(m) => EntryPayload::Membership(wire::decode(m)?),
    };
    Ok(Entry::new(id, payload))
}

// ---- the log ----

type Done = oneshot::Sender<io::Result<()>>;
/// Work for the one writer, in order.
pub enum Job {
    Append(Vec<Arc<Cached>>, IOFlushed<Types>),
    Truncate(u64, Done),
    /// Nothing up to here is needed any more. `all`: and there is nothing after it.
    Purge {
        to: At,
        all: bool,
        done: Done,
    },
    Remember(Box<dyn FnOnce(&mut Member) + Send>, Done),
    /// Removes files that begin before this record.
    Drop(u64, Done),
}
pub struct Hands {
    pub log: Writer,
    pub member: MemberFile,
}
impl Hands {
    /// Does what has piled up. Appends that follow each other share one flush.
    pub fn work(&mut self, jobs: Vec<Job>, shared: &Shared) {
        let mut jobs = jobs.into_iter().peekable();
        while let Some(j) = jobs.next() {
            let (r, done) = match j {
                Job::Append(mut records, flushed) => {
                    let mut waiting = vec![flushed];
                    while let Some(Job::Append(more, f)) = jobs.next_if(|j| matches!(j, Job::Append(..))) {
                        records.extend(more);
                        waiting.push(f);
                    }
                    let r = self.log.append(&records);
                    // Before openraft hears of it: that ends then, and whoever is first says why the store has stopped.
                    if let Err(e) = &r {
                        shared.stop(e.to_string());
                    }
                    let same = |r: &io::Result<()>| match r {
                        Ok(()) => Ok(()),
                        Err(e) => Err(io::Error::new(e.kind(), e.to_string())),
                    };
                    waiting.into_iter().for_each(|f| f.io_completed(same(&r)));
                    (r, None)
                }
                Job::Truncate(n, done) => (self.log.truncate(n), Some(done)),
                Job::Purge { to, all, done } => {
                    let purged = self.member.now.purged.max(Some(to));
                    let r = self.member.save(Member { purged, ..self.member.now.clone() });
                    (r.and_then(|()| if all { self.log.reset(to.1 + 1) } else { Ok(()) }), Some(done))
                }
                Job::Remember(f, done) => {
                    let mut new = self.member.now.clone();
                    f(&mut new);
                    (if new == self.member.now { Ok(()) } else { self.member.save(new) }, Some(done))
                }
                Job::Drop(first, done) => (self.log.drop_before(first), Some(done)),
            };
            if let Err(e) = &r {
                shared.stop(e.to_string());
            }
            if let Some(done) = done {
                let _ = done.send(r);
            }
        }
    }
}

/// The log as openraft sees it. Clones read the same log.
#[derive(Clone)]
pub struct LogStore {
    pub records: Arc<Records>,
    pub jobs: UnboundedSender<Job>,
    pub vote: Arc<std::sync::Mutex<Option<Vote>>>,
    #[cfg(test)]
    pub flaw: Option<crate::sim::Flaw>,
}
fn over<T>(_: T) -> io::Error {
    io::Error::other("the store is closing")
}
impl LogStore {
    pub async fn order(&self, job: impl FnOnce(Done) -> Job) -> io::Result<()> {
        let (done, wait) = oneshot::channel();
        self.jobs.send(job(done)).map_err(over)?;
        wait.await.map_err(over)?
    }
    fn read(&self, from: u64, to: u64) -> io::Result<Vec<Entry>> {
        self.records.read(from, to)?.iter().map(entry_of).collect()
    }
}
impl RaftLogReader<Types> for LogStore {
    async fn try_get_log_entries<R: RangeBounds<u64> + Clone + fmt::Debug + OptionalSend>(
        &mut self,
        range: R,
    ) -> Result<Vec<Entry>, io::Error> {
        let from = match range.start_bound() {
            Bound::Included(n) => *n,
            Bound::Excluded(n) => n + 1,
            Bound::Unbounded => 0,
        };
        let to = match range.end_bound() {
            Bound::Included(n) => n + 1,
            Bound::Excluded(n) => *n,
            Bound::Unbounded => u64::MAX,
        };
        let mut out = self.read(from, to)?;
        // One reading has a limit, and the caller wants all of it.
        while let Some(last) = out.last().map(|e| e.log_id().index()).filter(|l| l + 1 < to) {
            let more = self.read(last + 1, to)?;
            if more.is_empty() {
                break;
            }
            out.extend(more);
        }
        Ok(out)
    }
    /// For followers: as much as fits into a message.
    async fn limited_get_log_entries(&mut self, start: u64, end: u64) -> Result<Vec<Entry>, io::Error> {
        self.read(start, end)
    }
    async fn read_vote(&mut self) -> Result<Option<Vote>, io::Error> {
        Ok(*self.vote.lock().unwrap())
    }
}
impl RaftLogStorage<Types> for LogStore {
    type LogReader = LogStore;
    async fn get_log_state(&mut self) -> Result<LogState<Types>, io::Error> {
        let (purged, last) = self.records.ends();
        Ok(LogState { last_purged_log_id: purged.map(log_id), last_log_id: last.map(log_id) })
    }
    async fn get_log_reader(&mut self) -> LogStore {
        self.clone()
    }
    async fn save_vote(&mut self, vote: &Vote) -> Result<(), io::Error> {
        #[cfg(test)]
        if self.flaw == Some(crate::sim::Flaw::VoteInMemory) {
            *self.vote.lock().unwrap() = Some(*vote);
            return Ok(());
        }
        let v = (vote.leader_id.term, vote.leader_id.voted_for, vote.committed);
        self.order(|done| Job::Remember(Box::new(move |m| m.vote = Some(v)), done)).await?;
        *self.vote.lock().unwrap() = Some(*vote);
        Ok(())
    }
    async fn append<I>(&mut self, entries: I, callback: IOFlushed<Types>) -> Result<(), io::Error>
    where
        I: IntoIterator<Item = Entry> + OptionalSend,
        I::IntoIter: OptionalSend,
    {
        let new = self.records.add(entries.into_iter().map(record_of).collect());
        self.jobs.send(Job::Append(new, callback)).map_err(over)
    }
    /// Returns once the records are gone for good: a state that comes after them must not meet them
    /// again after a crash.
    async fn truncate_after(&mut self, last: Option<LogId>) -> Result<(), io::Error> {
        let last = last.as_ref().map(at);
        self.records.cut(last);
        self.order(|done| Job::Truncate(last.map_or(0, |l| l.1), done)).await
    }
    async fn purge(&mut self, id: LogId) -> Result<(), io::Error> {
        let to = at(&id);
        let all = self.records.purge(to);
        self.order(|done| Job::Purge { to, all, done }).await
    }
}

// ---- the state ----

/// The content of a snapshot on its way to another member.
#[derive(Clone)]
pub struct SnapFile {
    pub path: PathBuf,
    /// Stays readable when a newer snapshot replaces this one.
    pub file: Arc<dyn Handle>,
    pub size: u64,
}
pub struct Machine(pub Arc<Shared>);
pub struct Builder(Arc<Shared>);
type Answers = Vec<(ApplyResponder<Types>, Verdict)>;

/// Records that are applied together.
const TOGETHER: usize = 256;
const TOGETHER_BYTES: usize = 4 << 20;

impl Machine {
    async fn together(&self, batch: Vec<EntryResponder<Types>>) -> io::Result<()> {
        // A follower hears that a record is confirmed perhaps before it has flushed it itself. The state
        // must never know a record that a crash can still take from the log.
        let last = batch.last().map_or(0, |e| e.0.log_id().index());
        let log = self.0.log();
        #[cfg(test)]
        let last = if self.0.o.has(crate::sim::Flaw::StateBeforeLog) { 0 } else { last };
        if last > log.records.safe() {
            crate::seen("a record confirmed before this member had flushed it");
            log.order(|done| Job::Remember(Box::new(|_| {}), done)).await?;
        }
        // Before anything is written in a newer format, programs that cannot read it are locked out.
        for (e, _) in batch.iter().filter(|e| matches!(e.0.payload, EntryPayload::Normal(_))) {
            if let Some(f) = crate::disk::raised_by(&record_of(e.clone())) {
                log.order(|done| Job::Remember(Box::new(move |m| m.format = m.format.max(f)), done)).await?;
            }
        }
        let shared = self.0.clone();
        let work = move || -> io::Result<Answers> {
            let (mut records, mut waiting) = (Vec::new(), Vec::new());
            for (e, r) in batch {
                records.push(record_of(e));
                waiting.push(r);
            }
            let verdicts = shared.apply(&records)?;
            Ok(waiting.into_iter().zip(verdicts).filter_map(|(w, v)| Some((w?, v))).collect())
        };
        // Whoever waits for an answer sees its own write, because readers have the new state already.
        for (w, v) in self.0.blocking(work).await? {
            w.send(v);
        }
        Ok(())
    }
}
impl RaftStateMachine<Types> for Machine {
    type SnapshotData = SnapFile;
    type SnapshotBuilder = Builder;

    async fn applied_state(&mut self) -> Result<(Option<LogId>, StoredMembers), io::Error> {
        self.0.applied()
    }
    async fn apply<S>(&mut self, mut entries: S) -> Result<(), io::Error>
    where
        S: Stream<Item = Result<EntryResponder<Types>, io::Error>> + Unpin + OptionalSend,
    {
        let (mut batch, mut bytes) = (Vec::new(), 0);
        while let Some(e) = entries.next().await {
            let e = e?;
            if let EntryPayload::Normal(p) = &e.0.payload {
                bytes += size_of(&p.batch.writes);
            }
            batch.push(e);
            if batch.len() >= TOGETHER || bytes >= TOGETHER_BYTES {
                bytes = 0;
                self.together(std::mem::take(&mut batch)).await?;
            }
        }
        if !batch.is_empty() {
            self.together(batch).await?;
        }
        Ok(())
    }
    async fn get_snapshot_builder(&mut self) -> Builder {
        Builder(self.0.clone())
    }
    /// An error of the builder ends openraft, and with it the core. So the file is there before openraft hears of
    /// it, and without one there is no builder.
    async fn try_create_snapshot_builder(&mut self, _force: bool) -> Option<Builder> {
        if self.0.newest().is_none()
            && let Err(e) = self.0.saved().await
        {
            eprintln!("store: no snapshot: {e}");
            return None;
        }
        Some(self.get_snapshot_builder().await)
    }
    async fn install_snapshot(&mut self, meta: &Meta, snapshot: SnapFile) -> Result<(), io::Error> {
        self.0.install(meta.clone(), snapshot).await
    }
    async fn get_current_snapshot(&mut self) -> Result<Option<Snap>, io::Error> {
        Ok(self.0.newest().map(|(meta, snapshot)| Snap { meta, snapshot }))
    }
}
impl RaftSnapshotBuilder<Types> for Builder {
    type SnapshotData = SnapFile;
    async fn build_snapshot(&mut self) -> Result<Snap, io::Error> {
        let (meta, snapshot) = self.0.newest().ok_or_else(|| io::Error::other("there is no snapshot"))?;
        Ok(Snap { meta, snapshot })
    }
}
