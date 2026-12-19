//! The store without a disk, for tests. Cloning shares the content, so a test can stop a program
//! and start another one on the same data.
use crate::*;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;

const HISTORY: usize = 10_000;
type Data = BTreeMap<Key, Entry>;

#[derive(Default)]
struct Inner {
    revision: u64,
    data: Arc<Data>,
    history: VecDeque<Change>,
    watchers: Vec<mpsc::Sender<Change>>,
}
#[derive(Clone, Default)]
pub struct MemoryStore(Arc<Mutex<Inner>>);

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
            .range(Key::new(table, start)..)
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
                        data.insert(k.clone(), Entry { revision, value: v.as_slice().into() });
                    }
                    Write::Delete(k) => {
                        data.remove(k);
                    }
                }
            }
            let change = Change { revision, writes: b.writes.into() };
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
    #[tokio::test]
    async fn conditions_scan_and_watch() {
        let s = MemoryStore::default();
        let k = |x: &str| Key::new("t", x);
        let put = |x: &str| Write::Put(k(x), vec![1]);
        let b = |c, w| Batch { conditions: c, writes: w, urgent: false };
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
