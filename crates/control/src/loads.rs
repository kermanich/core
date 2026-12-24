//! What every node carries, in memory, so that nobody reads all copies to place one.
//!
//! It follows the store and may be a moment behind. That is fine: it only helps to choose, and the
//! commit checks the room of the chosen node exactly (`place::room`).
//!
//! Spreading, compared with Kubernetes 1218fe6f, `pkg/scheduler/framework/plugins/podtopologyspread`
//! (`filtering.go`, `common.go`): the same largest difference of one between zones where it is strict, copies
//! that are ending do not count, and a machine without the label gets nothing then. Different: zones that are
//! lost, drained or closed as a whole do not count, or a lost zone would stop every start; copies are counted
//! by version always; and it is looked at again later (`crowded`), which Kubernetes leaves to a descheduler.
use crate::{
    db::{CopyRow, NodeRow, Row, View},
    nodes::{MachineRow, NodeState},
};
use kermanich_model::{Id, Object, Value};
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
    /// Does not count for spreading: it is going, or another one takes its place.
    leaving: bool,
    version: String,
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
    /// Copies of each version of each workload that stay, for spreading.
    of: HashMap<(Id, String), u32>,
    /// Its label `zone`, or nothing.
    zone: String,
    /// `amd64`. Empty: not known, and that is no processor at all.
    processor: String,
}
/// The one in `linux/amd64`, as the agent of a machine says it.
pub fn processor(platform: &str) -> &str {
    platform.strip_prefix("linux/").unwrap_or_default()
}
/// What the images of this program exist for. Empty: nobody has said it.
pub fn processors(o: &Object) -> Vec<String> {
    let all = o.spec.get("pod.processors").and_then(Value::as_list).unwrap_or_default();
    all.iter().filter_map(Value::as_text).map(str::to_owned).collect()
}
impl Load {
    /// Kubernetes knows the processor only as a label (`kubernetes.io/arch`, written by the kubelet in
    /// `pkg/kubelet/kubelet_node_status.go`, v1.34.0), and nothing compares it with the image. A copy on the wrong machine
    /// ends there with `exec format error`.
    fn runs(&self, need: &Need) -> bool {
        need.processors.is_empty() || need.processors.contains(&self.processor)
    }
    fn has(&self, need: &Need) -> u64 {
        // Without an own key type the lookup would need two new strings each time.
        need.key.as_ref().and_then(|k| self.of.get(k)).copied().unwrap_or(0).into()
    }
    /// A place that counts when copies are spread, also while it is silent for a moment.
    fn lives(&self, now: u64) -> bool {
        let m = self.machine.as_ref();
        self.all.is_some()
            && m.is_none_or(|m| {
                let off = m.state == NodeState::Lost || m.blocked.is_some() || m.closed.is_some();
                let off = off || m.locked.is_some();
                !off && !m.draining(now)
            })
    }
}
#[derive(Default)]
pub struct Loads {
    changes: Option<Receiver<Change>>,
    copies: HashMap<String, Weight>,
    nodes: BTreeMap<Id, Load>,
    /// How many nodes have the label `zone`.
    zoned: usize,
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

#[derive(Clone)]
pub struct Need<'a> {
    pub cpu_milli: u64,
    pub memory: u64,
    /// A disk lies on one node, and the copy has to go there.
    pub node: Option<&'a Id>,
    /// Nodes that are only used if nothing else is left.
    pub avoid: &'a [Id],
    /// Nodes whose disk has no room for the volume.
    pub full: &'a [Id],
    /// Nodes whose agent does not know something that the copy needs.
    pub old: &'a [Id],
    /// See `processors`.
    pub processors: Vec<String>,
    pub spread: Spread,
    /// Workload and version. Copies of it go to different zones and nodes while there are some.
    pub key: Option<(Id, String)>,
}
/// `m1 has arm64`
pub fn has(machine: &str, processor: &str) -> String {
    format!("{machine} has {}", if processor.is_empty() { "one that is not known" } else { processor })
}
/// `other`: what the machines have, in the words of `has`.
pub fn no_processor(want: &[String], mut other: Vec<String>) -> String {
    other.sort();
    let more = other.len().saturating_sub(3);
    other.truncate(3);
    let more = if more > 0 { format!(", and {more} more") } else { String::new() };
    format!(
        "it needs a machine with the processor {}, because its image exists for nothing else: {}{more}",
        want.join(" or "),
        other.join(", ")
    )
}
impl<'a> Need<'a> {
    pub fn new(cpu_milli: u64, memory: u64) -> Need<'a> {
        Need {
            cpu_milli,
            memory,
            node: None,
            avoid: &[],
            full: &[],
            old: &[],
            processors: vec![],
            spread: Spread::default(),
            key: None,
        }
    }
    pub fn of(o: &Object, version: &str, cpu_milli: u64, memory: u64) -> Need<'a> {
        let key = Some((o.id.clone(), version.to_owned()));
        Need { spread: Spread::of(o), key, processors: processors(o), ..Need::new(cpu_milli, memory) }
    }
}
/// What must go on when it is lost.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Survives {
    #[default]
    Process,
    Machine,
    Zone,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Spread {
    /// Zones come before machines. A wish, unless `survives` needs it.
    pub zones: bool,
    pub survives: Survives,
}
impl Spread {
    pub fn of(o: &Object) -> Spread {
        let survives = match o.spec.get("requires.survives").and_then(Value::as_text) {
            Some("zone") => Survives::Zone,
            Some("machine") => Survives::Machine,
            _ => Survives::Process,
        };
        let said = o.spec.get("spread").and_then(Value::as_text);
        let zones = match said {
            Some(s) => s == "zone",
            None => o.kind == "Service",
        };
        Spread { zones: zones || survives == Survives::Zone, survives }
    }
}
/// Copies of one version by zone, and in all. Only zones that live.
#[derive(Default)]
struct Zones {
    of: BTreeMap<String, u64>,
    all: u64,
}
impl Zones {
    fn least(&self) -> u64 {
        self.of.iter().filter(|z| !z.0.is_empty()).map(|z| *z.1).min().unwrap_or(0)
    }
    fn count(&self, zone: &str) -> u64 {
        self.of.get(zone).copied().unwrap_or(0)
    }
    /// `more`: copies on this node that are in no row yet.
    fn allows(&self, need: &Need, l: &Load, more: u64) -> bool {
        match need.spread.survives {
            _ if need.node.is_some() => true,
            Survives::Process => true,
            // Not all of them on one.
            Survives::Machine => self.all == 0 || l.has(need) + more < self.all,
            Survives::Zone => !l.zone.is_empty() && self.count(&l.zone) <= self.least(),
        }
    }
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
            (self.copies, self.nodes, self.zoned) = (HashMap::new(), BTreeMap::new(), 0);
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
        l.processor = hello.as_ref().map(|h| processor(&h.platform).to_owned()).unwrap_or_default();
        l.name = hello.map(|h| h.name).unwrap_or_default();
        let zone = l.machine.as_ref().and_then(|m| m.labels.get("zone")).cloned().unwrap_or_default();
        self.zoned -= usize::from(!l.zone.is_empty());
        self.zoned += usize::from(!zone.is_empty());
        l.zone = zone;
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
            let key = (w.workload, w.version);
            if let Some(n) = l.of.get_mut(&key).filter(|_| !w.leaving) {
                *n -= 1;
                if *n == 0 {
                    l.of.remove(&key);
                }
            }
        }
        if let Some(mut c) = row.filter(|c| !c.is_over()) {
            (c.cpu_milli, c.memory) = c.takes();
            let l = self.nodes.entry(c.node.clone()).or_default();
            l.cpu_milli += c.cpu_milli;
            l.memory += c.memory;
            l.copies += 1;
            let leaving = c.stop.is_some() || c.moving;
            if !leaving {
                *l.of.entry((c.workload.clone(), c.version.clone())).or_default() += 1;
            }
            let w = Weight {
                node: c.node,
                workload: c.workload,
                cpu_milli: c.cpu_milli,
                memory: c.memory,
                going: c.stop.is_some(),
                leaving,
                version: c.version,
            };
            self.copies.insert(key.into(), w);
        }
    }

    /// Copies of this version in each zone, with those of `chosen`.
    fn zones(&self, need: &Need, chosen: &[Id], now: u64) -> Zones {
        let mut z = Zones::default();
        let known = need.spread.zones && self.zoned > 0;
        if !known && need.spread.survives == Survives::Process {
            return z;
        }
        // The machines of a lost zone count as lost one after the other, and each waits until the copies of
        // the one before it are elsewhere. So the first of them already takes the zone out of the count.
        let states = |s: NodeState| {
            let is = move |l: &&Load| l.machine.as_ref().is_some_and(|m| m.state == s);
            self.nodes.values().filter(is).map(|l| l.zone.as_str()).collect::<BTreeSet<_>>()
        };
        let (lost, ready) = (states(NodeState::Lost), states(NodeState::Ready));
        let gone = |l: &Load| lost.contains(l.zone.as_str()) && !ready.contains(l.zone.as_str());
        for l in self.nodes.values().filter(|l| l.lives(now) && !gone(l) && l.runs(need)) {
            let n = l.has(need);
            z.all += n;
            match z.of.get_mut(&l.zone) {
                Some(x) => *x += n,
                None => drop(z.of.insert(l.zone.clone(), n)),
            }
        }
        // Disks of the other numbers stand for their copies, which may not be there yet.
        chosen.iter().chain(need.avoid).for_each(|n| self.also(&mut z, n));
        z
    }
    fn also(&self, z: &mut Zones, node: &Id) {
        if let Some(l) = self.nodes.get(node) {
            z.all += 1;
            z.of.entry(l.zone.clone()).and_modify(|n| *n += 1);
        }
    }
    /// The scheduler: filters, then takes the best of a sample. `chosen` are copies that go out in the
    /// same change and are in no row yet. `start` is where the sample begins.
    pub fn choose(&self, need: &Need, chosen: &[Id], start: usize, now: u64) -> Result<Id, String> {
        self.best(need, &self.zones(need, chosen, now), chosen, start, now, &|_| true)
    }
    /// Up to `count` nodes, or why there is none.
    pub fn choose_many(&self, need: &Need, count: usize, start: usize, now: u64) -> Result<Vec<Id>, String> {
        let (mut chosen, mut z) = (vec![], self.zones(need, &[], now));
        for _ in 0..count {
            match self.best(need, &z, &chosen, start, now, &|_| true) {
                Ok(n) => {
                    self.also(&mut z, &n);
                    chosen.push(n);
                }
                Err(why) if chosen.is_empty() => return Err(why),
                Err(_) => break,
            }
        }
        Ok(chosen)
    }
    fn best(
        &self,
        need: &Need,
        zones: &Zones,
        chosen: &[Id],
        start: usize,
        now: u64,
        ok: &dyn Fn(&Load) -> bool,
    ) -> Result<Id, String> {
        if self.nodes.values().all(|l| l.all.is_none()) {
            return Err("no node has joined yet".into());
        }
        let mut best: Option<(_, &Id)> = None;
        let (mut why, mut fit, mut other) = (String::new(), 0, vec![]);
        let (start, least) = (start % self.nodes.len().max(1), zones.of.values().min().copied().unwrap_or(0));
        let around = self.nodes.iter().skip(start).chain(self.nodes.iter().take(start));
        for (id, l) in around.filter(|(_, l)| ok(l)) {
            let Some((cpu, memory, slots)) = l.all.filter(|_| need.node.is_none_or(|w| w == id)) else {
                continue;
            };
            if !l.runs(need) {
                other.push(has(&l.name, &l.processor));
                continue;
            }
            if need.old.contains(id) {
                why = format!("the agent of {} is too old for this copy", l.name);
                continue;
            }
            // Where a disk lies, the copy may go also on a machine that is closed for programs.
            let takes = |m: &MachineRow| if need.node.is_some() { m.open(now) } else { m.free(now) };
            if let Err(closed) = l.machine.as_ref().map_or(Ok(()), takes) {
                why = format!("{} {closed}", l.name);
                continue;
            }
            let more = chosen.iter().filter(|c| *c == id).count() as u64;
            // Nothing about room: whoever reads the reason has to look at the places that count.
            if !zones.allows(need, l, more) {
                if why.is_empty() {
                    why = self.strict(need, zones, now);
                }
                continue;
            }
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
            let in_zone = zones.count(&l.zone);
            let same = l.has(need) + more;
            let score = (need.avoid.contains(id), in_zone, same, self.busy.contains(id), u64::MAX - free);
            if best.as_ref().is_none_or(|b| score < b.0) {
                best = Some((score, id));
            }
            // Nodes that came one after the other may all be in one zone.
            fit += usize::from(in_zone <= least);
            if fit == SAMPLE {
                break;
            }
        }
        if why.is_empty() && !other.is_empty() {
            why = no_processor(&need.processors, other);
        }
        best.map(|b| b.1.clone())
            .ok_or_else(|| if why.is_empty() { "the node with its disk is not known".into() } else { why })
    }
    /// Where the next copy has to go, in words. Empty: anywhere.
    fn strict(&self, need: &Need, zones: &Zones, now: u64) -> String {
        match need.spread.survives {
            _ if need.node.is_some() => String::new(),
            Survives::Process => String::new(),
            Survives::Machine if zones.all == 0 => String::new(),
            Survives::Machine => "`survives: machine` needs it on another machine than the rest".into(),
            Survives::Zone => {
                let least = zones.least();
                let of: Vec<&str> = zones
                    .of
                    .iter()
                    .filter(|z| !z.0.is_empty() && *z.1 == least)
                    .map(|z| z.0.as_str())
                    .collect();
                let any = self.nodes.values().any(|l| l.lives(now) && !l.zone.is_empty());
                match any {
                    true => format!("`survives: zone` needs it in zone {}", of.join(" or ")),
                    false => "`survives: zone` needs machines with the label `zone`".into(),
                }
            }
        }
    }
    /// Free CPU, memory and addresses of the nodes that take new copies.
    fn free<'a>(&'a self, need: &'a Need, now: u64) -> impl Iterator<Item = (&'a Id, &'a Load, Room)> {
        let zones = self.zones(need, &[], now);
        let here = move |x: &(&Id, &Load)| {
            need.node.is_none_or(|n| n == x.0) && x.1.runs(need) && zones.allows(need, x.1, 0)
        };
        self.nodes.iter().filter(here).filter_map(move |(id, l)| {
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
        let strict = self.strict(need, &self.zones(need, &[], now), now);
        let Some((_, l, f)) = most else { return strict };
        let strict = if strict.is_empty() { strict } else { strict + ", and " };
        if f.2 == 0 {
            return format!("{strict}{} has not enough free address", l.name);
        }
        let mib = |b: u64| format!("{} MiB of memory", b >> 20);
        format!(
            "{strict}a copy needs {}m CPU and {}. Closest is {} with {}m CPU and {} not reserved",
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
            let of = need.key.as_ref().map(|k| format!("{}/{c}", k.0));
            let Some(w) = of.and_then(|k| self.copies.get(&k)) else { return false };
            nodes.iter().any(|(id, f)| **id == w.node && without(id, *f, &mut std::iter::once(w)))
        };
        let instead = mine.iter().filter(leaves_enough).cloned().collect();
        let why = Some(self.missing(need, now)).filter(|w| !w.is_empty()).unwrap_or(closed);
        Some(Full { why, soon, instead })
    }
    /// Where a copy should leave, because its zone or its node has at least two more of them than another
    /// place that takes copies. Moving one makes it better, and the next look finds less to do.
    /// The second value: since when that other place takes copies.
    pub fn crowded(&self, need: &Need, now: u64) -> Option<(Id, u64)> {
        let z = self.zones(need, &[], now);
        let since = |n: &Id| self.nodes.get(n).and_then(|l| l.machine.as_ref()).map_or(0, |m| m.since);
        let zone = |n: &Id| self.nodes.get(n).map_or("", |l| l.zone.as_str());
        let most = |of: &dyn Fn(&Load) -> bool| {
            self.nodes.iter().filter(|(_, l)| of(l)).map(|(id, l)| (l.has(need), id)).max()
        };
        if need.spread.zones
            && let Some((name, n)) = z.of.iter().max_by_key(|x| *x.1)
            && let Ok(better) = self.best(need, &z, &[], 0, now, &|_| true)
            && z.count(zone(&better)) + 2 <= *n
        {
            return Some((most(&|l| l.zone == *name)?.1.clone(), since(&better)));
        }
        let (most, node) = most(&|_| true).filter(|m| m.0 >= 2)?;
        // Never at the price of the zones, or the copy would come back.
        let here = zone(node);
        let ok = |l: &Load| z.of.is_empty() || l.zone == here || z.count(&l.zone) < z.count(here);
        let free = Need { spread: Spread { survives: Survives::Process, ..need.spread }, ..need.clone() };
        let better = self.best(&free, &z, &[], 0, now, &ok).ok()?;
        let has = self.nodes.get(&better).map_or(0, |l| l.has(need));
        (has + 2 <= most).then(|| (node.clone(), since(&better)))
    }
    /// How many zones take new copies now.
    pub fn open_zones(&self, need: &Need, now: u64) -> usize {
        let zones = self.free(need, now).map(|x| x.1.zone.as_str()).filter(|z| !z.is_empty());
        if need.spread.zones { zones.collect::<BTreeSet<_>>().len() } else { 0 }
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
            let one = Weight {
                node,
                workload: w.clone(),
                cpu_milli: 100,
                memory: mib * MIB,
                going: *going,
                leaving: *going,
                version: "v".into(),
            };
            l.copies.insert(format!("{w}/{id}"), one);
            ids.push(id);
        }
        (l, w, ids)
    }
    #[test]
    fn only_a_machine_that_the_image_exists_for() {
        let (mut l, _, _) = loads(&[(2, 500, false)]);
        let amd = Need { processors: vec!["amd64".into()], ..Need::new(100, 100 * MIB) };
        let ids = [Id::from_parts(1, 1), Id::from_parts(1, 2)];
        // Agents that say nothing are no amd64: it waits and says why, and starts nowhere.
        let why = l.choose(&amd, &[], 0, 0).unwrap_err();
        assert!(why.ends_with("m1 has one that is not known, m2 has one that is not known"), "{why}");
        for id in &ids {
            l.nodes.get_mut(id).unwrap().processor = "arm64".into();
        }
        assert_eq!(
            l.full(&amd, &[], 0).unwrap().why,
            "it needs a machine with the processor amd64, because its image exists for nothing else: m1 has arm64, \
             m2 has arm64"
        );
        l.nodes.get_mut(&ids[1]).unwrap().processor = "amd64".into();
        assert_eq!(
            l.choose(&amd, &[], 0, 0).unwrap(),
            ids[1],
            "the fuller one, because the other cannot run it"
        );
        assert_eq!(
            l.choose(&Need::new(100, 100 * MIB), &[], 0, 0).unwrap(),
            ids[0],
            "others go where they did"
        );
        assert_eq!(l.open(&amd, 0), 1);
        // When that one is full, this is the reason, and not the processor of the others.
        let why = l.full(&Need { memory: 900 * MIB, ..amd.clone() }, &[], 0).unwrap().why;
        assert!(why.contains("Closest is m2"), "{why}");
        // A disk that lies on the wrong machine holds the copy there.
        let why = l.choose(&Need { node: Some(&ids[0]), ..amd }, &[], 0, 0).unwrap_err();
        assert!(why.contains("m1 has arm64") && !why.contains("m2"), "{why}");
    }
    #[test]
    fn says_what_is_missing_and_who_could_go() {
        let full = |copies: &[(u128, u64, bool)], mib: u64| {
            let (l, w, ids) = loads(copies);
            let need = Need { key: Some((w, "v".into())), ..Need::new(100, mib * MIB) };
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
