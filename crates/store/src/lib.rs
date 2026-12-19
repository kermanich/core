//! An ordered store of keys with one history. It knows nothing about what it holds.
//!
//! Every accepted batch gets the next revision. A batch succeeds or fails as a whole.
mod disk;
pub mod log;
mod memory;
mod saved;
mod state;
pub use disk::{DiskStore, OpenError, Options};
pub use memory::MemoryStore;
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
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CommitError {
    /// Nothing was written. `found` is the revision the key has now.
    #[error("{} in {} was changed by someone else", key.key, key.table)]
    Conflict { key: Key, found: Option<u64> },
    #[error("the disk is nearly full")]
    Full,
    /// We do not know whether the batch was written. The store has stopped; the program must exit.
    #[error("the store has stopped: {0}")]
    Stopped(String),
}

/// All writes of one revision, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub revision: u64,
    pub writes: Arc<[Write]>,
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

pub type Commit<'a> = Pin<Box<dyn Future<Output = Result<u64, CommitError>> + Send + 'a>>;

pub trait Store: Send + Sync {
    /// Returns once the batch is safe on disk.
    fn commit(&self, b: Batch) -> Commit<'_>;
    fn snapshot(&self) -> Arc<dyn Snapshot>;
    /// Every change after `from`. The channel closes when the reader falls too far behind.
    fn watch(&self, from: u64) -> Result<mpsc::Receiver<Change>, TooOld>;
}
