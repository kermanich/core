//! An ordered store of keys with one history. It knows nothing about what it holds.
//!
//! Every accepted batch gets the next revision. A batch succeeds or fails as a whole.
//!
//! One to five members keep the same log with Raft. A batch is confirmed once a majority has it on
//! disk. A revision is the number of a record in that log; some records write nothing, so revisions
//! rise with gaps.
mod disk;
pub mod files;
pub mod log;
mod member;
mod memory;
pub mod net;
mod raft;
pub mod record;
mod recover;
mod saved;
#[cfg(test)]
mod sim;
#[cfg(test)]
use sim::seen;
/// The simulator counts what its runs went through.
#[cfg(not(test))]
#[inline(always)]
fn seen(_: &'static str) {}
mod state;
pub use disk::{DiskStore, Leading, MemberState, OpenError, Options, Room, Start, format_of, newest_format};
pub use member::Member;
pub use memory::MemoryStore;
pub use net::MemberError;
pub use raft::Place;
pub use recover::{Recovered, content, prove, recover, refill, skip};
pub use state::Step;
pub use state::catches;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use std::{future::Future, pin::Pin, sync::Arc};
use tokio::sync::mpsc;

/// Tables are fixed names, such as `objects` or `by_name`.
pub type Table = &'static str;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Key {
    pub table: String,
    pub key: String,
}
impl Key {
    pub fn new(table: Table, key: impl Into<String>) -> Key {
        Key { table: table.into(), key: key.into() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Revision of the batch that last wrote this key.
    pub revision: u64,
    pub value: Arc<[u8]>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Condition {
    /// The key exists and was last written by this revision.
    Is(Key, u64),
    Absent(Key),
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Write {
    Put(Key, Vec<u8>),
    Delete(Key),
}
impl Write {
    pub fn key(&self) -> &Key {
        match self {
            Write::Put(k, _) | Write::Delete(k) => k,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Batch {
    pub conditions: Vec<Condition>,
    /// A key may appear once.
    pub writes: Vec<Write>,
    /// Allowed even when the disk is nearly full: deletes and status.
    pub urgent: bool,
    /// Refused unless the leader of this term wrote it. Whoever works for a leader sets it, so that
    /// nothing from before a change of leader is written after it.
    pub term: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CommitError {
    /// Nothing was written. `found` is the revision the key has now.
    #[error("{} in {} was changed by someone else", key.key, key.table)]
    Conflict { key: Key, found: Option<u64> },
    #[error("the disk is nearly full")]
    Full,
    /// Nothing was written. No pause makes this batch smaller.
    #[error("the change has {} MiB, and one may have {}", .0.div_ceil(1 << 20), record::MAX_RECORD >> 20)]
    TooLarge(usize),
    /// Nothing was written: another member leads, or none does right now.
    #[error("{}", leader.as_ref().map_or("there is no leader at the moment".into(), |l| format!("{l} leads")))]
    NotLeader { leader: Option<String> },
    /// Nothing was written: the batch belongs to the time of an earlier leader.
    #[error("another leader has taken over since")]
    OldTerm,
    /// The leader changed or a majority did not answer. The batch may have been written or may still
    /// be: read again before doing anything about it.
    #[error("nobody knows yet whether this was written: {0}")]
    Unclear(String),
    /// We do not know whether the batch was written. The store has stopped; the program must exit.
    #[error("the store has stopped: {0}")]
    Stopped(String),
}

/// The keys that one revision wrote, in order. Whoever wants a value reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub revision: u64,
    pub keys: Arc<[Touched]>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Touched {
    pub key: Key,
    pub deleted: bool,
}
impl Change {
    /// What was written to `skip` is nobody's business.
    fn new(revision: u64, writes: &[Write], skip: &str) -> Change {
        let seen = writes.iter().filter(|w| w.key().table != skip);
        let keys = seen.map(|w| Touched { key: w.key().clone(), deleted: matches!(w, Write::Delete(_)) });
        Change { revision, keys: keys.collect() }
    }
}
/// The history before this revision is gone. Take a snapshot and watch from there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the history starts at revision {oldest}")]
pub struct TooOld {
    pub oldest: u64,
}

/// A consistent view of one revision. It does not see later writes and does not block them.
pub trait Snapshot: Send + Sync {
    fn revision(&self) -> u64;
    fn get(&self, table: Table, key: &str) -> Option<Entry>;
    /// Keys that start with `prefix` and come after `after`, in order, at most `limit`.
    fn scan(&self, table: Table, prefix: &str, after: Option<&str>, limit: usize) -> Vec<(String, Entry)>;
}

/// Somebody who must have seen what a change removes before it is gone from this machine. It sees a change
/// again when a crash took the state back. After an error the change is not applied and the store stops.
pub trait Keeper: Send + Sync {
    fn before(&self, now: &dyn Snapshot, steps: &[Step]) -> Result<(), String>;
    /// The whole state of another member takes the place of ours.
    fn replaced(&self, old: &dyn Snapshot, new: &dyn Snapshot) -> Result<(), String>;
}

pub type Commit<'a> = Pin<Box<dyn Future<Output = Result<u64, CommitError>> + Send + 'a>>;
pub type Confirmed<'a> = Pin<Box<dyn Future<Output = Result<Arc<dyn Snapshot>, CommitError>> + Send + 'a>>;

pub trait Store: Send + Sync {
    /// Returns once the batch is safe on disk.
    fn commit(&self, b: Batch) -> Commit<'_>;
    /// What this member has applied. It may be behind, and carries its revision.
    fn snapshot(&self) -> Arc<dyn Snapshot>;
    /// The newest state, after a majority has confirmed that this member still leads.
    fn confirmed(&self) -> Confirmed<'_> {
        Box::pin(async { Ok(self.snapshot()) })
    }
    /// Every change after `from`. The channel closes when the reader falls too far behind.
    fn watch(&self, from: u64) -> Result<mpsc::Receiver<Change>, TooOld>;
}
