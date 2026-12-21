//! The state: every key with its latest value, built from the log. Losing it costs time, not data.
use crate::files::{Files, Handle};
use crate::*;
use redb::{
    BackendError, Database, Durability, ReadableDatabase, ReadableTable, StorageBackend, TableDefinition,
    TableError,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;

/// `table\0key` gives the revision (8 bytes) and the value.
const DATA: TableDefinition<&[u8], &[u8]> = TableDefinition::new("data");
const META: TableDefinition<&str, u64> = TableDefinition::new("meta");
/// A checksum per table, kept up to date by every change.
const SUMS: TableDefinition<&str, u128> = TableDefinition::new("sums");
const LAYOUT: u64 = 1;

/// Our own rows, next to those of the callers: what Raft needs to know about the last applied record.
/// They are part of the checksums and of every snapshot.
pub const OWN: &str = "_raft";
pub const TERM: &str = "term";
pub const MEMBERS: &str = "members";
/// Which store this is. A new number after a recovery keeps the old members away.
pub const HISTORY: &str = "history";
/// The newest format that may be written. Missing: the first one.
pub const FORMAT: &str = "format";

/// All writes of one revision, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub revision: u64,
    pub writes: Arc<[Write]>,
}
pub type Sums = BTreeMap<String, u128>;
type Each<'a> = &'a mut dyn FnMut(&[u8], &[u8]) -> Result<(), String>;

/// Where the state is kept. Another store needs only this.
pub trait State: Send {
    fn revision(&self) -> u64;
    /// All changes in one transaction, together with the revision. `safe` also flushes them and
    /// everything before them. Without it a crash may take the state back to the last safe point.
    fn apply(&mut self, changes: &[Step], revision: u64, safe: bool) -> Result<(), String>;
    fn sums(&self) -> &Sums;
    /// Fills an empty state from a snapshot file.
    fn fill(&mut self, revision: u64, entries: &mut dyn Iterator<Item = Pair>) -> Result<Sums, String>;
    fn view(&self) -> Result<Arc<dyn View>, String>;
}
pub type Pair = Result<(Vec<u8>, Vec<u8>), String>;

pub trait View: Snapshot {
    fn each(&self, f: Each<'_>) -> Result<(), String>;
    fn sums(&self) -> &Sums;
    fn as_snapshot(self: Arc<Self>) -> Arc<dyn Snapshot>;
}

fn full_key(table: &str, key: &str) -> Vec<u8> {
    [table.as_bytes(), b"\0", key.as_bytes()].concat()
}
pub(crate) fn table_of(full: &[u8]) -> &str {
    let end = full.iter().position(|b| *b == 0).unwrap_or(full.len());
    std::str::from_utf8(&full[..end]).unwrap_or("?")
}
/// The sum over a table does not depend on the order, so a change is one subtraction and one addition.
pub(crate) fn digest(key: &[u8], value: &[u8]) -> u128 {
    let h =
        Sha256::new().chain_update((key.len() as u64).to_le_bytes()).chain_update(key).chain_update(value);
    u128::from_le_bytes(h.finalize()[..16].try_into().unwrap())
}
pub(crate) fn add(s: &mut Sums, key: &[u8], value: &[u8]) {
    let table = table_of(key);
    let d = digest(key, value);
    match s.get_mut(table) {
        Some(x) => *x = x.wrapping_add(d),
        None => _ = s.insert(table.into(), d),
    }
}
/// Reads everything again and compares with the sums kept while applying.
pub(crate) fn check(v: &dyn View) -> Result<(), String> {
    let mut s = Sums::new();
    v.each(&mut |k, x| {
        add(&mut s, k, x);
        Ok(())
    })?;
    same(&s, v.sums())
}
pub(crate) fn same(a: &Sums, b: &Sums) -> Result<(), String> {
    let full = |s: &Sums| s.iter().filter(|x| *x.1 != 0).map(|(k, v)| (k.clone(), *v)).collect::<Sums>();
    let (a, b) = (full(a), full(b));
    match a.keys().chain(b.keys()).find(|t| a.get(*t) != b.get(*t)) {
        Some(t) => Err(format!("the table `{t}` differs from what was written")),
        None => Ok(()),
    }
}

/// One number for the whole content. Members that applied the same records have the same.
pub fn whole(s: &Sums) -> u128 {
    let mut h = Sha256::new();
    for (k, v) in s.iter().filter(|x| *x.1 != 0) {
        h.update((k.len() as u64).to_le_bytes());
        h.update(k);
        h.update(v.to_le_bytes());
    }
    u128::from_le_bytes(h.finalize()[..16].try_into().unwrap())
}

pub struct Redb {
    db: Database,
    revision: u64,
    sums: Sums,
}
fn e(x: impl std::fmt::Display) -> String {
    x.to_string()
}

#[derive(Debug)]
struct Backend(Arc<dyn Handle>);
impl StorageBackend for Backend {
    fn len(&self) -> Result<u64, BackendError> {
        self.0.len().map_err(BackendError::Io)
    }
    fn read(&self, at: u64, out: &mut [u8]) -> Result<(), BackendError> {
        self.0.read_at(at, out).map_err(BackendError::Io)
    }
    fn set_len(&self, len: u64) -> Result<(), BackendError> {
        self.0.set_len(len).map_err(BackendError::Io)
    }
    fn sync_data(&self) -> Result<(), BackendError> {
        self.0.sync().map_err(BackendError::Io)
    }
    fn write(&self, at: u64, data: &[u8]) -> Result<(), BackendError> {
        self.0.write_at(at, data).map_err(BackendError::Io)
    }
}

thread_local! {
    static CAUGHT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// This thread is at a place that catches panics. A hook that ends the program on every panic runs before
/// anybody can catch it, so it has to ask here first.
pub fn catches() -> bool {
    CAUGHT.get()
}

/// Stands where a store was that is closed. The file belongs to nobody then.
pub struct Closed;
impl State for Closed {
    fn revision(&self) -> u64 {
        0
    }
    fn apply(&mut self, _: &[Step], _: u64, _: bool) -> Result<(), String> {
        Err("the store is closed".into())
    }
    fn sums(&self) -> &Sums {
        static NONE: Sums = Sums::new();
        &NONE
    }
    fn fill(&mut self, _: u64, _: &mut dyn Iterator<Item = Pair>) -> Result<Sums, String> {
        Err("the store is closed".into())
    }
    fn view(&self) -> Result<Arc<dyn View>, String> {
        Err("the store is closed".into())
    }
}

impl Redb {
    /// Opens or makes the file. Every page is checked, so damage is found here and not later. The
    /// folder's lock keeps other programs away.
    pub fn open(files: &dyn Files, path: &Path, cache: usize) -> Result<Redb, String> {
        let file = if files.exists(path) { files.open(path) } else { files.create(path) };
        Redb::open_backend(file.map_err(e)?, cache)
    }
    pub(crate) fn open_backend(file: Arc<dyn Handle>, cache: usize) -> Result<Redb, String> {
        // Redb 5.0.1 panics if the length of the file changes while it looks, and may have other checks of
        // this kind. The log or a snapshot has everything, so that is one more reason to build the state
        // again, and none to stop.
        let open = std::panic::AssertUnwindSafe(|| Redb::open_file(file, cache));
        CAUGHT.set(true);
        let opened = std::panic::catch_unwind(open);
        CAUGHT.set(false);
        opened.unwrap_or_else(|_| {
            crate::seen("redb panicked at the start");
            Err("it cannot be read".into())
        })
    }
    fn open_file(file: Arc<dyn Handle>, cache: usize) -> Result<Redb, String> {
        let mut b = Database::builder();
        b.set_cache_size(cache).set_check_integrity_on_open(true);
        let db = b.create_with_backend(Backend(file)).map_err(e)?;
        let w = db.begin_write().map_err(e)?;
        let (revision, sums) = {
            w.open_table(DATA).map_err(e)?;
            let mut m = w.open_table(META).map_err(e)?;
            let layout = m.get("layout").map_err(e)?.map(|x| x.value());
            let revision = m.get("revision").map_err(e)?.map(|x| x.value());
            match (layout, revision) {
                (Some(LAYOUT), Some(_)) => {}
                (None, None) => {
                    m.insert("layout", LAYOUT).map_err(e)?;
                    m.insert("revision", 0).map_err(e)?;
                }
                _ => return Err("it has another layout".into()),
            }
            let t = w.open_table(SUMS).map_err(e)?;
            let rows = t.iter().map_err(e)?;
            let sums = rows
                .map(|r| r.map(|(k, v)| (k.value().to_owned(), v.value())).map_err(e))
                .collect::<Result<Sums, _>>()?;
            (revision.unwrap_or(0), sums)
        };
        w.commit().map_err(e)?;
        Ok(Redb { db, revision, sums })
    }
}

impl State for Redb {
    fn revision(&self) -> u64 {
        self.revision
    }
    fn sums(&self) -> &Sums {
        &self.sums
    }
    fn apply(&mut self, changes: &[Step], revision: u64, safe: bool) -> Result<(), String> {
        let mut sums = self.sums.clone();
        let mut w = self.db.begin_write().map_err(e)?;
        w.set_durability(if safe { Durability::Immediate } else { Durability::None }).map_err(e)?;
        {
            let mut t = w.open_table(DATA).map_err(e)?;
            let mut value = Vec::new();
            for c in changes {
                for x in c.writes.iter() {
                    let k = full_key(&x.key().table, &x.key().key);
                    let old = match x {
                        Write::Put(_, v) => {
                            value.clear();
                            value.extend(c.revision.to_le_bytes());
                            value.extend(v);
                            add(&mut sums, &k, &value);
                            t.insert(k.as_slice(), value.as_slice()).map_err(e)?
                        }
                        Write::Delete(_) => t.remove(k.as_slice()).map_err(e)?,
                    };
                    if let Some(old) = old {
                        let s = sums.entry(x.key().table.clone()).or_default();
                        *s = s.wrapping_sub(digest(&k, old.value()));
                    }
                }
            }
            let mut s = w.open_table(SUMS).map_err(e)?;
            for (k, v) in sums.iter().filter(|(k, v)| self.sums.get(*k) != Some(v)) {
                s.insert(k.as_str(), v).map_err(e)?;
            }
            w.open_table(META).map_err(e)?.insert("revision", revision).map_err(e)?;
        }
        w.commit().map_err(e)?;
        (self.revision, self.sums) = (revision, sums);
        Ok(())
    }
    fn fill(&mut self, revision: u64, entries: &mut dyn Iterator<Item = Pair>) -> Result<Sums, String> {
        let w = self.db.begin_write().map_err(e)?;
        let mut sums = Sums::new();
        {
            let mut t = w.open_table(DATA).map_err(e)?;
            for x in entries {
                let (k, v) = x?;
                add(&mut sums, &k, &v);
                t.insert(k.as_slice(), v.as_slice()).map_err(e)?;
            }
            let mut s = w.open_table(SUMS).map_err(e)?;
            for (k, v) in &sums {
                s.insert(k.as_str(), v).map_err(e)?;
            }
            w.open_table(META).map_err(e)?.insert("revision", revision).map_err(e)?;
        }
        w.commit().map_err(e)?;
        (self.revision, self.sums) = (revision, sums.clone());
        Ok(sums)
    }
    fn view(&self) -> Result<Arc<dyn View>, String> {
        let r = self.db.begin_read().map_err(e)?;
        let data = match r.open_table(DATA) {
            Ok(t) => t,
            Err(TableError::TableDoesNotExist(_)) => return Err("the state has no data table".into()),
            Err(x) => return Err(e(x)),
        };
        Ok(Arc::new(RedbView { revision: self.revision, data, sums: self.sums.clone() }))
    }
}

struct RedbView {
    revision: u64,
    data: redb::ReadOnlyTable<&'static [u8], &'static [u8]>,
    sums: Sums,
}
/// "Cannot be read" must never look like "does not exist": that could delete things.
fn must<T, E: std::fmt::Display>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|x| panic!("store: the state file cannot be read: {x}"))
}
fn entry(v: &[u8]) -> Entry {
    let (r, v) = must(v.split_at_checked(8).ok_or("an entry is too short"));
    Entry { revision: u64::from_le_bytes(r.try_into().unwrap()), value: v.into() }
}

impl Snapshot for RedbView {
    fn revision(&self) -> u64 {
        self.revision
    }
    fn get(&self, table: Table, key: &str) -> Option<Entry> {
        must(self.data.get(full_key(table, key).as_slice())).map(|v| entry(v.value()))
    }
    fn scan(&self, table: Table, prefix: &str, after: Option<&str>, limit: usize) -> Vec<(String, Entry)> {
        let want = full_key(table, prefix);
        let start = full_key(table, after.map_or(prefix, |a| a.max(prefix)));
        let skip = after.map(|a| full_key(table, a));
        must(self.data.range(start.as_slice()..))
            .map(must)
            .filter(|(k, _)| skip.as_deref() != Some(k.value()))
            .take_while(|(k, _)| k.value().starts_with(&want))
            .take(limit)
            .map(|(k, v)| {
                let name = must(std::str::from_utf8(&k.value()[table.len() + 1..]));
                (name.to_owned(), entry(v.value()))
            })
            .collect()
    }
}
impl View for RedbView {
    fn each(&self, f: Each<'_>) -> Result<(), String> {
        for x in self.data.iter().map_err(e)? {
            let (k, v) = x.map_err(e)?;
            f(k.value(), v.value())?;
        }
        Ok(())
    }
    fn sums(&self) -> &Sums {
        &self.sums
    }
    fn as_snapshot(self: Arc<Self>) -> Arc<dyn Snapshot> {
        self
    }
}

/// Changes a value behind the back of the checksums.
#[cfg(test)]
pub(crate) fn tamper(path: &Path, revision: u64) {
    let db = Database::open(path).unwrap();
    let w = db.begin_write().unwrap();
    let mut v = revision.to_le_bytes().to_vec();
    v.extend(b"evil");
    w.open_table(DATA).unwrap().insert(b"a\x003".as_slice(), v.as_slice()).unwrap();
    w.commit().unwrap();
}
