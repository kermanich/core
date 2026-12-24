//! The store without a disk, for tests. Cloning shares the content, so a test can stop a program
//! and start another one on the same data.
use crate::*;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;

const HISTORY: usize = 10_000;
/// Parts of at most this many entries.
const PART: usize = 512;

/// Parts by their lowest possible key. A commit next to an open snapshot copies only the parts that
/// it touches, and not all of 100,000 objects.
#[derive(Clone)]
struct Data(BTreeMap<Key, Arc<BTreeMap<Key, Entry>>>);
impl Default for Data {
    fn default() -> Self {
        Data(BTreeMap::from([(Key::new("", ""), Arc::default())]))
    }
}
impl Data {
    fn get(&self, k: &Key) -> Option<&Entry> {
        self.0.range(..=k).next_back()?.1.get(k)
    }
    /// All from this key on.
    fn from(&self, k: &Key) -> impl Iterator<Item = (&Key, &Entry)> {
        let first = self.0.range(..=k).next_back().map(|(k, _)| k.clone()).unwrap_or(k.clone());
        self.0.range(first..).flat_map(move |(_, part)| part.range(k.clone()..))
    }
    fn put(&mut self, k: Key, e: Entry) {
        let (_, part) = self.0.range_mut(..=&k).next_back().expect("the first part begins before all keys");
        let part = Arc::make_mut(part);
        part.insert(k, e);
        if part.len() > PART {
            let middle = part.keys().nth(PART / 2).cloned().expect("there are more");
            let upper = part.split_off(&middle);
            self.0.insert(middle, Arc::new(upper));
        }
    }
    fn remove(&mut self, k: &Key) {
        let Some((low, part)) = self.0.range_mut(..=k).next_back() else { return };
        Arc::make_mut(part).remove(k);
        if part.is_empty() && *low != Key::new("", "") {
            let low = low.clone();
            self.0.remove(&low);
        }
    }
}

#[derive(Default)]
struct Inner {
    revision: u64,
    data: Arc<Data>,
    history: VecDeque<Change>,
    watchers: Vec<mpsc::Sender<Change>>,
}
#[derive(Clone, Default)]
pub struct MemoryStore(Arc<Mutex<Inner>>);
impl MemoryStore {
    /// One that the release `format` made. Without this it is one of the first release.
    pub fn of_format(format: u32) -> MemoryStore {
        let s = MemoryStore::default();
        s.raise(format);
        s
    }
    /// What a backup of this moment holds, in a store of its own.
    pub fn copy(&self) -> MemoryStore {
        let i = self.0.lock().unwrap();
        let (revision, data) = (i.revision, i.data.clone());
        MemoryStore(Arc::new(Mutex::new(Inner { revision, data, ..Inner::default() })))
    }
    /// As the end of an upgrade does it.
    pub fn raise(&self, format: u32) {
        let mut i = self.0.lock().unwrap();
        let e = Entry { revision: 0, value: format.to_le_bytes().as_slice().into() };
        Arc::make_mut(&mut i.data).put(Key::new(crate::state::OWN, crate::state::FORMAT), e);
    }
    /// As `kermanich upgrade finish` does it.
    pub async fn raise_format(&self, to: u32) -> Result<u64, CommitError> {
        self.commit(crate::disk::raises_format(to, 0)).await
    }
}

struct View(u64, Arc<Data>);
impl Snapshot for View {
    fn revision(&self) -> u64 {
        self.0
    }
    fn get(&self, table: Table, key: &str) -> Option<Entry> {
        self.1.get(&Key::new(table, key)).cloned()
    }
    fn scan(&self, table: Table, prefix: &str, after: Option<&str>, limit: usize) -> Vec<(String, Entry)> {
        let start = after.map_or(prefix, |a| a.max(prefix));
        self.1
            .from(&Key::new(table, start))
            .filter(|(k, _)| after != Some(k.key.as_str()))
            .take_while(|(k, _)| k.table == table && k.key.starts_with(prefix))
            .take(limit)
            .map(|(k, e)| (k.key.clone(), e.clone()))
            .collect()
    }
}

impl Store for MemoryStore {
    fn commit(&self, b: Batch) -> Commit<'_> {
        Box::pin(async move {
            let mut i = self.0.lock().unwrap();
            for c in &b.conditions {
                let (key, want) = match c {
                    Condition::Is(k, r) => (k, Some(*r)),
                    Condition::Absent(k) => (k, None),
                };
                let found = i.data.get(key).map(|e| e.revision);
                if found != want {
                    return Err(CommitError::Conflict { key: key.clone(), found });
                }
            }
            i.revision += 1;
            let revision = i.revision;
            let data = Arc::make_mut(&mut i.data);
            for w in &b.writes {
                match w {
                    Write::Put(k, v) => {
                        data.put(k.clone(), Entry { revision, value: v.as_slice().into() });
                    }
                    Write::Delete(k) => {
                        data.remove(k);
                    }
                }
            }
            let change = Change::new(revision, &b.writes, "");
            i.watchers.retain(|w| w.try_send(change.clone()).is_ok());
            i.history.push_back(change);
            if i.history.len() > HISTORY {
                i.history.pop_front();
            }
            Ok(revision)
        })
    }
    fn snapshot(&self) -> Arc<dyn Snapshot> {
        let i = self.0.lock().unwrap();
        Arc::new(View(i.revision, i.data.clone()))
    }
    fn watch(&self, from: u64) -> Result<mpsc::Receiver<Change>, TooOld> {
        let mut i = self.0.lock().unwrap();
        let oldest = i.history.front().map_or(i.revision, |c| c.revision - 1);
        if from < oldest {
            return Err(TooOld { oldest });
        }
        let (tx, rx) = mpsc::channel(2 * HISTORY);
        for c in i.history.iter().filter(|c| c.revision > from) {
            let _ = tx.try_send(c.clone());
        }
        i.watchers.push(tx);
        Ok(rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parts_behave_like_one_map() {
        let seed = fastrand::u64(..);
        let mut rng = fastrand::Rng::with_seed(seed);
        let (mut parts, mut one) = (Data::default(), BTreeMap::new());
        for n in 0..30_000u64 {
            let k = Key::new(if rng.bool() { "a" } else { "b" }, format!("{:04}", rng.u32(..5000)));
            // First it grows, then it shrinks to almost nothing.
            if rng.u64(..30_000) > n {
                let e = Entry { revision: n, value: vec![1].into() };
                parts.put(k.clone(), e.clone());
                one.insert(k, e);
            } else {
                parts.remove(&k);
                one.remove(&k);
            }
            if n % 500 == 0 {
                let k = Key::new("a", format!("{:04}", rng.u32(..5000)));
                assert!(parts.from(&k).eq(one.range(k.clone()..)), "seed {seed}");
                assert_eq!(parts.get(&k), one.get(&k), "seed {seed}");
            }
        }
        assert!(one.len() < 5000 && parts.0.len() > 3, "seed {seed}");
    }
    #[tokio::test]
    async fn conditions_scan_and_watch() {
        let s = MemoryStore::default();
        let k = |x: &str| Key::new("t", x);
        let put = |x: &str| Write::Put(k(x), vec![1]);
        let b = |c, w| Batch { conditions: c, writes: w, ..Batch::default() };
        assert_eq!(
            s.commit(b(vec![Condition::Absent(k("a"))], vec![put("a"), put("ab"), put("b")])).await,
            Ok(1)
        );
        let old = s.snapshot();
        let e = s.commit(b(vec![Condition::Absent(k("a"))], vec![Write::Delete(k("b"))])).await.unwrap_err();
        assert_eq!(e, CommitError::Conflict { key: k("a"), found: Some(1) });
        assert_eq!(s.commit(b(vec![Condition::Is(k("a"), 1)], vec![Write::Delete(k("a"))])).await, Ok(2));
        let keys = |v: Vec<(String, Entry)>| v.into_iter().map(|x| x.0).collect::<Vec<_>>();
        assert_eq!(keys(old.scan("t", "a", None, 9)), ["a", "ab"]);
        assert_eq!(keys(old.scan("t", "a", Some("a"), 9)), ["ab"]);
        assert_eq!(keys(s.snapshot().scan("t", "", None, 9)), ["ab", "b"]);
        let mut w = s.watch(1).unwrap();
        assert_eq!(w.recv().await.unwrap().revision, 2);
    }
}
