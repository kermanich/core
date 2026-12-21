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
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use tokio::sync::mpsc::{Receiver, error::TryRecvError};

/// One copy that is not over.
#[derive(Clone)]
struct Weight {
    node: Id,
    workload: Id,
    cpu_milli: u64,
    memory: u64,
    /// It was told to stop, so its room is free soon.
    going: bool,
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
/// Another copy fits nowhere.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Full {
    /// What it needs, and what the best machine has.
    pub why: String,
    /// Copies that are ending already leave enough room.
    pub soon: bool,
    /// Each of these copies of the same workload leaves enough room on its machine, alone.
    pub instead: Vec<Id>,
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
    /// Nodes whose disk has no room for the volume.
    pub full: &'a [Id],
}

/// Free CPU, memory and addresses.
type Room = (u64, u64, u64);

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
            let w = Weight {
                node: c.node,
                workload: c.workload,
                cpu_milli: c.cpu_milli,
                memory: c.memory,
                going: c.stop.is_some(),
            };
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
            // Where a disk lies, the copy may go also on a machine that is closed for programs.
            let takes = |m: &MachineRow| if need.node.is_some() { m.open(now) } else { m.free(now) };
            if let Err(closed) = l.machine.as_ref().map_or(Ok(()), takes) {
                why = format!("{} {closed}", l.name);
                continue;
            }
            let more = chosen.iter().filter(|c| *c == id).count() as u64;
            let free = memory.saturating_sub(l.memory + more * need.memory);
            let missing = [
                (need.full.contains(id), "disk for volumes"),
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
    /// Free CPU, memory and addresses of the nodes that take new copies.
    fn free<'a>(&'a self, need: &'a Need, now: u64) -> impl Iterator<Item = (&'a Id, &'a Load, Room)> {
        self.nodes.iter().filter(|(id, _)| need.node.is_none_or(|n| n == *id)).filter_map(move |(id, l)| {
            let (cpu, memory, slots) = l.all?;
            let takes = |m: &MachineRow| if need.node.is_some() { m.open(now) } else { m.free(now) };
            l.machine.as_ref().map_or(Ok(()), takes).ok()?;
            let left = |all: u64, used| all.saturating_sub(used);
            Some((id, l, (left(cpu, l.cpu_milli), left(memory, l.memory), left(slots, l.copies))))
        })
    }
    /// What is missing for another copy, in words. Empty: no node takes copies at all.
    pub fn missing(&self, need: &Need, now: u64) -> String {
        // The node that has the largest part of what is needed most there.
        let part = |free: u64, need: u64| (free * 1000).checked_div(need).unwrap_or(1000).min(1000);
        let most = self
            .free(need, now)
            .max_by_key(|(_, _, f)| (f.2.min(1), part(f.0, need.cpu_milli).min(part(f.1, need.memory)), f.1));
        let Some((_, l, f)) = most else { return String::new() };
        if f.2 == 0 {
            return format!("{} has not enough free address", l.name);
        }
        let mib = |b: u64| format!("{} MiB of memory", b >> 20);
        format!(
            "a copy needs {}m CPU and {}. Closest is {} with {}m CPU and {} not reserved",
            need.cpu_milli,
            mib(need.memory.next_multiple_of(1 << 20)),
            l.name,
            f.0,
            mib(f.1)
        )
    }
    /// `None`: another copy fits. `mine`: copies of the workload that could go before it.
    pub fn full(&self, need: &Need, mine: &[Id], now: u64) -> Option<Full> {
        let closed = self.choose(need, &[], 0, now).err()?;
        let fits = |f: Room| f.0 >= need.cpu_milli && f.1 >= need.memory && f.2 > 0;
        let without = |node: &Id, f: Room, gone: &mut dyn Iterator<Item = &Weight>| {
            let gone = gone.filter(|w| w.node == *node);
            fits(gone.fold(f, |f, w| (f.0 + w.cpu_milli, f.1 + w.memory, f.2 + 1)))
        };
        let nodes: Vec<(&Id, Room)> = self.free(need, now).map(|(id, _, f)| (id, f)).collect();
        let going: Vec<&Weight> = self.copies.values().filter(|w| w.going).collect();
        let soon = nodes.iter().any(|(id, f)| without(id, *f, &mut going.iter().copied()));
        let leaves_enough = |c: &&Id| {
            let Some(w) = self.copies.get(&format!("{}/{c}", need.workload)) else { return false };
            nodes.iter().any(|(id, f)| **id == w.node && without(id, *f, &mut std::iter::once(w)))
        };
        let instead = mine.iter().filter(leaves_enough).cloned().collect();
        let why = Some(self.missing(need, now)).filter(|w| !w.is_empty()).unwrap_or(closed);
        Some(Full { why, soon, instead })
    }
    /// A node that has at least two copies more of this workload than the one that another copy would get.
    /// Moving one from there makes it better, and the next look finds less to do.
    /// The second value: since when that other one takes copies.
    pub fn crowded(&self, need: &Need, now: u64) -> Option<(Id, u64)> {
        let of = |id: &Id| self.nodes.get(id).and_then(|l| l.of.get(need.workload)).copied().unwrap_or(0);
        let (most, node) = self.nodes.keys().map(|id| (of(id), id)).max()?;
        let better = self.choose(need, &[], 0, now).ok().filter(|_| most >= 2)?;
        let since = self.nodes.get(&better).and_then(|l| l.machine.as_ref()).map_or(0, |m| m.since);
        (of(&better) + 2 <= most).then(|| (node.clone(), since))
    }
    /// How many more copies fit.
    pub fn fit(&self, need: &Need, now: u64) -> u64 {
        let times = |free: u64, one: u64| free.checked_div(one).unwrap_or(u64::MAX);
        self.free(need, now)
            .map(|(_, _, f)| times(f.0, need.cpu_milli).min(times(f.1, need.memory)).min(f.2))
            .fold(0, u64::saturating_add)
    }
    /// Nodes that take new copies now.
    pub fn open(&self, need: &Need, now: u64) -> usize {
        self.free(need, now).count()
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

#[cfg(test)]
mod tests {
    use super::*;
    const MIB: u64 = 1 << 20;
    /// Two machines with 1 CPU and 1,000 MiB. `copies`: machine, MiB, and whether it is ending.
    fn loads(copies: &[(u128, u64, bool)]) -> (Loads, Id, Vec<Id>) {
        let (mut l, w) = (Loads::default(), Id::from_parts(1, 100));
        for n in 1..=2 {
            let load = Load { all: Some((1000, 1000 * MIB, 10)), name: format!("m{n}"), ..Load::default() };
            l.nodes.insert(Id::from_parts(1, n), load);
        }
        let mut ids = vec![];
        for (i, (n, mib, going)) in copies.iter().enumerate() {
            let (id, node) = (Id::from_parts(2, i as u128), Id::from_parts(1, *n));
            let x = l.nodes.get_mut(&node).unwrap();
            (x.memory, x.cpu_milli, x.copies) = (x.memory + mib * MIB, x.cpu_milli + 100, x.copies + 1);
            let one = Weight { node, workload: w.clone(), cpu_milli: 100, memory: mib * MIB, going: *going };
            l.copies.insert(format!("{w}/{id}"), one);
            ids.push(id);
        }
        (l, w, ids)
    }
    #[test]
    fn says_what_is_missing_and_who_could_go() {
        let full = |copies: &[(u128, u64, bool)], mib: u64| {
            let (l, w, ids) = loads(copies);
            let need =
                Need { cpu_milli: 100, memory: mib * MIB, node: None, workload: &w, avoid: &[], full: &[] };
            let f = l.full(&need, &ids, 0)?;
            Some((
                f.soon,
                f.instead.iter().map(|i| ids.iter().position(|x| x == i).unwrap()).collect(),
                f.why,
            ))
        };
        let copies = [(1, 500, false), (1, 400, false), (2, 900, false)];
        assert_eq!(full(&copies, 100), None);
        let why = "a copy needs 100m CPU and 450 MiB of memory. Closest is m2 with 900m CPU and 100 MiB of \
                   memory not reserved";
        // Two equals: any will do. On m1 each of the two leaves enough, and so does the one on m2.
        assert_eq!(full(&copies, 450), Some((false, vec![0, 1, 2], why.into())));
        let who = |mib| full(&copies, mib).map(|f: (bool, Vec<usize>, String)| f.1);
        assert_eq!((who(550), who(950), who(1001)), (Some(vec![0, 2]), Some(vec![2]), Some(vec![])));
        let ending = [(1, 500, true), (1, 400, false), (2, 900, false)];
        assert!(full(&ending, 600).unwrap().0 && !full(&ending, 700).unwrap().0);
    }
}
