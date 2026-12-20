//! What really happened, and whether what clients saw fits to it.
//!
//! A history is linearizable when there is one order of all operations that explains every answer and
//! respects real time. Here the order is no guess: every write has a revision and every read the revision
//! of what it saw. So the check is whether *this* order explains everything, for all keys at once.
use crate::raft::Verdict;
use crate::record::Record;
use crate::state::Step;
use crate::*;
use std::collections::BTreeMap;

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
    let mut reads: Vec<&Event> = events.iter().filter(|e| matches!(e.did, Did::Read { .. })).collect();
    let view = |e: &Event| if let Did::Read { view, .. } = &e.did { *view } else { 0 };
    reads.sort_by_key(|e| view(e));
    let mut now: BTreeMap<String, Entry> = BTreeMap::new();
    let mut records = truth.records.iter().peekable();
    for e in reads {
        let Did::Read { view, saw } = &e.did else { unreachable!() };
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
    // Real time: whoever began after an answer sees at least what that answer knew.
    let place = |e: &Event| match &e.did {
        Did::Read { view, .. } => Some((*view, false)),
        Did::Write { got: Ok(n), .. } => Some((*n, true)),
        Did::Write { .. } => None,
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
    Ok(())
}
