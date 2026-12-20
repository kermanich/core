//! What every node carries, in memory, so that nobody reads all copies to place one.
//!
//! It follows the store and may be a moment behind. That is fine: it only helps to choose, and the
//! commit checks the room of the chosen node exactly (`place::room`).
use crate::{
    db::{CopyRow, NodeRow, Row, View},
    nodes::MachineRow,
};
use kermanich_model::Id;
use kermanich_store::{Change, Store};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use tokio::sync::mpsc::{Receiver, error::TryRecvError};

/// One copy that is not over.
#[derive(Clone)]
struct Weight {
    node: Id,
    workload: Id,
    cpu_milli: u64,
    memory: u64,
}
#[derive(Default)]
struct Load {
    /// What it has: CPU, memory, addresses. `None`: it has never connected.
    all: Option<(u64, u64, u64)>,
    name: String,
    machine: Option<MachineRow>,
    cpu_milli: u64,
    memory: u64,
    copies: u64,
    /// Copies of each workload, for spreading.
    of: HashMap<Id, u32>,
}
#[derive(Default)]
pub struct Loads {
    changes: Option<Receiver<Change>>,
    copies: HashMap<String, Weight>,
    nodes: BTreeMap<Id, Load>,
    /// Nodes that somebody is placing something on right now.
    busy: BTreeSet<Id>,
}
/// Good nodes to choose from. More would cost time and hardly find a better one.
const SAMPLE: usize = 100;

pub struct Need<'a> {
    pub cpu_milli: u64,
    pub memory: u64,
    /// A disk lies on one node, and the copy has to go there.
    pub node: Option<&'a Id>,
    /// Copies of the same workload go to different nodes while there are some.
    pub workload: &'a Id,
    /// Nodes that are only used if nothing else is left.
    pub avoid: &'a [Id],
}

impl Loads {
    /// Reads what has changed since the last call.
    pub fn follow(&mut self, store: &dyn Store) {
        let mut touched: BTreeSet<(String, String)> = BTreeSet::new();
        let mut ended = self.changes.is_none();
        while let Some(rx) = &mut self.changes {
            match rx.try_recv() {
                Ok(c) => {
                    let of_interest = [CopyRow::TABLE, NodeRow::TABLE, MachineRow::TABLE];
                    let keys =
                        c.keys.iter().map(|t| &t.key).filter(|k| of_interest.contains(&k.table.as_str()));
                    touched.extend(keys.map(|k| (k.table.clone(), k.key.clone())));
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => (ended, self.changes) = (true, None),
            }
        }
        if ended {
            self.changes = store.watch(store.snapshot().revision()).ok();
        }
        // Looked at after the list of changes, so whatever comes later is in the next one.
        let v = View::of(store.snapshot());
        if ended {
            (self.copies, self.nodes) = (HashMap::new(), BTreeMap::new());
            v.rows::<NodeRow>("").iter().for_each(|n| self.node(&n.hello.node, &v));
            v.rows::<MachineRow>("").iter().for_each(|m| self.node(&m.node, &v));
            v.rows::<CopyRow>("").into_iter().for_each(|c| self.copy(&c.key(), Some(c)));
            return;
        }
        for (table, key) in touched {
            if table == CopyRow::TABLE {
                let row = v.row::<CopyRow>(&key);
                self.copy(&key, row);
            } else if let Some(id) = Id::parse(&key) {
                self.node(&id, &v);
            }
        }
    }
    fn node(&mut self, id: &Id, v: &View) {
        let hello = v.row::<NodeRow>(id.as_str()).map(|n| n.hello);
        let l = self.nodes.entry(id.clone()).or_default();
        l.machine = v.row(id.as_str());
        l.all = hello.as_ref().map(|h| (h.cpu_milli, h.memory_bytes, u64::from(h.slots)));
        l.name = hello.map(|h| h.name).unwrap_or_default();
        if l.all.is_none() && l.machine.is_none() && l.copies == 0 {
            self.nodes.remove(id);
        }
    }
    fn copy(&mut self, key: &str, row: Option<CopyRow>) {
        if let Some(w) = self.copies.remove(key) {
            let l = self.nodes.entry(w.node).or_default();
            l.cpu_milli -= w.cpu_milli;
            l.memory -= w.memory;
            l.copies -= 1;
            if let Some(n) = l.of.get_mut(&w.workload) {
                *n -= 1;
                if *n == 0 {
                    l.of.remove(&w.workload);
                }
            }
        }
        if let Some(mut c) = row.filter(|c| !c.is_over()) {
            (c.cpu_milli, c.memory) = c.takes();
            let l = self.nodes.entry(c.node.clone()).or_default();
            l.cpu_milli += c.cpu_milli;
            l.memory += c.memory;
            l.copies += 1;
            *l.of.entry(c.workload.clone()).or_default() += 1;
            let w = Weight { node: c.node, workload: c.workload, cpu_milli: c.cpu_milli, memory: c.memory };
            self.copies.insert(key.into(), w);
        }
    }

    /// The scheduler: filters, then takes the best of a sample. `chosen` are copies that go out in the
    /// same change and are in no row yet. `start` is where the sample begins.
    pub fn choose(&self, need: &Need, chosen: &[Id], start: usize, now: u64) -> Result<Id, String> {
        if self.nodes.values().all(|l| l.all.is_none()) {
            return Err("no node has joined yet".into());
        }
        let mut best: Option<(_, &Id)> = None;
        let (mut why, mut fit) = (String::new(), 0);
        let start = start % self.nodes.len().max(1);
        let around = self.nodes.iter().skip(start).chain(self.nodes.iter().take(start));
        for (id, l) in around {
            let Some((cpu, memory, slots)) = l.all.filter(|_| need.node.is_none_or(|w| w == id)) else {
                continue;
            };
            if let Err(closed) = l.machine.as_ref().map_or(Ok(()), |m| m.open(now)) {
                why = format!("{} {closed}", l.name);
                continue;
            }
            let more = chosen.iter().filter(|c| *c == id).count() as u64;
            let free = memory.saturating_sub(l.memory + more * need.memory);
            let missing = [
                (l.copies + more >= slots, "address"),
                (l.cpu_milli + (more + 1) * need.cpu_milli > cpu, "CPU"),
                (need.memory > free, "memory"),
            ];
            if let Some((_, what)) = missing.iter().find(|m| m.0) {
                why = format!("{} has not enough free {what}", l.name);
                continue;
            }
            let same = u64::from(l.of.get(need.workload).copied().unwrap_or(0)) + more;
            let score = (need.avoid.contains(id), same, self.busy.contains(id), u64::MAX - free);
            if best.as_ref().is_none_or(|b| score < b.0) {
                best = Some((score, id));
            }
            fit += 1;
            if fit == SAMPLE {
                break;
            }
        }
        best.map(|b| b.1.clone())
            .ok_or_else(|| if why.is_empty() { "the node with its disk is not known".into() } else { why })
    }
    /// A node that has at least two copies more of this workload than the one that another copy would get.
    /// Moving one from there makes it better, and the next look finds less to do.
    pub fn crowded(&self, need: &Need, now: u64) -> Option<Id> {
        let of = |id: &Id| self.nodes.get(id).and_then(|l| l.of.get(need.workload)).copied().unwrap_or(0);
        let (most, node) = self.nodes.keys().map(|id| (of(id), id)).max()?;
        let better = self.choose(need, &[], 0, now).ok().filter(|_| most >= 2)?;
        (of(&better) + 2 <= most).then(|| node.clone())
    }
    pub fn begin(&mut self, nodes: &[Id]) {
        self.busy.extend(nodes.iter().cloned());
    }
    pub fn end(&mut self, nodes: &[Id]) {
        self.busy.retain(|n| !nodes.contains(n));
    }
    /// For tests: what each node carries.
    #[cfg(test)]
    pub fn sums(&self) -> BTreeMap<Id, (u64, u64, u64)> {
        let used = |l: &Load| (l.cpu_milli, l.memory, l.copies);
        self.nodes.iter().map(|(i, l)| (i.clone(), used(l))).filter(|x| x.1.2 > 0).collect()
    }
}
