//! What really happened, and whether what clients saw fits to it.
//!
//! A history is linearizable when there is one order of all operations that explains every answer and
//! respects real time. Here the order is no guess: every write has a revision and every read the revision
//! of what it saw. So the check is whether *this* order explains everything, for all keys at once.
//!
//! Porcupine and Knossos search for an order, because they know only questions and answers. That takes long and
//! works key by key, and a batch here has several keys with conditions. An order that the store itself names is
//! checked in one pass, and a run that passes is linearizable just the same: the order is the proof. What the
//! store names wrongly is found, because every answer is compared with the content at its place.
use crate::files::Handle;
use crate::raft::Verdict;
use crate::record::Record;
use crate::state::Step;
use crate::*;
use std::collections::BTreeMap;
use std::io;

/// Term of a record, what it changed, what was answered.
type Seen = (u64, Option<Arc<[Write]>>, Verdict);
/// Every change that any member applied.
#[derive(Default)]
pub struct Truth {
    records: BTreeMap<u64, Seen>,
    pub wrong: Vec<String>,
}
impl Truth {
    pub fn applied(&mut self, member: u64, records: &[Record], changes: &[Step], verdicts: &[Verdict]) {
        for (r, v) in records.iter().zip(verdicts) {
            let c = changes.iter().find(|c| c.revision == r.number).map(|c| c.writes.clone());
            let new = (r.term, c, v.clone());
            match self.records.get(&r.number) {
                Some(old) if *old != new => self
                    .wrong
                    .push(format!("member {member} applied {new:?} as record {}, others {old:?}", r.number)),
                Some(_) => {}
                None => _ = self.records.insert(r.number, new),
            }
        }
    }
    pub fn last(&self) -> u64 {
        self.records.last_key_value().map_or(0, |r| *r.0)
    }
}

pub enum Did {
    Write {
        batch: Batch,
        got: Result<u64, CommitError>,
    },
    /// Revision of the view, and key, revision and value of everything in the table.
    Read {
        view: u64,
        saw: Vec<(String, Entry)>,
    },
    /// The same without asking a majority: it may be old, and has to be whole.
    Look {
        view: u64,
        saw: Vec<(String, Entry)>,
    },
    /// Everything that a watcher got after `from`. Nothing up to `until` may be missing.
    Watched {
        from: u64,
        until: u64,
        saw: Vec<Change>,
    },
}
pub struct Event {
    pub begin: u64,
    pub end: u64,
    pub did: Did,
}

pub fn check(truth: &Truth, events: &[Event]) -> Result<(), String> {
    if let Some(w) = truth.wrong.first() {
        return Err(w.clone());
    }
    // The content at every revision, as far as a read looks at it.
    let is_read = |e: &&Event| matches!(e.did, Did::Read { .. } | Did::Look { .. });
    let mut reads: Vec<&Event> = events.iter().filter(is_read).collect();
    let view =
        |e: &Event| if let Did::Read { view, .. } | Did::Look { view, .. } = &e.did { *view } else { 0 };
    reads.sort_by_key(|e| view(e));
    let mut now: BTreeMap<String, Entry> = BTreeMap::new();
    let mut records = truth.records.iter().peekable();
    for e in reads {
        let (Did::Read { view, saw } | Did::Look { view, saw }) = &e.did else { unreachable!() };
        while let Some((n, (_, c, _))) = records.next_if(|r| r.0 <= view) {
            for w in c.iter().flat_map(|c| c.iter()).filter(|w| w.key().table == "t") {
                match w {
                    Write::Put(k, v) => {
                        _ = now.insert(k.key.clone(), Entry { revision: *n, value: v.as_slice().into() })
                    }
                    Write::Delete(k) => _ = now.remove(&k.key),
                }
            }
        }
        if *view > truth.last() {
            return Err(format!("a view says revision {view}, and nobody has applied it"));
        }
        if !saw.iter().map(|x| (&x.0, &x.1)).eq(now.iter()) {
            return Err(format!("a read at revision {view} saw {saw:?}, but there was {now:?}"));
        }
    }
    for e in events {
        let Did::Write { batch, got } = &e.did else { continue };
        let written = |n: &u64| {
            truth.records.get(n).and_then(|r| r.1.as_ref()).map(|w| {
                w.iter().filter(|w| w.key().table == "t").cloned().collect::<Vec<_>>() == batch.writes
            })
        };
        match got {
            Ok(n) if written(n) != Some(true) => {
                return Err(format!(
                    "revision {n} was confirmed for {batch:?}, but is {:?}",
                    truth.records.get(n)
                ));
            }
            Ok(n) => {
                let term = truth.records[n].0;
                if batch.term.is_some_and(|t| t != term) {
                    return Err(format!("{batch:?} was written in term {term}"));
                }
                for c in &batch.conditions {
                    let (k, want) = match c {
                        Condition::Is(k, r) => (k, Some(*r)),
                        Condition::Absent(k) => (k, None),
                    };
                    let found = truth.records.range(..n).rev().find_map(|(r, x)| {
                        let w = x.1.iter().flat_map(|c| c.iter()).find(|w| w.key() == k)?;
                        Some(matches!(w, Write::Put(..)).then_some(*r))
                    });
                    if found.flatten() != want {
                        return Err(format!("{batch:?} was written although {k:?} had {found:?}"));
                    }
                }
            }
            Err(CommitError::Unclear(_) | CommitError::Stopped(_)) => {}
            // Every batch writes a value of its own, so it can be found.
            Err(e) => {
                if let Some(n) = truth.records.keys().find(|n| written(n) == Some(true)) {
                    return Err(format!("{batch:?} was reported as not written ({e}), but is revision {n}"));
                }
            }
        }
    }
    watched(truth, events)?;
    // Real time: whoever began after an answer sees at least what that answer knew.
    let place = |e: &Event| match &e.did {
        Did::Read { view, .. } => Some((*view, false)),
        Did::Write { got: Ok(n), .. } => Some((*n, true)),
        _ => None,
    };
    let mut ends: Vec<(u64, u64)> = events.iter().filter_map(|e| Some((e.end, place(e)?.0))).collect();
    ends.sort();
    let mut highest = 0;
    for e in &mut ends {
        highest = highest.max(e.1);
        e.1 = highest;
    }
    for e in events {
        let Some((n, write)) = place(e) else { continue };
        let before = ends.partition_point(|x| x.0 < e.begin);
        let Some((_, known)) = before.checked_sub(1).map(|i| ends[i]) else { continue };
        if n < known || (write && n == known) {
            return Err(format!("revision {n} came back after somebody had seen {known} already"));
        }
    }
    // A conflict names the revision that the key had. It has to have had it at some moment of the question.
    let mut writes: BTreeMap<&str, Vec<(u64, bool)>> = BTreeMap::new();
    for (n, (_, c, _)) in &truth.records {
        for w in c.iter().flat_map(|c| c.iter()).filter(|w| w.key().table == "t") {
            writes.entry(&w.key().key).or_default().push((*n, matches!(w, Write::Put(..))));
        }
    }
    for e in events {
        let Did::Write { got: Err(CommitError::Conflict { key, found }), .. } = &e.did else { continue };
        let before = ends.partition_point(|x| x.0 < e.begin);
        let known = before.checked_sub(1).map_or(0, |i| ends[i].1);
        let all = writes.get(&*key.key).map_or(&[][..], |v| v);
        // The content from each write to the next, and from the beginning to the first one.
        let begins = std::iter::once((0, None)).chain(all.iter().map(|(n, put)| (*n, put.then_some(*n))));
        let ends_at = all.iter().map(|w| w.0).chain([u64::MAX]);
        if !begins.zip(ends_at).any(|((_, has), end)| has == *found && end > known) {
            return Err(format!("{key:?} is said to have {found:?}, and had not since revision {known}"));
        }
    }
    Ok(())
}
fn watched(truth: &Truth, events: &[Event]) -> Result<(), String> {
    for e in events {
        let Did::Watched { from, until, saw } = &e.did else { continue };
        let until = saw.last().map_or(*until, |c| c.revision.max(*until));
        if from >= &until {
            continue;
        }
        let range = truth.records.range(from + 1..=until);
        let all = range.filter_map(|(n, (_, c, _))| Some(Change::new(*n, c.as_ref()?, crate::state::OWN)));
        let all: Vec<Change> = all.filter(|c| !c.keys.is_empty()).collect();
        if let Some(i) = (0..all.len().max(saw.len())).find(|i| all.get(*i) != saw.get(*i)) {
            return Err(format!(
                "a watcher from {from} to {until} got {:?} as number {i}, and there was {:?}",
                saw.get(i),
                all.get(i)
            ));
        }
    }
    Ok(())
}

/// A view that lies about its revision.
pub struct Ahead(pub Arc<dyn Snapshot>);
impl Snapshot for Ahead {
    fn revision(&self) -> u64 {
        self.0.revision() + 1
    }
    fn get(&self, table: Table, key: &str) -> Option<Entry> {
        self.0.get(table, key)
    }
    fn scan(&self, table: Table, prefix: &str, after: Option<&str>, limit: usize) -> Vec<(String, Entry)> {
        self.0.scan(table, prefix, after, limit)
    }
}
/// A file whose writer forgets to flush.
#[derive(Debug)]
pub struct NoFlush(pub Arc<dyn Handle>);
impl Handle for NoFlush {
    fn len(&self) -> io::Result<u64> {
        self.0.len()
    }
    fn read_at(&self, at: u64, out: &mut [u8]) -> io::Result<()> {
        self.0.read_at(at, out)
    }
    fn write_at(&self, at: u64, data: &[u8]) -> io::Result<()> {
        self.0.write_at(at, data)
    }
    fn set_len(&self, len: u64) -> io::Result<()> {
        self.0.set_len(len)
    }
    fn sync(&self) -> io::Result<()> {
        Ok(())
    }
}
