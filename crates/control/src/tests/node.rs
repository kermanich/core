//! A small node: it keeps the rules of the protocol, outlives the core, and writes down whatever
//! the core should never have asked.
use super::*;
use crate::world::sleep_ms;
use kermanich_proto::{
    network::{List, NetworkState},
    node::*,
    wire::Link,
};
use std::net::Ipv4Addr;

pub struct OnNode {
    pub a: Assignment,
    pub phase: Phase,
    pub ready: bool,
    pub address: Ipv4Addr,
    since: u64,
    pub restarts: u32,
    exit: Option<i32>,
    pub stop: bool,
    /// Since when it waits for a word of the core, because the machine was off. It does not run.
    pub asks: Option<u64>,
}
/// One cluster for all machines of a test, with one image for each volume. What the agents do with the real one
/// is tested with them.
#[derive(Default)]
pub struct FakeCeph {
    /// Who may write, and by which order.
    pub images: BTreeMap<Id, (Option<Id>, u64)>,
    /// Machines that were shut out of an image, and how.
    pub cut: Vec<(Id, Id, TakeOver)>,
    /// They lie in the image and go where it goes.
    pub snapshots: BTreeMap<Id, Vec<u64>>,
    /// The last rule that a machine heard for a volume: `every` and `keep`.
    pub rules: BTreeMap<Id, Option<(u64, u64)>>,
    /// The last wish for a snapshot that each machine dealt with. Another machine knows nothing of it.
    taken: BTreeMap<(Id, Id), u64>,
    /// New volumes with the snapshot that they began with.
    pub begun: Vec<(Id, Id, u64)>,
}
impl FakeCeph {
    fn hear(&mut self, me: &Id, volume: &Id, turn: u64, want: &VolumeWant) -> (VolumeIs, String) {
        let known = self.images.get(volume).cloned();
        match (want, known) {
            (VolumeWant::Image { first: false, .. }, None) => {
                (VolumeIs::Missing, "the image is not there".into())
            }
            (VolumeWant::Image { .. }, Some((_, last))) if last > turn => (VolumeIs::Released, String::new()),
            (VolumeWant::Image { first: true, from: Some(f), .. }, None)
                if self.images.get(&f.volume).is_none_or(|i| i.0.as_ref() != Some(me))
                    || !self.snapshots.get(&f.volume).is_some_and(|l| l.contains(&f.at)) =>
            {
                (VolumeIs::Failed, "the volume of the snapshot is not open on this machine".into())
            }
            (VolumeWant::Image { over, snapshots, take, from, .. }, known) => {
                if let Some(f) = from.as_ref().filter(|_| known.is_none()) {
                    self.begun.push((volume.clone(), f.volume.clone(), f.at));
                }
                if let Some((Some(other), _)) = known.filter(|k| k.0.as_ref() != Some(me)) {
                    if *over == TakeOver::No {
                        return (VolumeIs::Failed, "another client still has it open".into());
                    }
                    self.cut.push((volume.clone(), other, *over));
                }
                self.images.insert(volume.clone(), (Some(me.clone()), turn));
                self.rules.insert(volume.clone(), snapshots.as_ref().map(|s| (s.every, s.keep)));
                let taken = self.taken.entry((me.clone(), volume.clone())).or_default();
                if *take > *taken {
                    *taken = *take;
                    self.snapshots.entry(volume.clone()).or_default().push(*take);
                }
                (VolumeIs::Ready, String::new())
            }
            (VolumeWant::ImageGone { .. }, _) => {
                self.images.remove(volume);
                self.snapshots.remove(volume);
                (VolumeIs::Destroyed, String::new())
            }
            (_, Some((Some(who), last))) if who == *me => {
                self.images.insert(volume.clone(), (None, last));
                (VolumeIs::Released, String::new())
            }
            _ => (VolumeIs::Released, String::new()),
        }
    }
}
#[derive(Default)]
pub struct State {
    pub ceph: Arc<Mutex<FakeCeph>>,
    me: Option<Id>,
    pub copies: BTreeMap<Id, OnNode>,
    pub volumes: BTreeMap<Id, (u64, VolumeIs)>,
    pub services: Option<Services>,
    pub edge: Option<Edge>,
    pub moving: Option<Moving>,
    /// Its keys do not open, and why.
    pub locked: String,
    /// Names in its settings that nobody knows.
    pub unknown: Vec<String>,
    /// What it says about addresses that move.
    pub has: Vec<MovingHere>,
    /// Everything that must never happen.
    pub wrong: Vec<String>,
    /// Copies that ended, with what they were.
    pub ended: Vec<(Id, String)>,
    /// Times at which a served name had nobody behind it.
    pub outages: u64,
    pub started: usize,
    next_address: u32,
    counts: BTreeMap<(Id, u16, String), HttpCounts>,
    counted: u64,
    /// Requests that callers sent, and those that failed.
    pub requests: (u64, u64),
    /// The proxy does not come up.
    pub no_numbers: bool,
    /// Reports versions without a copy here too, as the proxy of a real node does.
    pub counts_all: bool,
    /// Addresses of copies begin here.
    base: u32,
    pub talks: BTreeMap<Id, Talk>,
    out: Vec<FromNode>,
    pub network: Option<NetworkState>,
    /// Changes of lists that came instead of the whole list.
    pub changes: u32,
    /// The kernel takes no rules for the network. How many were refused.
    pub refuses: Option<u32>,
    /// Copies whose notes cannot be read, so it holds them with revision 0.
    pub damaged: BTreeSet<Id>,
    pub pool: Option<Pool>,
    /// About the machine itself. Its hardware was looked at just now.
    pub care: Option<Care>,
    /// What the core has ordered about updates, each one once.
    pub orders: Vec<CareOrder>,
    /// `fetch` and `install`: what goes wrong.
    pub cannot: Vec<&'static str>,
    pub told_to_reboot: bool,
    /// The steps of its end, and when each was ordered.
    pub downs: Vec<(DownStep, u64)>,
    pub snapshots: BTreeMap<Id, Vec<u64>>,
    /// It cannot get the key of any volume.
    pub no_keys: bool,
    /// No power: nothing runs, and nothing is said.
    pub off: bool,
    /// How often its machine has started again.
    pub boots: u32,
    /// While no copy of this workload is ready, all requests to others fail. It takes so long to start.
    pub behind: Option<(String, u64)>,
    /// How long it needs until a new list of services is in force.
    pub late: u64,
    /// That list, and when it will be.
    next_services: Option<(u64, Services)>,
}
/// A command that somebody runs.
pub struct Talk {
    pub deaf: bool,
    pub lines: u32,
    room: u64,
    pub input: u64,
}
#[derive(Clone)]
pub struct FakeNode {
    pub id: Id,
    pub state: Arc<Mutex<State>>,
    world: World,
    /// Programs with this first argument never get ready.
    broken: &'static str,
    pub hello: Hello,
    /// Nodes that answer on the network between machines. `None`: there is only this one.
    pub net: Option<Arc<Mutex<BTreeSet<Id>>>>,
}
fn args_of(a: &Assignment) -> Vec<String> {
    a.containers.iter().flat_map(|x| x.args.iter().flatten().cloned()).collect()
}
impl State {
    /// How many copies of a job have ended. The last one is still there, for its output.
    pub fn done(&self, label: &str) -> usize {
        self.ended.iter().filter(|e| e.1 == label).count()
            + self.copies.values().filter(|c| c.a.workload == label && c.phase == Phase::Finished).count()
    }
    /// The program ends and starts again, on a machine that stays up.
    pub fn falls_over(&mut self, label: &str, now: u64) {
        let mine = self.copies.iter().filter(|c| c.1.a.workload == label);
        for id in &mine.map(|c| c.0.clone()).collect::<Vec<_>>() {
            let c = self.copies.get_mut(id).unwrap();
            (c.ready, c.since, c.restarts) = (false, now, c.restarts + 1);
            self.tell(id, now);
        }
    }
    /// Somebody kills this copy, and nothing of it is left.
    pub fn is_killed(&mut self, id: &Id, now: u64) {
        self.copies.get_mut(id).unwrap().phase = Phase::Gone;
        self.tell(id, now);
        self.copies.remove(id);
    }
    fn tell(&mut self, id: &Id, now: u64) {
        let c = &self.copies[id];
        let reason = if c.restarts > 0 && !c.ready { "CheckFailed" } else { "" };
        let s = CopyState {
            copy: id.clone(),
            revision: c.a.revision,
            phase: c.phase,
            ready: c.ready,
            address: Some(c.address),
            restarts: c.restarts,
            exit_code: c.exit,
            reason: reason.into(),
            text: String::new(),
            last_output: if reason.is_empty() { String::new() } else { "no such command: broken".into() },
            at: now,
        };
        self.out.push(FromNode::Copy(s));
    }
    fn writers(&self, v: &Id) -> usize {
        let holds = |c: &&OnNode| {
            !matches!(c.phase, Phase::Gone | Phase::Waiting)
                && c.a.volumes.iter().any(|m| m.volume == *v && !m.read_only)
        };
        self.copies.values().filter(holds).count()
    }
    fn hear(&mut self, m: ToNode, now: u64, links: &Links) {
        match m {
            ToNode::Assign(a) => {
                if self.damaged.remove(&a.copy) {
                    return;
                }
                if self.copies.contains_key(&a.copy) {
                    return self.wrong.push(format!("{} was assigned twice", a.workload));
                }
                let placed = links.placements.now();
                for s in &a.secrets {
                    if !placed.copies.iter().any(|c| c.copy == a.copy && c.secrets.contains(s)) {
                        self.wrong.push(format!("{} has no right to its secret yet", a.workload));
                    }
                }
                self.next_address += 1;
                let address = a.lasting_address.unwrap_or(Ipv4Addr::from(self.base + 1 + self.next_address));
                let id = a.copy.clone();
                let c = OnNode {
                    a: *a,
                    phase: Phase::Waiting,
                    ready: false,
                    address,
                    since: now,
                    restarts: 0,
                    exit: None,
                    stop: false,
                    asks: None,
                };
                self.copies.insert(id.clone(), c);
                self.started += 1;
                self.tell(&id, now);
            }
            ToNode::Stop { copy, .. } => {
                let serves = self.services.iter().flat_map(|s| &s.services).flat_map(|s| &s.ports);
                if serves.flat_map(|p| &p.targets).any(|t| t.copy == copy) {
                    self.wrong.push(format!("{copy} was stopped while it was in the traffic"));
                }
                match self.copies.get_mut(&copy) {
                    Some(c) if !c.stop => {
                        (c.stop, c.since, c.ready) = (true, now, false);
                        c.phase = Phase::Leaving;
                        self.tell(&copy, now);
                    }
                    Some(_) => {}
                    // It went while the order was on its way.
                    None if self.ended.iter().any(|e| e.0 == copy) => {}
                    None => self.wrong.push(format!("{copy} was stopped, and it was never here")),
                }
            }
            ToNode::Keep { copy } => {
                if let Some(c) = self.copies.get_mut(&copy)
                    && c.asks.take().is_some()
                {
                    c.since = now;
                }
            }
            ToNode::Volume(o) => {
                let old = self.volumes.get(&o.volume).copied();
                if old.is_some_and(|x| x.0 > o.revision) {
                    return;
                }
                if let VolumeWant::Image { .. } | VolumeWant::ImageGone { .. } | VolumeWant::Released =
                    &o.want
                {
                    let placed = links.placements.now();
                    let mine = placed
                        .copies
                        .iter()
                        .find(|c| c.copy == o.volume && Some(&c.node) == self.me.as_ref());
                    let needs = match &o.want {
                        VolumeWant::Image { is, key, .. } => vec![&is.login, key],
                        VolumeWant::ImageGone { is, .. } => vec![&is.login],
                        _ => vec![],
                    };
                    if !needs.iter().all(|n| mine.is_some_and(|c| c.secrets.contains(n))) {
                        self.wrong.push("a machine cannot get what it needs for an image".into());
                    }
                    let me = self.me.clone().unwrap();
                    let used = self.writers(&o.volume) > 0;
                    let (state, text) = match &o.want {
                        VolumeWant::Image { .. } => {
                            self.ceph.lock().unwrap().hear(&me, &o.volume, o.revision, &o.want)
                        }
                        _ if used => {
                            self.wrong.push("a volume was taken from a running program".into());
                            (VolumeIs::Failed, "a copy still uses it".into())
                        }
                        _ => self.ceph.lock().unwrap().hear(&me, &o.volume, o.revision, &o.want),
                    };
                    self.volumes.insert(o.volume.clone(), (o.revision, state));
                    let (volume, revision, encrypted) = (o.volume, o.revision, Some(true));
                    let l = self.ceph.lock().unwrap().snapshots.get(&volume).cloned().unwrap_or_default();
                    let snapshots = (state == VolumeIs::Ready).then_some(l);
                    let s = VolumeState { volume, revision, state, text, encrypted, snapshots, trim: None };
                    return self.out.push(FromNode::Volume(s));
                }
                let is = match (&o.want, old.map(|x| x.1)) {
                    (VolumeWant::Exists { .. }, Some(VolumeIs::Ready | VolumeIs::Trashed)) => VolumeIs::Ready,
                    (VolumeWant::Exists { first: true, .. }, _) => VolumeIs::Ready,
                    (VolumeWant::Attached { .. }, _) => VolumeIs::Failed,
                    (VolumeWant::Exists { .. }, _) => VolumeIs::Missing,
                    (VolumeWant::Released | VolumeWant::Image { .. } | VolumeWant::ImageGone { .. }, _) => {
                        unreachable!("above")
                    }
                    (_, None | Some(VolumeIs::Missing)) => VolumeIs::Missing,
                    (VolumeWant::Trashed, _) => VolumeIs::Trashed,
                    (VolumeWant::Destroyed, _) => VolumeIs::Destroyed,
                };
                if self.no_keys && matches!(&o.want, VolumeWant::Exists { key: Some(_), .. }) {
                    self.out.push(FromNode::Volume(VolumeState {
                        volume: o.volume,
                        revision: o.revision,
                        state: VolumeIs::Failed,
                        text: "its key is not on this machine".into(),
                        encrypted: Some(true),
                        snapshots: None,
                        trim: None,
                    }));
                    return;
                }
                if is != VolumeIs::Ready && self.writers(&o.volume) > 0 {
                    self.wrong.push("a volume was taken from a running program".into());
                }
                if let VolumeWant::Exists { from: Some(f), .. } = &o.want
                    && old.is_none()
                    && !self.snapshots.get(&f.volume).is_some_and(|l| l.contains(&f.at))
                {
                    self.wrong.push("a volume from a snapshot that is not here".into());
                }
                self.volumes.insert(o.volume.clone(), (o.revision, is));
                let snapshots = self.snapshots.entry(o.volume.clone()).or_default();
                match o.want {
                    VolumeWant::Exists { take, .. } if take > 0 && !snapshots.contains(&take) => {
                        snapshots.push(take);
                    }
                    VolumeWant::Destroyed => snapshots.clear(),
                    _ => {}
                }
                let snapshots = Some(snapshots.clone());
                self.out.push(FromNode::Volume(VolumeState {
                    volume: o.volume,
                    revision: o.revision,
                    state: is,
                    text: String::new(),
                    encrypted: match &o.want {
                        VolumeWant::Exists { key, .. } => Some(key.is_some()),
                        _ => None,
                    },
                    snapshots,
                    trim: None,
                }));
            }
            ToNode::Services(s) => {
                if s.services.is_empty() && !s.on_purpose_empty {
                    self.wrong.push("an empty list of services without a reason".into());
                }
                if self.late > 0 {
                    self.next_services = Some((now + self.late, s));
                    return;
                }
                self.services = Some(s);
                self.applied();
            }
            ToNode::Edge(e) => {
                self.edge = Some(e);
                self.applied();
            }
            ToNode::Moving(m) => self.moving = Some(m),
            ToNode::Session { session, order } => {
                let event = |event| FromNode::Session { session: session.clone(), event };
                let out = |text: &str| SessionEvent::Output { error: false, bytes: text.into(), at: 7 };
                let end = || SessionEvent::Ended { exit_code: Some(0), why: String::new() };
                match order {
                    // `flood 1000` writes so many lines, as fast as it may.
                    SessionOrder::Exec { command, .. } => {
                        let lines = match &command[..] {
                            [c, n] if c == "flood" => n.parse().unwrap(),
                            _ => 0,
                        };
                        let t = Talk { deaf: command[0] == "deaf", lines, room: WINDOW, input: 0 };
                        self.talks.insert(session.clone(), t);
                    }
                    SessionOrder::Connect { port, .. } => {
                        self.talks
                            .insert(session.clone(), Talk { deaf: false, lines: 0, room: WINDOW, input: 0 });
                        self.out.push(event(out(&format!("port {port}\n"))));
                    }
                    SessionOrder::Input(bytes) => {
                        let t = self.talks.get_mut(&session).unwrap();
                        t.input += cost(bytes.len());
                        if !t.deaf {
                            let c = cost(bytes.len());
                            self.out.push(event(SessionEvent::Output { error: false, bytes, at: 0 }));
                            self.out.push(event(SessionEvent::Taken(c)));
                        }
                    }
                    SessionOrder::Size(s) => self.out.push(event(out(&format!("{}x{}", s.cols, s.rows)))),
                    SessionOrder::Taken(n) => {
                        if let Some(t) = self.talks.get_mut(&session) {
                            t.room += n;
                        }
                    }
                    SessionOrder::Logs { .. } | SessionOrder::EndOfInput => {
                        self.out.push(event(out("a line\n")));
                        self.out.push(event(end()));
                    }
                    SessionOrder::Close => drop(self.talks.remove(&session)),
                }
                if let Some(t) = self.talks.get_mut(&session).filter(|t| t.lines > 0) {
                    while t.lines > 0 && t.room >= cost(7) {
                        (t.room, t.lines) = (t.room - cost(7), t.lines - 1);
                        self.out.push(event(out("a line\n")));
                    }
                    if t.lines == 0 {
                        self.out.push(event(end()));
                    }
                }
            }
            ToNode::Network(n) => {
                if n.peers.is_empty() && n.copies.is_empty() && n.allows.is_empty() && !n.on_purpose_empty {
                    self.wrong.push("an empty network without a reason".into());
                }
                if let Some(k) = &mut self.refuses {
                    *k += 1;
                    let why = "nft says no".into();
                    return self.out.push(FromNode::NetworkRefused { revision: n.revision, why });
                }
                self.network = Some(*n);
                self.applied();
            }
            ToNode::NetworkChange(c) => {
                self.changes += 1;
                match self.network.as_ref().and_then(|n| n.changed(&c)) {
                    Some(n) => self.hear(ToNode::Network(Box::new(n)), now, links),
                    None => self.out.push(FromNode::SendWhole(List::Network)),
                }
            }
            ToNode::ServicesChange(c) => {
                self.changes += 1;
                let last = self.next_services.as_ref().map(|n| &n.1).or(self.services.as_ref());
                match last.and_then(|s| s.changed(&c)) {
                    Some(s) => self.hear(ToNode::Services(s), now, links),
                    None => self.out.push(FromNode::SendWhole(List::Services)),
                }
            }
            ToNode::Refused { why } => self.wrong.push(why),
            ToNode::Care(o) => self.look_after(o, now),
            _ => {}
        }
    }
    /// The part of `updates.rs` of the agent that the core can see.
    fn look_after(&mut self, o: CareOrder, now: u64) {
        let fails = |what: &str| match self.cannot.contains(&what) {
            true => WorkState::Failed("404".into()),
            false => WorkState::Done,
        };
        if let CareOrder::Down { step } = o {
            let power = self.care.as_mut().and_then(|c| c.power.as_mut()).expect("it has a UPS");
            power.down = Some((step, !self.cannot.contains(&"end")));
            if self.downs.last().is_none_or(|d| d.0 != step) {
                self.downs.push((step, now));
            }
            return;
        }
        let (id, state) = match &o {
            CareOrder::Look { id } => (id, WorkState::Done),
            CareOrder::Fetch { id, .. } => (id, fails("fetch")),
            CareOrder::Install { id, .. } => (id, fails("install")),
            CareOrder::Reboot { id, .. } => (id, WorkState::Done),
            CareOrder::Down { .. } => unreachable!("above"),
        };
        let Some(care) = self.care.as_mut().filter(|c| c.work.as_ref().is_none_or(|w| w.id != *id)) else {
            return;
        };
        care.work = Some(Work { id: id.clone(), state: state.clone() });
        let updates = care.updates.as_mut().expect("the test has said what is due");
        match &o {
            CareOrder::Install { id, packages } if state == WorkState::Done => {
                updates.after = id.clone();
                updates.due = Measured::Known(vec![]);
                if packages.iter().any(|p| p.name.starts_with("linux")) {
                    updates.reboot = vec!["a new kernel".into()];
                }
            }
            CareOrder::Reboot { boot, .. } => {
                self.told_to_reboot =
                    *boot == if self.boots > 0 { format!("b{}", self.boots) } else { "b".into() };
            }
            _ => {}
        }
        self.orders.push(o);
    }
    fn in_force(&mut self, now: u64) {
        if let Some((_, s)) = self.next_services.take_if(|n| n.0 <= now) {
            self.services = Some(s);
            self.applied();
        }
    }
    fn applied(&mut self) {
        let services = self.services.as_ref().map_or(0, |s| s.revision);
        let edge = self.edge.as_ref().map_or(0, |e| e.revision);
        self.out.push(FromNode::Applied {
            services,
            edge,
            network: self.network.as_ref().map_or(0, |n| n.revision),
            left_out: Default::default(),
        });
    }
    /// Every 5 s, 100 requests arrive for each service that speaks http, and the node reports.
    fn traffic(&mut self, now: u64) {
        if now < self.counted + 5_000 {
            return;
        }
        self.counted = now;
        let mut versions = vec![];
        let works = |b: &(String, u64)| self.copies.values().any(|c| c.a.workload == b.0 && c.ready);
        let down = !self.behind.as_ref().is_none_or(works);
        for s in self.services.iter().flat_map(|s| &s.services) {
            for p in s.ports.iter().filter(|p| p.protocol == "http") {
                let mut by: BTreeMap<String, (u64, &str, bool)> = BTreeMap::new();
                for t in &p.targets {
                    let Some(c) = self.copies.get(&t.copy) else {
                        if self.counts_all {
                            by.entry(t.version.clone()).or_insert((0, "", true));
                        }
                        continue;
                    };
                    let kind = c.a.containers.iter().find_map(|x| x.args.as_ref()?.first());
                    let e = by.entry(t.version.clone()).or_insert((0, "", true));
                    let weight = s.split.iter().find(|x| x.version == t.version).map(|x| u64::from(x.weight));
                    e.0 = if s.split.is_empty() { e.0 + 1 } else { weight.unwrap_or(0) };
                    e.1 = kind.map_or("", String::as_str);
                    e.2 &= c.ready;
                }
                let all: u64 = by.values().map(|x| x.0).sum();
                for (version, (weight, kind, up)) in by {
                    let n = if all == 0 { 0 } else { (100 * weight).div_ceil(all) };
                    let bad = if up && !down && kind != "errors" { 0 } else { n.div_ceil(3) };
                    self.requests = (self.requests.0 + n, self.requests.1 + bad);
                    let key = (s.id.clone(), p.port, version.clone());
                    let c =
                        self.counts.entry(key).or_insert(HttpCounts { since: now, ..HttpCounts::default() });
                    // As with Envoy: times are counted later than the requests.
                    let timed = c.requests;
                    c.requests += n;
                    c.errors += bad;
                    let fast = if kind == "slow" { 0 } else { timed };
                    c.millis = vec![(50, fast), (10_000, timed), (u32::MAX, timed)];
                    let http = if kind == "silent" || self.no_numbers {
                        Measured::Missing("no answer from the proxy".into())
                    } else {
                        Measured::Known(c.clone())
                    };
                    let connections = Measured::Missing("not counted".into());
                    versions.push(VersionNumbers {
                        service: s.id.clone(),
                        port: p.port,
                        version,
                        http,
                        connections,
                    });
                }
            }
        }
        self.out.push(FromNode::Numbers(Box::new(Numbers { agent_started: 1, at: now, versions })));
    }
    /// What programs do by themselves, with the core or without it.
    fn live(&mut self, now: u64, broken: &str) {
        let ids: Vec<Id> = self.copies.keys().cloned().collect();
        for id in ids {
            let c = &self.copies[&id];
            let age = now - c.since;
            let bad =
                c.a.containers.iter().any(|x| x.args.iter().flatten().next().is_some_and(|a| a == broken));
            let free = c.a.volumes.iter().all(|m| {
                let there = self.volumes.get(&m.volume).is_some_and(|v| v.1 == VolumeIs::Ready);
                there && (m.read_only || self.writers(&m.volume) == 0)
            });
            let job = matches!(c.a.restart, Restart::Never { .. });
            // `[sleep, "90"]` works for so many seconds.
            let args = c.a.containers.iter().flat_map(|x| x.args.iter().flatten()).collect::<Vec<_>>();
            let lasts = match args[..] {
                [a, n] if a == "sleep" => n.parse::<u64>().unwrap() * 1000,
                _ => 2_000,
            };
            let slow = self.behind.as_ref().filter(|b| b.0 == c.a.workload).map_or(500, |b| b.1);
            let c = self.copies.get_mut(&id).unwrap();
            match c.asks {
                Some(t) if !c.stop && now < t + 120_000 => continue,
                Some(_) if !c.stop => c.asks = None,
                _ => {}
            }
            match c.phase {
                _ if c.stop && age >= 300 => {
                    let label = c.a.workload.clone();
                    c.phase = Phase::Gone;
                    self.tell(&id, now);
                    self.copies.remove(&id);
                    self.ended.push((id, label));
                    continue;
                }
                _ if c.stop => continue,
                Phase::Waiting if free => (c.phase, c.since) = (Phase::Running, now),
                Phase::Running if job && age >= lasts => {
                    (c.phase, c.exit) = (Phase::Finished, Some(i32::from(bad)));
                }
                Phase::Running if bad && !job && age >= 5_000 => {
                    (c.restarts, c.since, c.exit) = (c.restarts + 1, now, Some(2));
                }
                // `[dies, "90"]` falls over after so many seconds, again and again.
                Phase::Running if c.ready && args_of(&c.a).first().is_some_and(|a| a == "dies") => {
                    if age < args_of(&c.a)[1].parse::<u64>().unwrap() * 1000 {
                        continue;
                    }
                    (c.ready, c.restarts, c.since, c.exit) = (false, c.restarts + 1, now, Some(2));
                }
                Phase::Running if !bad && !job && !c.ready && age >= slow => c.ready = true,
                _ => continue,
            }
            self.tell(&id, now);
        }
        for v in self.volumes.keys() {
            if self.writers(v) > 1 {
                self.wrong.push(format!("two programs write to the volume {v}"));
            }
        }
        // Whoever calls a service finds a copy that runs.
        for s in self.services.iter().flat_map(|s| &s.services) {
            for p in &s.ports {
                for t in &p.targets {
                    if t.node.is_none()
                        && !self.copies.get(&t.copy).is_some_and(|c| c.ready && c.address == t.address)
                    {
                        self.outages += 1;
                    }
                }
            }
        }
    }
}
impl FakeNode {
    /// Says something that its agent would not say by itself.
    pub fn say(&self, m: FromNode) {
        self.state.lock().unwrap().out.push(m);
    }
    pub fn new(m: &Machine) -> (FakeNode, JoinSet<()>) {
        FakeNode::numbered(m, 0, None)
    }
    /// Node `n` with the addresses `100.64.<n>.x`.
    pub fn numbered(m: &Machine, n: u8, net: Option<Arc<Mutex<BTreeSet<Id>>>>) -> (FakeNode, JoinSet<()>) {
        let id = Id::from_parts(START, 77 + u128::from(n));
        if let Some(net) = &net {
            net.lock().unwrap().insert(id.clone());
        }
        let hello = Hello {
            node: id.clone(),
            name: if n == 0 { "vm".into() } else { format!("n{n}") },
            boot: "b".into(),
            agent_version: "0".into(),
            protocol_min: PROTOCOL,
            protocol_max: if n == 0 { PROTOCOL } else { PROTOCOL_MAX },
            platform: "linux/arm64".into(),
            kernel: "7".into(),
            cpu_milli: 4000,
            memory_bytes: 8 << 30,
            slots: 252,
            address: if n == 0 { Ipv4Addr::new(100, 96, 0, 1) } else { Ipv4Addr::new(100, 64, n, 1) },
            key: None,
            features: vec![
                "lasting-address".into(),
                ENCRYPTS.into(),
                SNAPSHOTS.into(),
                "shared-files".into(),
                CEPH.into(),
                MOVES.into(),
                SPEAKS_BGP.into(),
                LOOKED_AFTER.into(),
                CONNECTS.into(),
            ],
            tunnel_key: if n == 0 { String::new() } else { format!("{n:0>43}=") },
            endpoint: None,
            packet_size: 0,
            whole: None,
            closed: false,
            program: Default::default(),
            networks: vec![(Ipv4Addr::new(10, 0, 0, n + 1).into(), 24)],
            macs: vec![[2, 0, 0, 0, 0, n]],
            locked: String::new(),
            mode: m.says.word().into(),
            unknown: vec![],
            hardware: format!("4c4c4544-0051-3510-8052-b4c04f5644{n:02x}"),
        };
        let base = u32::from(hello.address);
        let state = State { base, me: Some(id.clone()), ..State::default() };
        let state = Arc::new(Mutex::new(state));
        let n = FakeNode { id, state, world: m.world.clone(), broken: "broken", hello, net };
        let mut t = JoinSet::new();
        let me = n.clone();
        t.spawn(async move {
            loop {
                sleep_ms(100).await;
                let mut s = me.state.lock().unwrap();
                if !s.off {
                    s.in_force(me.world.now());
                    s.live(me.world.now(), me.broken);
                    s.traffic(me.world.now());
                }
            }
        });
        (n, t)
    }
    pub fn hello(&self) -> &Hello {
        &self.hello
    }
    /// Power is back: the agent starts everything again that it had.
    pub fn boot(&self, now: u64) {
        let mut s = self.state.lock().unwrap();
        s.off = false;
        s.boots += 1;
        for c in s.copies.values_mut() {
            (c.ready, c.since, c.restarts) = (false, now, c.restarts + 1);
            if c.phase != Phase::Finished {
                c.phase = Phase::Waiting;
                c.asks = c.a.name.is_some().then_some(now);
            }
        }
    }
    /// Dials a core again and again, like the real one.
    pub fn connect(&self, links: Links) -> JoinSet<()> {
        let mut t = JoinSet::new();
        let me = self.clone();
        t.spawn(async move {
            loop {
                if me.see(|s| s.off) {
                    sleep_ms(1000).await;
                    continue;
                }
                let (a, b) = tokio::io::duplex(1 << 20);
                let core = links.clone().serve(Link::new(a), None, None);
                tokio::select! {
                    why = core => drop(why),
                    () = me.talk(Link::new(b), &links) => {}
                }
                sleep_ms(1000).await;
            }
        });
        t
    }
    async fn talk(&self, mut l: Link<FromNode, ToNode>, links: &Links) {
        let mut hello = self.hello.clone();
        hello.locked = self.see(|s| s.locked.clone());
        hello.unknown = self.see(|s| s.unknown.clone());
        if !hello.locked.is_empty() {
            (hello.tunnel_key, hello.key) = (String::new(), None);
        }
        let boots = self.see(|s| s.boots);
        if boots > 0 {
            hello.boot = format!("b{boots}");
        }
        let now = self.world.now();
        let _ = l.out.send(FromNode::Hello(hello)).await;
        let held = {
            let mut s = self.state.lock().unwrap();
            s.out.clear();
            let ids: Vec<Id> = s.copies.keys().cloned().collect();
            ids.iter().for_each(|i| s.tell(i, now));
            let revision = |c: &OnNode| if s.damaged.contains(&c.a.copy) { 0 } else { c.a.revision };
            s.copies.values().map(|c| Held { copy: c.a.copy.clone(), revision: revision(c) }).collect()
        };
        let _ = l.out.send(FromNode::Holding(held)).await;
        let mut pulse = 0;
        loop {
            // Switched off from outside.
            if self.see(|s| s.off) {
                return;
            }
            if self.world.now() >= pulse {
                pulse = self.world.now() + 5_000;
                let (pool, mut care, moving) = self.see(|s| (s.pool, s.care.clone(), s.has.clone()));
                let clock = self.world.now();
                if let Some(h) = care.as_mut().and_then(|c| c.hardware.as_mut()) {
                    h.at = clock;
                }
                let p = Pulse { pool, clock, care: care.map(Box::new), moving, ..Pulse::default() };
                let _ = l.out.send(FromNode::Pulse(p)).await;
            }
            let out = std::mem::take(&mut self.state.lock().unwrap().out);
            for m in out {
                if l.out.send(m).await.is_err() {
                    return;
                }
            }
            let m = tokio::time::timeout(Duration::from_millis(20), l.inn.recv()).await;
            match m {
                Ok(Some(ToNode::DoYouSee { question, node })) => {
                    let seen = self.net.as_ref().is_some_and(|n| n.lock().unwrap().contains(&node));
                    let _ = l.out.send(FromNode::Seen { question, node, seen }).await;
                }
                Ok(Some(m)) => self.state.lock().unwrap().hear(m, self.world.now(), links),
                Ok(None) => return,
                Err(_) => {}
            }
        }
    }
    pub fn see<T>(&self, f: impl FnOnce(&State) -> T) -> T {
        f(&self.state.lock().unwrap())
    }
    /// Copies of a workload that run and are ready.
    pub fn ready(&self, label: &str) -> Vec<Id> {
        self.see(|s| {
            let mine = s.copies.values().filter(|c| c.a.workload == label && c.ready);
            mine.map(|c| c.a.copy.clone()).collect()
        })
    }
}
use std::time::Duration;
