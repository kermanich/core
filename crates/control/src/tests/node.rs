//! A small node: it keeps the rules of the protocol, outlives the core, and writes down whatever
//! the core should never have asked.
use super::*;
use crate::world::sleep_ms;
use kermanich_proto::{
    backup::{BACKS_UP, BackupOrder, BackupSaid, BackupSource, BackupTested, Made, Rights, TestEnd},
    disk::{self, CopyIs, Mark, Source},
    network::{List, NetworkState},
    node::*,
    secrets::{PlacedBackup, VersionRef},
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
    /// What each machine wrote down about a volume. Another machine knows nothing of it.
    notes: BTreeMap<(Id, Id), Noted>,
    /// Volumes whose pool in the image is full.
    pub crowded: BTreeSet<Id>,
    /// New volumes with the snapshot that they began with.
    pub begun: Vec<(Id, Id, u64)>,
    /// The place of the backups gives nothing.
    pub away: bool,
}
/// What one machine remembers of an image.
struct Noted {
    turn: u64,
    want: VolumeWant,
    /// It was complete here.
    full: bool,
    /// Files of a backup are coming, and it is not complete before all are there.
    filling: bool,
    anew: Vec<Id>,
    taken: u64,
}
impl FakeCeph {
    fn hear(&mut self, me: &Id, o: &VolumeOrder, used: bool, locked: bool) -> (u64, VolumeIs, String) {
        let at = (me.clone(), o.volume.clone());
        let new =
            || Noted { turn: 0, want: o.want.clone(), full: false, filling: false, anew: vec![], taken: 0 };
        let n = self.notes.entry(at).or_insert_with(new);
        if n.turn <= o.revision {
            (n.turn, n.want) = (o.revision, o.want.clone());
        }
        self.look(me, &o.volume, used, locked)
    }
    /// Carries the last order out once more, as in `ebs.rs` of the agent. `kermanich_proto::cases` binds both.
    fn look(&mut self, me: &Id, volume: &Id, used: bool, locked: bool) -> (u64, VolumeIs, String) {
        let at = (me.clone(), volume.clone());
        let Some(mut n) = self.notes.remove(&at) else {
            return (0, VolumeIs::Failed, "this machine never had an order for it".into());
        };
        let (is, text) =
            self.carry_out(me, volume, &mut n, used, locked).unwrap_or_else(|why| (VolumeIs::Failed, why));
        let (turn, moved) = (n.turn, matches!(n.want, VolumeWant::Image { .. }) && is == VolumeIs::Released);
        if !moved && is != VolumeIs::Destroyed {
            self.notes.insert(at, n);
        }
        (turn, is, text)
    }
    fn carry_out(
        &mut self,
        me: &Id,
        volume: &Id,
        n: &mut Noted,
        used: bool,
        locked: bool,
    ) -> Result<(VolumeIs, String), String> {
        let taken = || Err::<(VolumeIs, String), String>("a copy still uses it".into());
        let known = self.images.get(volume).cloned();
        let (first, over, snapshots, take, from, anew, backup) = match n.want.clone() {
            VolumeWant::Image { first, over, snapshots, take, from, anew, backup, .. } => {
                (first, over, snapshots, take, from, anew, backup.is_some())
            }
            _ if used => return taken(),
            VolumeWant::ImageGone { .. } if locked => return Err("its login is not on this machine".into()),
            VolumeWant::ImageGone { .. } => {
                self.images.remove(volume);
                self.snapshots.remove(volume);
                return Ok((VolumeIs::Destroyed, String::new()));
            }
            _ => {
                if let Some((Some(who), last)) = known
                    && who == *me
                {
                    self.images.insert(volume.clone(), (None, last));
                }
                return Ok((VolumeIs::Released, String::new()));
            }
        };
        let decided = anew.filter(|a| first && !n.anew.contains(a));
        if let (Some(a), false) = (&decided, used) {
            n.anew.push(a.clone());
            (n.full, n.filling) = (false, false);
        }
        n.filling |= first && !n.full && backup;
        // Without the backup nobody goes on with it, and nobody makes an empty one.
        let first = first && !n.full && n.filling == backup;
        if locked {
            return Err("its key is not on this machine".into());
        }
        match &known {
            None if !first && used && decided.is_some() => return taken(),
            None if !first => return Ok((VolumeIs::Missing, "the image is not there".into())),
            Some((_, last)) if *last > n.turn => {
                let gone = Ok((VolumeIs::Released, "another machine has it by now".into()));
                return if used { Err(format!("{TAKEN}: another machine has it by now")) } else { gone };
            }
            None => {
                if let Some(f) = &from {
                    if self.images.get(&f.volume).is_none_or(|i| i.0.as_ref() != Some(me))
                        || !self.snapshots.get(&f.volume).is_some_and(|l| l.contains(&f.at))
                    {
                        return Err("the volume of the snapshot is not open on this machine".into());
                    }
                    self.begun.push((volume.clone(), f.volume.clone(), f.at));
                }
            }
            Some((Some(other), _)) if other != me => {
                if over == TakeOver::No {
                    return Err("another client still has it open".into());
                }
                self.cut.push((volume.clone(), other.clone(), over));
            }
            Some(_) => {}
        }
        if n.filling && !first {
            return Ok((VolumeIs::Missing, "the image is blank".into()));
        }
        if n.filling && self.away {
            // The image is there by now, and nothing in it counts.
            self.images.insert(volume.clone(), (Some(me.clone()), n.turn));
            return Err(AWAY.into());
        }
        n.filling = false;
        self.images.insert(volume.clone(), (Some(me.clone()), n.turn));
        self.rules.insert(volume.clone(), snapshots.as_ref().map(|s| (s.every, s.keep)));
        n.full = true;
        n.anew.extend(decided.filter(|a| !n.anew.contains(a)));
        if take > n.taken {
            n.taken = take;
            if self.crowded.contains(volume) {
                return Ok((VolumeIs::Ready, "no snapshot was made: the pool is full".into()));
            }
            self.snapshots.entry(volume.clone()).or_default().push(take);
        }
        Ok((VolumeIs::Ready, String::new()))
    }
}
/// A local disk, and what the agent wrote down about it.
struct Disk {
    order: VolumeOrder,
    there: Option<u64>,
    trash: Option<u64>,
    existed: bool,
    trashed: bool,
    destroyed: bool,
    encrypted: bool,
    taken: u64,
    anew: Vec<Id>,
    /// Its files are coming back from a backup.
    filling: bool,
}
const AWAY: &str = "its backup does not come back: the place is away";
impl Disk {
    fn of(order: VolumeOrder) -> Disk {
        let encrypted = matches!(order.want, VolumeWant::Exists { key: Some(_), .. });
        let (there, trash, existed, trashed, destroyed) = (None, None, false, false, false);
        let (taken, anew, filling) = (0, vec![], false);
        Disk { order, there, trash, existed, trashed, destroyed, encrypted, taken, anew, filling }
    }
    fn says(
        id: &Id,
        revision: u64,
        state: VolumeIs,
        text: String,
        encrypted: Option<bool>,
        snapshots: Vec<u64>,
    ) -> VolumeState {
        let snapshots = Some(snapshots);
        VolumeState {
            volume: id.clone(),
            revision,
            state,
            text,
            encrypted,
            snapshots,
            trim: None,
            closed: None,
            copies: None,
        }
    }
}
#[derive(Default)]
pub struct State {
    /// Days pass: it looks around only after so many milliseconds, and stays connected. 0: as usual.
    pub step: u64,
    pub ceph: Arc<Mutex<FakeCeph>>,
    me: Option<Id>,
    pub copies: BTreeMap<Id, OnNode>,
    /// What it said last about each.
    pub volumes: BTreeMap<Id, (u64, VolumeIs)>,
    disks: BTreeMap<Id, Disk>,
    /// Features that its agent does not have yet.
    pub lacks: Vec<&'static str>,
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
    /// What programs have written so far. A capture has what its volume had when it was made.
    pub content: BTreeMap<Id, u64>,
    /// Volumes that it opens for nobody: for whom, since when they are really closed, and the order.
    pub closed: BTreeMap<Id, (Id, Option<u64>, u64)>,
    /// To unmount a disk takes so long here, and so long to copy one.
    pub slow: (u64, u64),
    /// Disks of test environments, by volume: the copies by number, each with what it was made from and its data. The base
    /// has the number 0. `None`: somebody keeps them, so they have no mark.
    pub trials: BTreeMap<Id, Trial>,
    /// Why it can make no copy.
    pub no_copies: String,
    /// Captures that are being made: of which volume, and when they are done.
    making: BTreeMap<Id, (Id, u64)>,
    /// It says "gone" and "closed" at once, while its programs still write for 5 s.
    pub lies: bool,
    /// Why it can make no capture.
    pub no_captures: String,
    /// It cannot get the key of any volume.
    pub no_keys: bool,
    /// What it was told about backups of volumes. With `backup` in `cannot` they fail, with `answer` it says nothing.
    pub backups: Vec<BackupOrder>,
    /// New volumes with the backup whose files it has brought. With `bring` in `cannot` that fails.
    pub brought: Vec<(Id, BackupSource)>,
    /// What lies in its volumes.
    pub files: u64,
    /// The pool for local disks takes nothing new.
    pub full: bool,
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
#[derive(Clone, Debug, Default)]
pub struct Trial {
    pub mark: Option<Mark>,
    /// Origin and data.
    pub disks: BTreeMap<u64, (String, u64)>,
    /// The highest number that was ever here.
    pub seen: u64,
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
    /// A local disk hears an order, as in `volumes.rs` of the agent. `kermanich_proto::cases` binds both.
    fn local(&mut self, o: VolumeOrder, used: bool) -> VolumeState {
        let of = o.volume.clone();
        match self.disks.get_mut(&of) {
            Some(d) if d.order.revision > o.revision => {}
            Some(d) => d.order = o,
            None => drop(self.disks.insert(of.clone(), Disk::of(o))),
        }
        self.look(&of, used)
    }
    /// Carries the last order out once more, and says what is there.
    fn look(&mut self, id: &Id, used: bool) -> VolumeState {
        let Some(mut d) = self.disks.remove(id) else {
            let text = "this node never had an order for it".into();
            return Disk::says(id, 0, VolumeIs::Missing, text, None, vec![]);
        };
        let (is, text) = self.carry_out(&mut d, used).unwrap_or_else(|why| (VolumeIs::Failed, why));
        let turn = d.order.revision;
        self.volumes.insert(id.clone(), (turn, is));
        self.disks.insert(id.clone(), d);
        let encrypted = Some(self.disks[id].encrypted);
        let snapshots = self.snapshots.get(id).cloned().unwrap_or_default();
        let mut s = Disk::says(id, turn, is, text, encrypted, snapshots);
        s.closed = self.closed.get(id).filter(|c| c.1.is_some()).map(|c| c.0.clone());
        s
    }
    fn carry_out(&mut self, d: &mut Disk, used: bool) -> Result<(VolumeIs, String), String> {
        let id = d.order.volume.clone();
        let taken = || Err::<(VolumeIs, String), String>("a copy still uses it".into());
        let (bytes, first, from, take, key, backup, anew) = match d.order.want.clone() {
            VolumeWant::Trashed | VolumeWant::Destroyed if used => return taken(),
            VolumeWant::Trashed => {
                if let Some(n) = d.there.take() {
                    (d.trash, d.trashed) = (Some(n), true);
                }
                let is = if d.trash.is_some() { VolumeIs::Trashed } else { VolumeIs::Missing };
                return Ok((is, String::new()));
            }
            VolumeWant::Destroyed => {
                (d.there, d.trash, d.destroyed) = (None, None, true);
                self.snapshots.remove(&id);
                return Ok((VolumeIs::Destroyed, String::new()));
            }
            VolumeWant::Exists { filesystem, .. } if filesystem != "ext4" => {
                return Err(format!("file system `{filesystem}` is not supported"));
            }
            VolumeWant::Exists { bytes, first, from, take, key, backup, anew, .. } => {
                (bytes, first, from, take, key.is_some(), backup, anew)
            }
            _ => return Err("this is an order for a disk that can go to another machine".into()),
        };
        let anew = anew.filter(|_| !self.lacks.contains(&ANEW));
        let decided = anew.filter(|a| first && !d.anew.contains(a));
        let locked = |encrypted: bool| match encrypted && self.no_keys {
            true => Err("its key is not on this machine".to_owned()),
            false => Ok(()),
        };
        match (d.there, d.trash) {
            (Some(n), _) => {
                locked(d.encrypted)?;
                if bytes > n && self.full {
                    return Err("there is no room".into());
                }
                d.there = Some(n.max(bytes));
            }
            (None, Some(n)) if d.trashed => (d.there, d.trash) = (Some(n), None),
            (None, trash) => {
                let goes_on = d.filling && backup.is_some();
                if d.existed && !goes_on || d.trashed || d.destroyed || !first {
                    let missing = |why: &str| Ok((VolumeIs::Missing, why.into()));
                    let snapshots = self.snapshots.get(&id).is_some_and(|l| !l.is_empty());
                    match &decided {
                        None => return missing("the volume existed and cannot be found on this node"),
                        Some(_) if used => return taken(),
                        Some(_) if trash.is_some() || snapshots => {
                            return missing("something of it is still here");
                        }
                        Some(_) => (d.existed, d.trashed, d.destroyed, d.taken) = (false, false, false, 0),
                    }
                }
                // Written down before anything is made.
                d.anew.extend(decided.clone());
                d.filling = backup.is_some();
                d.existed = d.filling;
                let mut whole = bytes;
                d.encrypted = key;
                if let Some(f) = &from {
                    if !self.snapshots.get(&f.volume).is_some_and(|l| l.contains(&f.at)) {
                        return Err("the snapshot that it begins with is not on this node".into());
                    }
                    let source = self.disks.get(&f.volume).ok_or("nothing is known of its volume")?;
                    d.encrypted = source.encrypted;
                    whole = source.there.unwrap_or(bytes);
                    if bytes < whole {
                        return Err("the snapshot is larger than the volume".into());
                    }
                }
                locked(d.encrypted)?;
                if self.full {
                    return Err("there is no room".into());
                }
                if let Some(b) = backup {
                    if self.cannot.contains(&"bring") {
                        return Err(AWAY.into());
                    }
                    self.brought.push((id.clone(), b));
                }
                d.there = Some(whole.max(bytes));
            }
        }
        (d.existed, d.trashed, d.filling) = (true, false, false);
        d.anew.extend(decided.filter(|a| !d.anew.contains(a)));
        if take > d.taken {
            d.taken = take;
            if self.full {
                return Ok((VolumeIs::Ready, "no snapshot was made: the disk for volumes is full".into()));
            }
            self.snapshots.entry(id).or_default().push(take);
        }
        Ok((VolumeIs::Ready, String::new()))
    }
    /// Its disks are new and empty, and what its agent wrote down is still there.
    pub fn lose_disks(&mut self) {
        self.disks.values_mut().for_each(|d| (d.there, d.trash) = (None, None));
        self.snapshots.clear();
        self.look_again(|_| true);
    }
    /// Images that failed. The next look can say something else, as when the program that used one has ended.
    fn look_at_images(&mut self) {
        let Some(me) = self.me.clone() else { return };
        let mut ceph = self.ceph.lock().unwrap();
        let failed = |id: &Id| self.volumes.get(id).is_some_and(|v| v.1 == VolumeIs::Failed);
        let mine = ceph.notes.keys().filter(|k| k.0 == me && failed(&k.1)).map(|k| k.1.clone());
        for id in mine.collect::<Vec<_>>() {
            let (turn, is, text) = ceph.look(&me, &id, self.writers(&id) > 0, self.no_keys);
            if self.volumes.insert(id.clone(), (turn, is)) != Some((turn, is)) {
                let l = ceph.snapshots.get(&id).cloned().unwrap_or_default();
                let mut s = Disk::says(&id, turn, is, text, Some(true), l);
                s.snapshots.take_if(|_| is != VolumeIs::Ready);
                self.out.push(FromNode::Volume(s));
            }
        }
    }
    /// The agent looks by itself, and says what is different.
    fn look_again(&mut self, which: impl Fn(VolumeIs) -> bool) {
        for id in self.disks.keys().cloned().collect::<Vec<_>>() {
            let old = self.volumes.get(&id).copied();
            if old.is_some_and(|o| which(o.1)) {
                let used = self.writers(&id) > 0;
                let s = self.look(&id, used);
                if old != Some((s.revision, s.state)) {
                    self.out.push(FromNode::Volume(s));
                }
            }
        }
    }
    fn writers(&self, v: &Id) -> usize {
        self.who_writes(v).count()
    }
    fn who_writes(&self, v: &Id) -> impl Iterator<Item = &OnNode> {
        let holds = move |c: &&OnNode| {
            !matches!(c.phase, Phase::Gone | Phase::Waiting)
                && c.a.volumes.iter().any(|m| m.volume == *v && !m.read_only)
        };
        self.copies.values().filter(holds)
    }
    /// What it has to say. As the agent, it names the copy that keeps a disk.
    fn say(&mut self) -> Vec<FromNode> {
        let mut out = std::mem::take(&mut self.out);
        for m in &mut out {
            if let FromNode::Volume(s) = m
                && let Some(c) = self.who_writes(&s.volume).next()
            {
                s.text = s.text.replace("a copy still", &format!("copy {} still", c.a.copy));
            }
        }
        out
    }
    /// `kermanich-node stop-copy` on this machine.
    pub fn stop_by_hand(&mut self, copy: &Id, now: u64) {
        let c = self.copies.get_mut(copy).unwrap();
        (c.stop, c.since, c.ready, c.phase) = (true, now, false, Phase::Leaving);
        self.tell(copy, now);
    }
    /// The rules of `volumes/environment.rs` of the agent.
    fn capture(&mut self, o: VolumeOrder, now: u64, links: &Links) {
        let VolumeWant::Captured { of, capture, first, key, key_of } = &o.want else { unreachable!() };
        let placed = links.placements.now();
        let mine = placed.copies.iter().find(|c| c.copy == o.volume && Some(&c.node) == self.me.as_ref());
        if !key.iter().chain(key_of).all(|k| mine.is_some_and(|c| c.secrets.contains(k))) {
            self.wrong.push("a machine cannot get the keys for a capture".into());
        }
        let closed = self.closed.get(of).is_some_and(|c| c.0 == *capture && c.1.is_some());
        let (state, text) = match self.content.contains_key(&o.volume) {
            true => (VolumeIs::Ready, String::new()),
            false if !*first => (VolumeIs::Missing, "it is not here any more".into()),
            false if !closed && !self.lies => {
                self.wrong.push("a capture of a volume that is not closed".into());
                (VolumeIs::Failed, "the volume is not closed".into())
            }
            false if !self.no_captures.is_empty() => (VolumeIs::Failed, self.no_captures.clone()),
            false => {
                self.volumes.insert(o.volume.clone(), (o.revision, VolumeIs::Failed));
                self.making.entry(o.volume).or_insert((of.clone(), now + self.slow.1));
                return;
            }
        };
        self.volumes.insert(o.volume.clone(), (o.revision, state));
        self.volume(&o.volume, text);
    }
    /// The same for the disks of environments.
    fn trial(&mut self, o: VolumeOrder, links: &Links) {
        let id = o.volume.clone();
        let placed = links.placements.now();
        let mine = placed.copies.iter().find(|c| c.copy == id && Some(&c.node) == self.me.as_ref());
        let has = |k: &VersionRef| mine.is_some_and(|c| c.secrets.contains(k));
        let used = self.writers(&id) > 0;
        let mut t = self.trials.remove(&id).unwrap_or_default();
        let data = self.content.get(&id).copied().unwrap_or(0);
        // What programs wrote belongs to the copy in use.
        if let Some(d) = t.disks.get_mut(&t.seen).filter(|_| t.seen > 0) {
            d.1 = data;
        }
        let fits = |m: &Mark| t.mark.as_ref().is_none_or(|x| x.with(1) == m.with(1));
        let mut wrong: Vec<&str> = vec![];
        let no = |why: &str| (VolumeIs::Failed, why.to_owned());
        let (state, text) = match &o.want {
            VolumeWant::Copy { mark, .. }
            | VolumeWant::Base { mark, .. }
            | VolumeWant::CopyGone { mark, .. }
                if !fits(mark) =>
            {
                wrong.push("an order for a disk with another mark");
                no("the mark does not fit")
            }
            VolumeWant::Copy { mark, first, from, gone_below, key, .. } => {
                let from = match from {
                    Source::Nothing => Some((String::new(), 0)),
                    Source::Capture { is, key: of } if mark.number == 1 => {
                        if !of.iter().chain(key).all(has) {
                            wrong.push("a machine cannot get the keys for a copy");
                        }
                        self.content.get(is).map(|d| (disk::capture(is), *d))
                    }
                    Source::Capture { .. } => t.disks.get(&0).map(|b| (disk::base(&id), b.1)),
                };
                let gone: Vec<u64> = t
                    .disks
                    .keys()
                    .copied()
                    .filter(|n| *n > 0 && n < gone_below && *n != mark.number)
                    .collect();
                match (t.disks.contains_key(&mark.number), from) {
                    (true, _) => {
                        for n in gone {
                            t.disks.remove(&n);
                        }
                        (VolumeIs::Ready, String::new())
                    }
                    (false, _) if !first || mark.number <= t.seen => (VolumeIs::Missing, "it is gone".into()),
                    (false, _) if !self.no_copies.is_empty() => no(&self.no_copies),
                    (false, None) => no("what it begins with is not here"),
                    (false, Some(_)) if used => {
                        wrong.push("a disk was changed under a running program");
                        no("it is in use")
                    }
                    (false, Some(from)) => {
                        self.content.insert(id.clone(), from.1);
                        t.disks.insert(mark.number, from);
                        (t.seen, t.mark) = (mark.number, Some(mark.clone()));
                        (VolumeIs::Ready, String::new())
                    }
                }
            }
            VolumeWant::Base { .. } if t.disks.contains_key(&0) => (VolumeIs::Ready, String::new()),
            VolumeWant::Base { .. } => match t.disks.remove(&1) {
                _ if used => {
                    wrong.push("a disk in use became the base");
                    no("it is in use")
                }
                Some(d) => {
                    t.disks.insert(0, d);
                    (VolumeIs::Ready, String::new())
                }
                None => (VolumeIs::Missing, "it is gone".into()),
            },
            VolumeWant::CopyGone { .. } if used => {
                wrong.push("a volume was taken from a running program");
                no("it is in use")
            }
            VolumeWant::CopyGone { .. } => {
                t.disks.clear();
                self.content.remove(&id);
                (VolumeIs::Destroyed, String::new())
            }
            w => unreachable!("{w:?}"),
        };
        self.wrong.extend(wrong.into_iter().map(String::from));
        self.trials.insert(id.clone(), t);
        self.volumes.insert(id.clone(), (o.revision, state));
        self.volume(&id, text);
    }
    fn copies_of(&self, id: &Id) -> Option<Vec<CopyIs>> {
        let t = self.trials.get(id)?;
        let Some(mark) = &t.mark else { return Some(vec![]) };
        let one = |(n, d): (&u64, &(String, u64))| CopyIs {
            mark: mark.with((*n).max(1)),
            origin: d.0.clone(),
            read_only: *n == 0,
        };
        Some(t.disks.iter().map(one).collect())
    }
    fn volume(&mut self, id: &Id, text: String) {
        let (revision, state) = self.volumes[id];
        self.out.push(FromNode::Volume(VolumeState {
            volume: id.clone(),
            revision,
            state,
            text,
            encrypted: None,
            snapshots: None,
            trim: None,
            closed: self.closed.get(id).filter(|c| c.1.is_some()).map(|c| c.0.clone()),
            copies: self.copies_of(id),
        }));
    }
    /// Closes what is to be closed and nobody uses, and ends the captures that are done.
    fn captures(&mut self, now: u64) {
        for id in self.closed.keys().cloned().collect::<Vec<_>>() {
            let used = self.copies.values().any(|c| {
                !matches!(c.phase, Phase::Waiting | Phase::Finished)
                    && c.a.volumes.iter().any(|m| m.volume == id)
            });
            let c = self.closed.get_mut(&id).unwrap();
            if self.lies && c.1.is_none() {
                c.1 = Some(now);
                self.volume(&id, String::new());
            } else if self.lies {
            } else if used && c.1.is_some() {
                self.wrong.push(format!("the closed volume {id} was opened"));
            } else if used {
                c.2 = now;
            } else if c.1.is_none() && now >= c.2 + self.slow.0 {
                c.1 = Some(now);
                self.volume(&id, String::new());
            }
        }
        let done = |m: &(&Id, &(Id, u64))| now >= m.1.1;
        for (id, of) in
            self.making.iter().filter(done).map(|m| (m.0.clone(), m.1.0.clone())).collect::<Vec<_>>()
        {
            self.making.remove(&id);
            if !self.lies && self.closed.get(&of).is_none_or(|c| c.1.is_none()) {
                self.wrong.push(format!("the volume {of} was opened while it was copied"));
            }
            self.content.insert(id.clone(), self.content.get(&of).copied().unwrap_or(0));
            self.volumes.get_mut(&id).unwrap().1 = VolumeIs::Ready;
            self.volume(&id, String::new());
        }
    }
    pub fn hear(&mut self, m: ToNode, now: u64, links: &Links) {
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
                        c.phase = if self.lies { Phase::Gone } else { Phase::Leaving };
                        self.tell(&copy, now);
                        self.copies.get_mut(&copy).unwrap().phase = Phase::Leaving;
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
            ToNode::Backup(o) => {
                if let BackupOrder::Make { run, volume, number, key, .. } = &o {
                    let placed = links.placements.now();
                    let me = self.me.clone().unwrap();
                    let has_key = placed.copies.iter().any(|c| c.node == me && c.secrets.contains(key));
                    let may = |b: &PlacedBackup| {
                        b.node == me
                            && b.volume == *volume
                            && b.number == *number
                            && b.rights == Rights::Backup
                    };
                    if !has_key || !placed.backups.iter().any(may) {
                        self.wrong.push("a backup without the right to write or without its key".into());
                    }
                    if !self.cannot.contains(&"answer") {
                        let made = Made {
                            snapshot: Value::text(run.as_str()).digest().repeat(2),
                            files: self.files,
                            bytes: self.files * 1000,
                            sent: 10,
                            took_ms: 60_000,
                        };
                        let bad = self.cannot.contains(&"backup");
                        let end = if bad { Err("a file could not be read".into()) } else { Ok(made) };
                        self.out.push(FromNode::Backup(BackupSaid { run: run.clone(), end }));
                    }
                }
                if let BackupOrder::Test { run } = &o {
                    let me = self.me.clone().unwrap();
                    let may = |b: &PlacedBackup| b.node == me && b.rights == Rights::Read;
                    if !links.placements.now().backups.iter().any(may) {
                        self.wrong.push("a test without the right to read".into());
                    }
                    let end = match self.cannot.contains(&"test") {
                        true => TestEnd::Failed("two.txt: other content".into()),
                        false => TestEnd::Same { files: self.files },
                    };
                    if !self.cannot.contains(&"end a test") {
                        self.out.push(FromNode::BackupTested(BackupTested {
                            run: run.clone(),
                            took_ms: 180_000,
                            end,
                        }));
                    }
                }
                self.backups.push(o);
            }
            ToNode::Volume(o) => {
                if self.volumes.get(&o.volume).is_some_and(|x| x.0 > o.revision) {
                    // As the agent: it carries nothing out, and says what holds, with the number of its last one.
                    return self.volume(&o.volume, String::new());
                }
                let image = matches!(o.want, VolumeWant::Image { .. });
                let there = match image {
                    true => self.ceph.lock().unwrap().images.contains_key(&o.volume),
                    false => self.disks.get(&o.volume).is_some_and(|d| d.there.is_some()),
                };
                if let Some(b) = o.want.backup().filter(|_| !there) {
                    let placed = links.placements.now();
                    let me = self.me.clone().unwrap();
                    let has_key = placed.copies.iter().any(|c| c.node == me && c.secrets.contains(&b.key));
                    let read = |x: &PlacedBackup| {
                        x.node == me
                            && x.volume == b.volume
                            && x.number == b.number
                            && x.rights == Rights::Read
                    };
                    if !has_key || !placed.backups.iter().any(read) {
                        self.wrong
                            .push("a backup to bring without the right to read or without its key".into());
                    }
                    // It works on it, and says nothing yet.
                    if self.cannot.contains(&"go on") {
                        return;
                    }
                    if image && self.cannot.contains(&"bring") {
                        self.volumes.insert(o.volume.clone(), (o.revision, VolumeIs::Failed));
                        let (is, text) = (VolumeIs::Failed, AWAY.into());
                        let mut s = Disk::says(&o.volume, o.revision, is, text, Some(true), vec![]);
                        s.snapshots = None;
                        return self.out.push(FromNode::Volume(s));
                    }
                    if image {
                        self.brought.push((o.volume.clone(), b.clone()));
                    }
                }
                match &o.closed_for {
                    Some(c) if self.closed.get(&o.volume).is_some_and(|x| x.0 == *c) => {}
                    Some(c) => drop(self.closed.insert(o.volume.clone(), (c.clone(), None, now))),
                    None => drop(self.closed.remove(&o.volume)),
                }
                if let VolumeWant::Captured { .. } = &o.want {
                    return self.capture(o, now, links);
                }
                if let VolumeWant::Copy { .. } | VolumeWant::Base { .. } | VolumeWant::CopyGone { .. } =
                    &o.want
                {
                    return self.trial(o, links);
                }
                // An order for a volume: whoever gave it means one that somebody keeps.
                if let Some(t) = self.trials.get_mut(&o.volume) {
                    t.mark = None;
                }
                if let VolumeWant::Image { .. } | VolumeWant::ImageGone { .. } | VolumeWant::Released =
                    &o.want
                {
                    if self.volumes.get(&o.volume).is_some_and(|x| x.0 > o.revision) {
                        return;
                    }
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
                    if used && !matches!(o.want, VolumeWant::Image { .. }) {
                        self.wrong.push("a volume was taken from a running program".into());
                    }
                    let (_, state, text) = self.ceph.lock().unwrap().hear(&me, &o, used, self.no_keys);
                    self.volumes.insert(o.volume.clone(), (o.revision, state));
                    let (volume, revision, encrypted) = (o.volume, o.revision, Some(true));
                    let l = self.ceph.lock().unwrap().snapshots.get(&volume).cloned().unwrap_or_default();
                    let snapshots = (state == VolumeIs::Ready).then_some(l);
                    let s = VolumeState {
                        volume,
                        revision,
                        state,
                        text,
                        encrypted,
                        snapshots,
                        trim: None,
                        closed: None,
                        copies: None,
                    };
                    return self.out.push(FromNode::Volume(s));
                }
                // A capture was made without an order for a disk.
                if self.content.contains_key(&o.volume) && !self.disks.contains_key(&o.volume) {
                    let mut d = Disk::of(o.clone());
                    (d.there, d.existed) = (Some(1), true);
                    self.disks.insert(o.volume.clone(), d);
                }
                if o.want == VolumeWant::Destroyed {
                    self.content.remove(&o.volume);
                }
                let used = self.writers(&o.volume) > 0;
                if used && matches!(o.want, VolumeWant::Trashed | VolumeWant::Destroyed) {
                    self.wrong.push("a volume was taken from a running program".into());
                }
                let said = self.local(o, used);
                self.out.push(FromNode::Volume(said));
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
        self.look_again(|is| is == VolumeIs::Failed);
        self.look_at_images();
        let ids: Vec<Id> = self.copies.keys().cloned().collect();
        for id in ids {
            let c = &self.copies[&id];
            let age = now - c.since;
            let bad =
                c.a.containers.iter().any(|x| x.args.iter().flatten().next().is_some_and(|a| a == broken));
            let free = c.a.volumes.iter().all(|m| {
                let there = self.volumes.get(&m.volume).is_some_and(|v| v.1 == VolumeIs::Ready);
                there && !self.closed.contains_key(&m.volume) && (m.read_only || self.writers(&m.volume) == 0)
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
                _ if c.stop && age >= if self.lies { 5_000 } else { 300 } => {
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
                ANEW.into(),
                "shared-files".into(),
                CEPH.into(),
                MOVES.into(),
                SPEAKS_BGP.into(),
                PROVES.into(),
                LOOKED_AFTER.into(),
                CONNECTS.into(),
                BACKS_UP.into(),
            ],
            tunnel_key: if n == 0 { String::new() } else { format!("{n:0>43}=") },
            endpoint: None,
            packet_size: 0,
            whole: None,
            closed: false,
            program: kermanich_proto::version::Program::this(),
            networks: vec![(Ipv4Addr::new(10, 0, 0, n + 1).into(), 24)],
            macs: vec![[2, 0, 0, 0, 0, n]],
            locked: String::new(),
            mode: m.says.word().into(),
            unknown: vec![],
            hardware: format!("4c4c4544-0051-3510-8052-b4c04f5644{n:02x}"),
        };
        let mut hello = hello;
        if m.says.is_test() {
            hello.features.push(kermanich_proto::disk::COPIES.into());
        }
        let base = u32::from(hello.address);
        let state = State { base, me: Some(id.clone()), ..State::default() };
        let state = Arc::new(Mutex::new(state));
        let n = FakeNode { id, state, world: m.world.clone(), broken: "broken", hello, net };
        let mut t = JoinSet::new();
        let me = n.clone();
        t.spawn(async move {
            loop {
                sleep_ms(me.see(|s| s.step.max(100))).await;
                let mut s = me.state.lock().unwrap();
                if !s.off {
                    s.in_force(me.world.now());
                    s.live(me.world.now(), me.broken);
                    s.captures(me.world.now());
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
        self.see(|s| hello.features.retain(|f| !s.lacks.contains(&f.as_str())));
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
            let out = self.state.lock().unwrap().say();
            for m in out {
                if l.out.send(m).await.is_err() {
                    return;
                }
            }
            let wait = Duration::from_millis(if self.see(|s| s.step > 0) { 1_000 } else { 20 });
            let m = tokio::time::timeout(wait, l.inn.recv()).await;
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

/// The stand-in against the table that the real agent has to pass too.
struct Table {
    node: State,
    last: Id,
    used: bool,
}
impl kermanich_proto::cases::Agent for Table {
    fn act(&mut self, a: &kermanich_proto::cases::Act) -> VolumeState {
        use kermanich_proto::cases::Act;
        match a {
            Act::Hears(o) => {
                self.last = o.volume.clone();
                return self.node.local(o.clone(), self.used);
            }
            Act::Loses => self.node.lose_disks(),
            Act::LosesAndUpgrades => unreachable!("not in the table for local disks"),
            // What it knows is what it wrote down.
            Act::Restarts => {}
            Act::Used(is) => self.used = *is,
            Act::NoKey(no) => self.node.no_keys = *no,
            Act::Full(is) => self.node.full = *is,
            Act::Comes(is) => self.node.cannot = if *is { vec![] } else { vec!["bring"] },
            Act::Returns => self.node.disks.get_mut(&self.last).unwrap().there = Some(10),
        }
        self.node.look(&self.last, self.used)
    }
}
#[test]
fn answers_as_a_real_agent() {
    let new = |_: &str| Table { node: State::default(), last: Id::from_parts(3, 1), used: false };
    let wrong = kermanich_proto::cases::run(kermanich_proto::cases::local(), new);
    assert!(wrong.is_empty(), "{wrong:#?}");
}
/// The same for images.
struct Images {
    ceph: FakeCeph,
    last: Id,
    used: bool,
    locked: bool,
}
impl kermanich_proto::cases::Agent for Images {
    fn act(&mut self, a: &kermanich_proto::cases::Act) -> VolumeState {
        use kermanich_proto::cases::Act;
        let me = Id::from_parts(4, 1);
        let mut said = None;
        match a {
            Act::Hears(o) => {
                self.last = o.volume.clone();
                said = Some(self.ceph.hear(&me, o, self.used, self.locked));
            }
            // An older agent wrote down as well that an image was complete.
            Act::Loses | Act::LosesAndUpgrades => {
                self.ceph.images.remove(&self.last);
                self.ceph.snapshots.remove(&self.last);
            }
            Act::Restarts => {}
            Act::Used(is) => self.used = *is,
            Act::NoKey(no) => self.locked = *no,
            Act::Full(true) => drop(self.ceph.crowded.insert(self.last.clone())),
            Act::Full(false) => drop(self.ceph.crowded.remove(&self.last)),
            Act::Comes(is) => self.ceph.away = !*is,
            Act::Returns => unreachable!("only in the table for local disks"),
        }
        let (turn, is, text) =
            said.unwrap_or_else(|| self.ceph.look(&me, &self.last, self.used, self.locked));
        let snapshots = self.ceph.snapshots.get(&self.last).cloned().unwrap_or_default();
        Disk::says(&self.last, turn, is, text, Some(true), snapshots)
    }
}
#[test]
fn answers_about_images_as_a_real_agent() {
    let last = Id::from_parts(3, 1);
    let new = |_: &str| Images { ceph: FakeCeph::default(), last: last.clone(), used: false, locked: false };
    let wrong = kermanich_proto::cases::run(kermanich_proto::cases::images(), new);
    assert!(wrong.is_empty(), "{wrong:#?}");
}
