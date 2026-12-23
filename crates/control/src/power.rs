//! Switching a machine off that nobody reaches, so that others may go on with what it did.
//!
//! The only proof is that its management controller (BMC) says `Off`, twice, after the machine was heard for
//! the last time. An order that was sent, an error, a silence and "not found" prove nothing. See
//! `spec8-metal.md`.
//!
//! Prior art: Metal3 baremetal-operator `97b06117`, `pkg/provisioner/ironic/ironic.go` (`PowerOff`: an order
//! is followed by reading, and not given again while the state changes), medik8s fence-agents-remediation
//! `f8b370a2`, `internal/controller/fenceagentsremediation_controller.go` (nothing new comes to the machine
//! first, then the order, then its programs are given up), and KEP-2268 (what a person vouches for with the
//! taint `out-of-service`). Different: medik8s goes by the exit code of the agent, and we by our own reading.
use crate::{
    builtin::{Context, ceph, secret},
    db::{CopyRow, Db, NodeRow, OpKind, OpRow, Row, Tx, View, VolumeRow, WriteError},
    loss::{GRACE_MS, LOST_MS, REPLACE_MS, SILENT_MS},
    nodes::{self, MachineRow, NodeState},
    operations, people,
    upkeep::updates,
    world::sleep_ms,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use kermanich_model::{Id, Object, State, Value};
use kermanich_proto::{
    BoxFuture, Fault,
    change::{Asked, AskedFrom, Phase},
    client,
    cluster::{ClusterReply, ClusterRequest, PowerControl, PowerView},
    secrets::{self, Hidden},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

/// The step that a person signs.
pub const STEP: &str = "power-off";
const SECOND: u64 = 1_000;
const MINUTE: u64 = 60 * SECOND;
/// Between the two readings that have to say `Off`.
const TWICE: u64 = 5 * SECOND;
/// An order goes out right after it was written down, or not at all.
const FRESH: u64 = 5 * SECOND;
/// A signature is good for orders in this time.
const SIGNED: u64 = 60 * MINUTE;
const SYSTEMS: &str = "/redfish/v1/Systems";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PowerRow {
    #[serde(skip)]
    pub rev: u64,
    pub node: Id,
    /// The courier gives the login to this.
    pub id: Id,
    pub is: PowerControl,
    pub by: String,
    pub since: u64,
    /// What the controller said when it was read last. Without it, nothing is ever switched.
    pub checked: Option<Checked>,
    /// Since when it does not work, and why.
    pub wrong: Option<(u64, String)>,
    pub cut: Option<Cut>,
    /// What happens now, or why nothing does.
    pub said: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Checked {
    pub at: u64,
    pub system: String,
    /// Where an order goes.
    pub reset: String,
    /// The ID of the hardware, or nothing.
    pub hardware: String,
    /// The machine itself names the same one.
    pub same: bool,
}
/// The machine is being switched off.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cut {
    /// Only this boot. After another one nobody waits for a proof any more.
    pub boot: String,
    /// Who wanted it, in words.
    pub by: String,
    /// 0: for as long as the settings say `automatic`.
    pub until: u64,
    pub since: u64,
    pub sent: u32,
    /// The last order, written before it was sent.
    pub last: u64,
}
impl Row for PowerRow {
    const TABLE: &'static str = "power";
    fn key(&self) -> String {
        self.node.to_string()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}

/// A member of the store, as the program knows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub name: String,
    pub address: Option<std::net::IpAddr>,
}
/// How the core reaches the controllers, and what the store does not say.
pub trait Outward: Send + Sync {
    /// `pin`: only the certificate with this SHA-256. What it says about a failure has no address in it.
    fn call<'a>(
        &'a self,
        method: &'a str,
        url: &'a str,
        pin: Option<&'a str>,
        headers: Vec<(&'static str, Hidden)>,
        body: Vec<u8>,
    ) -> BoxFuture<'a, Result<(u16, Vec<u8>), String>>;
    /// SHA-256 of the certificate that is shown there. Nothing is sent.
    fn certificate<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<String, String>>;
    /// Nobody is said to be a member: then every machine could be one.
    fn members(&self) -> Vec<Member>;
    /// ID of the boot of the machine on which this program runs.
    fn boot(&self) -> String;
}

// ---- what to do, without doing it ----

/// What only this member knows.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub now: u64,
    /// Why nothing may follow from the silence of the machine.
    pub blind: Option<String>,
    pub members: Vec<Member>,
    pub own_boot: String,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    /// The machine is not lost, or nothing would come of it.
    Rest,
    Wait(String),
    /// A person has to sign. What to tell them.
    Ask(Vec<String>),
    Begin,
    /// It has begun: read, and give the order if it is due.
    Cut,
}
fn boot(v: &View, node: &Id) -> String {
    v.row::<NodeRow>(node.as_str()).map(|n| n.hello.boot).unwrap_or_default()
}
/// Programs that go on elsewhere as soon as it is certain that this machine is off. A program with a disk of
/// the machine is not among them: it has to wait for the disk in any case.
pub fn waits(v: &View, node: &Id) -> Vec<String> {
    // A local disk never leaves its machine, and for one of EBS only the word of AWS counts. An image of Ceph can
    // be used from another machine. Where taking it away is enough, nobody has to switch anything off.
    let can_move = |i: &Id| v.row::<VolumeRow>(i.as_str()).is_some_and(|r| ceph::has(&r));
    let by_power = |c: &CopyRow| c.volumes.is_empty() || ceph::frees(v, c).is_err();
    let mut out: Vec<String> = nodes::on(v, node)
        .into_iter()
        .filter(|c| {
            c.volumes.iter().all(can_move) && (c.slot.is_some() || !c.volumes.is_empty()) && by_power(c)
        })
        .filter_map(|c| {
            let o = v.object(&c.workload).filter(|o| o.state == State::Wanted)?;
            let number = c.slot.map(|s| format!(" number {}", s.number)).unwrap_or_default();
            Some(format!("{}{number} in {}", o.label(), v.path(&o.namespace)))
        })
        .collect();
    out.sort();
    out
}
/// `None`: nobody knows.
fn hosts_member(v: &View, m: &MachineRow, all: &[Member]) -> Option<bool> {
    let at = v.row::<NodeRow>(m.node.as_str()).and_then(|n| n.hello.endpoint).map(|e| e.ip());
    match all {
        [] => None,
        // One that is not where it was does not have to be a member, but nobody could tell.
        _ if at.is_none() && all.len() > 1 => None,
        _ => Some(all.iter().any(|x| x.name == m.name || (at.is_some() && x.address == at))),
    }
}
fn begun(r: &PowerRow, boot: &str, now: u64) -> bool {
    let good = |c: &Cut| c.boot == boot && if c.until == 0 { r.is.automatic } else { c.until > now };
    r.cut.as_ref().is_some_and(good)
}
/// Changes nothing.
pub fn decide(v: &View, r: &PowerRow, f: &Facts) -> Do {
    let Some(m) = v.row::<MachineRow>(r.node.as_str()) else { return Do::Rest };
    if m.state != NodeState::Lost || m.dead.is_some() {
        return Do::Rest;
    }
    let programs = waits(v, &m.node);
    if programs.is_empty() {
        return Do::Rest;
    }
    if let Some(why) = &f.blind {
        return Do::Wait(why.clone());
    }
    let boot = boot(v, &m.node);
    if boot.is_empty() {
        return Do::Wait("it has never said in which boot it is".into());
    }
    if boot == f.own_boot {
        return Do::Wait("the core that would give the order runs on it".into());
    }
    let Some(checked) = &r.checked else {
        let why = r.wrong.as_ref().map_or("it was not read yet", |w| w.1.as_str());
        return Do::Wait(format!("its controller cannot be used: {why}"));
    };
    if begun(r, &boot, f.now) {
        return Do::Cut;
    }
    let all = nodes::machines(v);
    let name = |n: &Id| all.iter().find(|m| m.node == *n).map_or_else(String::new, |m| m.name.clone());
    let busy = |x: &PowerRow| {
        let lost = |m: &MachineRow| m.node == x.node && m.state == NodeState::Lost && m.dead.is_none();
        x.node != r.node && all.iter().any(lost) && begun(x, &self::boot(v, &x.node), f.now)
    };
    if let Some(x) = v.rows::<PowerRow>("").iter().find(|x| busy(x)) {
        return Do::Wait(format!("{} is switched off first", name(&x.node)));
    }
    let member = hosts_member(v, &m, &f.members);
    // An update told it to start again, so it may only be slow. Until its time is over only a person decides.
    let restarts = updates::restarts(v, &m.node, f.now);
    if r.is.automatic && checked.same && member == Some(false) && restarts.is_none() {
        let fresh = |m: &&MachineRow| m.dead.as_ref().is_some_and(|d| d.off && f.now < d.at + REPLACE_MS);
        return match all.iter().find(fresh) {
            Some(x) => Do::Wait(format!("{} was switched off a moment ago. One in ten minutes", x.name)),
            None => Do::Begin,
        };
    }
    let mut tell = vec![format!("is switched off hard, in the boot {boot}")];
    tell.extend(restarts.map(|why| format!("{why}, and may still come back by itself")));
    tell.push(format!("go on elsewhere then: {}", programs.join(", ")));
    let others = nodes::on(v, &m.node).len().saturating_sub(programs.len());
    if others > 0 {
        tell.push(format!("{others} other copies may still work there, and stop as well"));
    }
    match member {
        Some(true) => tell.push("it also holds a member of the core".into()),
        None => tell.push("nobody can tell whether it holds a member of the core".into()),
        Some(false) => {}
    }
    if !checked.same {
        tell.push("nobody could check that this controller belongs to this machine".into());
    }
    Do::Ask(tell)
}

// ---- what a controller says ----

/// 32 digits, or nothing for the ones that makers leave in by mistake.
fn hardware(t: &str) -> Option<String> {
    let t: String = t.trim().chars().filter(|c| *c != '-').map(|c| c.to_ascii_lowercase()).collect();
    let digits: std::collections::BTreeSet<char> = t.chars().collect();
    let good = t.len() == 32 && t.chars().all(|c| c.is_ascii_hexdigit());
    (good && digits.len() > 3 && t != "03000200040005000006000700080009").then_some(t)
}
/// SMBIOS writes the first three parts with the small end first, and not every maker reads them so.
fn is_same(a: &str, b: &str) -> bool {
    let turned = |t: &str| {
        let two = |r: std::ops::Range<usize>| r.rev().map(|i| &t[i * 2..i * 2 + 2]).collect::<String>();
        two(0..4) + &two(4..6) + &two(6..8) + &t[16..]
    };
    a == b || turned(a) == b
}
/// A path on the controller itself. The login goes there, so it never leads to another host.
fn local(path: &str) -> bool {
    path.starts_with("/redfish/")
        && path.len() <= 200
        && path.bytes().all(|b| b.is_ascii_alphanumeric() || b"/._-~:%()".contains(&b))
        && !path.contains("//")
        && !path.contains("..")
}
/// Redfish `PowerState`. Another word is as good as none.
const STATES: [&str; 5] = ["On", "Off", "PoweringOn", "PoweringOff", "Paused"];
struct Now {
    system: String,
    power: &'static str,
    hardware: Option<String>,
    reset: Option<String>,
    /// It says what it can do, and `ForceOff` is not there.
    soft: bool,
}
fn read_system(system: String, body: &[u8]) -> Result<Now, String> {
    let j: serde_json::Value = serde_json::from_slice(body).map_err(|_| "its answer is no JSON")?;
    let reset = &j["Actions"]["#ComputerSystem.Reset"];
    let can = reset["ResetType@Redfish.AllowableValues"].as_array();
    let power = j["PowerState"].as_str().and_then(|p| STATES.into_iter().find(|s| *s == p));
    Ok(Now {
        system,
        power: power.unwrap_or("unknown"),
        hardware: j["UUID"].as_str().and_then(hardware),
        reset: reset["target"].as_str().filter(|t| local(t)).map(str::to_owned),
        soft: can.is_some_and(|c| !c.iter().any(|t| t == "ForceOff")),
    })
}
fn words(status: u16) -> String {
    match status {
        401 | 403 => "the controller refuses the login".into(),
        404 => "the controller does not know this system".into(),
        n => format!("the controller answers {n}"),
    }
}
/// How long after so many orders the next one is due.
fn pause(sent: u32) -> u64 {
    match sent {
        0 => 0,
        1 => MINUTE,
        2 => 2 * MINUTE,
        _ => 5 * MINUTE,
    }
}

// ---- doing it ----

pub struct Power {
    c: Context,
    out: Arc<dyn Outward>,
    /// Off and on never at the same time.
    busy: tokio::sync::Mutex<()>,
    /// When a controller was asked last.
    asked: Mutex<BTreeMap<Id, u64>>,
}
type Told<T> = Result<T, Fault>;
fn wrong(code: &str, text: impl Into<String>) -> Fault {
    Fault::new(code, text)
}
impl Power {
    pub fn new(c: Context, out: Arc<dyn Outward>) -> Arc<Power> {
        Arc::new(Power { c, out, busy: Default::default(), asked: Mutex::default() })
    }
    fn db(&self) -> &Db {
        &self.c.db
    }
    fn now(&self) -> u64 {
        self.c.db.world.now()
    }
    /// Repeats a change until nobody interferes.
    async fn change<T>(&self, who: &str, mut f: impl FnMut(&View, &mut Tx) -> Told<T>) -> Told<T> {
        loop {
            let v = self.db().view();
            let mut tx = self.db().tx(who);
            let done = f(&v, &mut tx)?;
            match self.db().commit(tx).await {
                Ok(_) => return Ok(done),
                Err(WriteError::Conflict(_)) => sleep_ms(5).await,
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// On the leader only.
    pub async fn run(&self) {
        loop {
            sleep_ms(2 * SECOND).await;
            let v = self.db().view();
            let mut calm = true;
            for r in v.rows::<PowerRow>("") {
                match self.mind(&v, &r).await {
                    Ok(rest) => calm &= rest,
                    Err(f) => eprintln!("core: nothing can be done about the power of a machine: {}", f.text),
                }
            }
            if calm {
                self.look_after(&v).await;
            }
        }
    }
    /// A controller that hangs is found before somebody needs it. One in each round.
    async fn look_after(&self, v: &View) {
        let now = self.now();
        let due = |r: &PowerRow| {
            let every = match (&r.checked, &r.wrong) {
                (None, _) => MINUTE,
                (_, Some(_)) => 10 * MINUTE,
                _ => 60 * MINUTE,
            };
            self.asked.lock().unwrap().get(&r.id).is_none_or(|a| a + every <= now)
        };
        if let Some(r) = v.rows::<PowerRow>("").iter().find(|r| due(r))
            && let Err(f) = self.check(r).await
        {
            eprintln!("core: it is not written down how a controller is: {}", f.text);
        }
    }

    /// Why nothing may follow now from the silence of this machine.
    async fn blind(&self, v: &View, m: &MachineRow) -> Option<String> {
        let now = self.now();
        if now < self.c.up_since + GRACE_MS {
            return Some("this member of the core leads since a moment".into());
        }
        let live = &self.c.nodes;
        let all = nodes::machines(v);
        let heard = |m: &MachineRow| live.last_pulse(&m.node).is_some_and(|l| l + SILENT_MS > now);
        let silent = all.iter().filter(|m| !heard(m)).count();
        if silent * 3 > all.len() {
            let n = all.len();
            return Some(format!("{silent} of {n} machines are silent, so the fault may not be theirs"));
        }
        if self.speaks(&m.node) {
            return Some("it was heard a moment ago".into());
        }
        let near: Vec<(Id, String)> = all
            .iter()
            .filter(|m| heard(m))
            .map(|m| (m.node.clone(), m.labels.get("zone").cloned().unwrap_or_default()))
            .collect();
        let zone = m.labels.get("zone").cloned().unwrap_or_default();
        match live.ask_neighbours(&near, &m.node, &zone, now).await.0 {
            Some(false) => None,
            Some(true) => Some("a neighbour sees it".into()),
            None => Some("no neighbour could be asked about it".into()),
        }
    }
    fn speaks(&self, node: &Id) -> bool {
        self.c.nodes.last_pulse(node).is_some_and(|l| l + LOST_MS > self.now())
    }

    /// One look at one machine. `true`: there is nothing to do.
    async fn mind(&self, v: &View, r: &PowerRow) -> Told<bool> {
        let mut f =
            Facts { now: self.now(), blind: None, members: self.out.members(), own_boot: self.out.boot() };
        let Some(m) = v.row::<MachineRow>(r.node.as_str()) else { return Ok(true) };
        if decide(v, r, &f) != Do::Rest {
            f.blind = self.blind(v, &m).await;
        }
        let said = match decide(v, r, &f) {
            Do::Rest => {
                if r.cut.is_some() || !r.said.is_empty() || asks(v, &r.node).is_some() {
                    self.rest(r).await?;
                }
                return Ok(true);
            }
            Do::Wait(why) => why,
            Do::Ask(tell) => {
                self.ask(r, &m, &tell).await?;
                "waits for a signature".into()
            }
            Do::Begin => {
                let by = format!("the settings of {}", r.by);
                self.change("core", |v, tx| {
                    let Some(mut r) = same_row(v, r) else { return Ok(()) };
                    r.cut = Some(cut(boot(v, &r.node), &by, 0, tx.now));
                    // Left over from a restart that took too long.
                    if let Some(op) = asks(v, &r.node) {
                        operations::finish(
                            tx,
                            op,
                            Phase::Cancelled,
                            "it is switched off without a signature",
                        );
                    }
                    tx.audit(None, "a lost machine is being switched off", about(&m.name, &r));
                    tx.put(r);
                    Ok(())
                })
                .await?;
                "it is being switched off".into()
            }
            Do::Cut => {
                let _alone = self.busy.lock().await;
                match self.cut(r, &m).await {
                    Ok(said) => said,
                    Err(why) => format!("switching it off does not work yet: {why}"),
                }
            }
        };
        self.say(r, &said).await?;
        Ok(false)
    }
    async fn say(&self, r: &PowerRow, said: &str) -> Told<()> {
        if self.db().view().row::<PowerRow>(r.node.as_str()).is_none_or(|x| x.id != r.id || x.said == said) {
            return Ok(());
        }
        self.change("core", |v, tx| {
            if let Some(x) = v.row::<PowerRow>(r.node.as_str()).filter(|x| x.id == r.id && x.said != said) {
                tx.put(PowerRow { said: said.into(), ..x });
            }
            Ok(())
        })
        .await
    }
    /// Whatever was going on is over.
    async fn rest(&self, r: &PowerRow) -> Told<()> {
        self.change("core", |v, tx| {
            if let Some(op) = asks(v, &r.node) {
                operations::finish(tx, op, Phase::Cancelled, "nobody waits for it any more");
            }
            if let Some(x) = v.row::<PowerRow>(r.node.as_str()).filter(|x| x.id == r.id) {
                tx.put(PowerRow { cut: None, said: String::new(), ..x });
            }
            Ok(())
        })
        .await
    }
    async fn ask(&self, r: &PowerRow, m: &MachineRow, tell: &[String]) -> Told<()> {
        let v = self.db().view();
        let input = |v: &View| {
            Value::map([
                ("node", m.node.as_str().into()),
                ("boot", boot(v, &m.node).into()),
                // Another controller is another question.
                ("control", r.id.as_str().into()),
            ])
        };
        if asks(&v, &m.node).is_some_and(|op| op.input == input(&v)) {
            return Ok(());
        }
        self.change("core", |v, tx| {
            if let Some(old) = asks(v, &m.node) {
                operations::finish(tx, old, Phase::Cancelled, "there is a newer question");
            }
            let asked = Asked { by: "core".into(), from: AskedFrom::Person, reason: String::new() };
            let what = tell.join(". ");
            let op = operations::about_nobody(tx, STEP, ("Machine", &m.name), &what, input(v), asked);
            tx.audit(None, STEP, Value::map([("node", m.name.as_str().into()), ("operation", op.into())]));
            Ok(())
        })
        .await
    }

    /// Reads, and gives the order if it is due. What it says is for people.
    async fn cut(&self, r: &PowerRow, m: &MachineRow) -> Result<String, String> {
        let begun = r.cut.as_ref().ok_or("it was taken back")?;
        let now = self.now();
        // Often at first, and later only from time to time.
        let every = if now < begun.last.max(begun.since) + MINUTE { 0 } else { 30 * SECOND };
        if self.asked.lock().unwrap().get(&r.id).is_some_and(|a| a + every > now) {
            return Ok(r.said.clone());
        }
        let first = self.read_known(r).await?;
        if first.power == "Off" {
            sleep_ms(TWICE).await;
            return match self.read_known(r).await?.power {
                "Off" => self.declare(r).await.map(|()| String::new()),
                other => Err(format!("the controller said Off and then {other}")),
            };
        }
        let sent = begun.sent;
        if first.power == "PoweringOff" || (sent > 0 && now < begun.last + pause(sent)) {
            return Ok(format!("{sent} orders were sent, and the controller says {}", first.power));
        }
        let reset = first.reset.ok_or("the controller does not say where the order goes")?;
        // Written first, by one that still leads: a member that was cut off cannot write, so it orders nothing.
        let wrote = self.change("core", |v, tx| {
            let gone = || wrong("NotNow", "the machine is not lost any more");
            let mut x = same_row(v, r).ok_or_else(gone)?;
            let mut m = still_lost(v, &x).ok_or_else(gone)?;
            tx.expect(&mut m);
            let c = x.cut.as_mut().ok_or_else(gone)?;
            (c.sent, c.last) = (c.sent + 1, tx.now);
            tx.audit(None, "the order to switch a machine off", about(&m.name, &x));
            tx.put(x);
            Ok(tx.now)
        });
        let at = wrote.await.map_err(|f| f.text)?;
        // This member may have been frozen in between, and another one leads.
        if self.now() > at + FRESH || self.speaks(&m.node) {
            return Err("the order came too late and was not sent".into());
        }
        let answer = self.reset(r, &reset, "ForceOff").await;
        // Whatever it was: only what is read afterwards counts.
        Ok(match answer {
            Ok(()) => format!("{} orders were sent, the last one was taken", sent + 1),
            Err(why) => format!("{} orders were sent, and {why}", sent + 1),
        })
    }
    /// The proof is there. The same as `confirm-dead`, but the machine may come back.
    async fn declare(&self, r: &PowerRow) -> Result<(), String> {
        let done = self.change("core", |v, tx| {
            let gone = || wrong("NotNow", "the machine is not lost any more");
            let x = same_row(v, r).ok_or_else(gone)?;
            let m = still_lost(v, &x).ok_or_else(gone)?;
            if self.speaks(&m.node) {
                return Err(gone());
            }
            let c = x.cut.clone().ok_or_else(gone)?;
            let reason = format!("its controller said twice that it is off. Wanted by {}", c.by);
            tx.audit(None, "a machine is switched off", about(&m.name, &x));
            nodes::is_off(v, tx, m, &c.boot, "core", &reason, true);
            tx.put(PowerRow { cut: None, said: String::new(), ..x });
            Ok(())
        });
        done.await.map_err(|f| f.text)
    }

    // ---- the controller ----

    async fn login(&self, r: &PowerRow) -> Result<Hidden, String> {
        let mut tries = 0;
        let all = loop {
            let v = self.db().view();
            let (_, what) = login_of(&v, r)?;
            let q = secrets::Request::Use { what, for_object: r.id.clone() };
            match self.c.courier.ask(q).await {
                Ok(secrets::Reply::Values(l)) => break l,
                // Right after the settings the courier may not know yet that this is allowed.
                Err(_) if tries < 5 => tries += 1,
                Err(f) => return Err(format!("the login cannot be read ({})", f.code)),
                Ok(_) => return Err("the login cannot be read".into()),
            }
            sleep_ms(500).await;
        };
        let get = |k: &str| all.iter().find(|x| x.0 == k).map(|x| x.1.reveal().trim_ascii());
        let (Some(user), Some(password)) = (get("username"), get("password")) else {
            return Err("the secret needs the keys `username` and `password`".into());
        };
        let both = zeroize::Zeroizing::new([user, b":", password].concat());
        Ok(Hidden::new(format!("Basic {}", STANDARD.encode(&*both)).into_bytes()))
    }
    async fn call(
        &self,
        method: &str,
        r: &PowerRow,
        path: &str,
        body: Vec<u8>,
    ) -> Result<(u16, Vec<u8>), String> {
        let url = format!("{}{path}", r.is.address);
        let text = |t: &str| Hidden::new(t.as_bytes().to_vec());
        let mut headers = vec![("authorization", self.login(r).await?), ("accept", text("application/json"))];
        headers.push(("odata-version", text("4.0")));
        if !body.is_empty() {
            headers.push(("content-type", text("application/json")));
        }
        self.asked.lock().unwrap().insert(r.id.clone(), self.now());
        let done = self.out.call(method, &url, r.is.certificate.as_deref(), headers, body).await;
        done.map_err(|e| format!("the controller: {e}"))
    }
    async fn get(&self, r: &PowerRow, path: &str) -> Result<Vec<u8>, String> {
        match self.call("GET", r, path, vec![]).await? {
            (200, body) => Ok(body),
            (n, _) => Err(words(n)),
        }
    }
    async fn read(&self, r: &PowerRow) -> Result<Now, String> {
        let known = r.checked.as_ref().map(|c| c.system.clone());
        let system = match known.or_else(|| Some(r.is.system.clone()).filter(|s| !s.is_empty())) {
            Some(s) => s,
            None => {
                let body = self.get(r, SYSTEMS).await?;
                let j: serde_json::Value =
                    serde_json::from_slice(&body).map_err(|_| "its answer is no JSON")?;
                let all = j["Members"].as_array().map(Vec::as_slice).unwrap_or_default();
                let paths = all.iter().filter_map(|m| m["@odata.id"].as_str()).filter(|p| local(p));
                let paths: Vec<&str> = paths.take(9).collect();
                match paths[..] {
                    [one] if all.len() == 1 => one.to_owned(),
                    [] => return Err("the controller names no system".into()),
                    _ => {
                        return Err(format!(
                            "the controller has several systems, so name one: {}",
                            paths.join(", ")
                        ));
                    }
                }
            }
        };
        let body = self.get(r, &system).await?;
        read_system(system, &body)
    }
    /// Refuses when it is another machine than the one that was checked.
    async fn read_known(&self, r: &PowerRow) -> Result<Now, String> {
        let n = self.read(r).await?;
        match &r.checked {
            Some(c) if c.hardware == n.hardware.clone().unwrap_or_default() => Ok(n),
            _ => Err("the controller answers for another machine than before".into()),
        }
    }
    async fn reset(&self, r: &PowerRow, path: &str, what: &str) -> Result<(), String> {
        let body = serde_json::json!({ "ResetType": what }).to_string().into_bytes();
        match self.call("POST", r, path, body).await? {
            (200..=299, _) => Ok(()),
            (n, _) => Err(words(n)),
        }
    }
    /// Reads, compares, and writes down what it found. Gives the word for the power.
    async fn check(&self, r: &PowerRow) -> Told<String> {
        // Also when nothing can be asked, so that it is not tried in every round.
        self.asked.lock().unwrap().insert(r.id.clone(), self.now());
        let found = self.read(r).await;
        // With a certificate that nobody knows, a person needs to see which one it is.
        let mut hint = String::new();
        if let Err(e) = &found
            && e.contains("no safe connection")
            && let Ok(seen) = self.out.certificate(&r.is.address).await
            && r.is.certificate.as_ref() != Some(&seen)
        {
            hint = format!(
                ". It shows a certificate with the SHA-256 {seen}. If the controller itself shows the same: --certificate {seen}"
            );
        }
        self.change("core", |v, tx| {
            let Some(x) = v.row::<PowerRow>(r.node.as_str()).filter(|x| x.id == r.id) else {
                return Err(wrong("NotNow", "the settings have just changed"));
            };
            let since = |t: &str| Some((x.wrong.as_ref().map_or(tx.now, |w| w.0), t.to_owned()));
            let (new, power) = match &found {
                Err(e) => (PowerRow { wrong: since(&format!("{e}{hint}")), ..x.clone() }, String::new()),
                Ok(n) => match belongs(v, &x, n) {
                    // It never switches anything as long as this holds.
                    Err(why) => (PowerRow { wrong: since(&why), checked: None, ..x.clone() }, n.power.into()),
                    Ok(same) => {
                        let checked = Some(Checked {
                            at: tx.now,
                            system: n.system.clone(),
                            reset: n.reset.clone().unwrap_or_default(),
                            hardware: n.hardware.clone().unwrap_or_default(),
                            same,
                        });
                        (PowerRow { wrong: None, checked, ..x.clone() }, n.power.to_owned())
                    }
                },
            };
            if new != x {
                tx.put(new);
            }
            Ok(power)
        })
        .await
    }

    // ---- what people ask for ----

    pub async fn answer(&self, who: &str, q: &ClusterRequest) -> Option<Told<ClusterReply>> {
        let mut power = None;
        let done = match q {
            ClusterRequest::Power => Ok(()),
            ClusterRequest::SetPower { name, to } => self.set(who, q, name, to.as_deref()).await,
            ClusterRequest::CheckPower { name } => match self.one(name) {
                Err(f) => Err(f),
                Ok(r) => self.check(&r).await.map(|p| power = Some((name.clone(), p))),
            },
            ClusterRequest::SwitchOn { name, reason } => self.switch_on(who, q, name, reason).await,
            _ => return None,
        };
        Some(done.map(|()| {
            let mut all = list(&self.db().view());
            if let Some((name, p)) = power {
                all.iter_mut().filter(|x| x.name == name).for_each(|x| x.power.clone_from(&p));
            }
            ClusterReply::Power(all)
        }))
    }
    fn one(&self, name: &str) -> Told<PowerRow> {
        let v = self.db().view();
        let m = nodes::named(&v, name)?;
        v.row::<PowerRow>(m.node.as_str()).ok_or_else(|| {
            wrong("NoPowerControl", format!("nobody has said how {name} is switched"))
                .fix("kermanich node power set")
        })
    }
    async fn set(&self, who: &str, q: &ClusterRequest, name: &str, to: Option<&PowerControl>) -> Told<()> {
        let to = to.map(good).transpose()?;
        let id = self.db().world.id();
        self.change(who, |v, tx| {
            // Again here, so that a right that was just taken away is not used.
            people::check(v, who, &client::Request::Cluster(q.clone()))?;
            if v.format() < 2 {
                return Err(wrong("UpgradeNotFinished", "older cores do not know how to switch machines")
                    .fix("kermanich upgrade finish"));
            }
            let m = nodes::named(v, name)?;
            let old = v.row::<PowerRow>(m.node.as_str());
            let what = to.as_ref().map_or("none".into(), |p| p.address.clone());
            let auto = to.as_ref().is_some_and(|p| p.automatic);
            let detail = [("node", name.into()), ("controller", what.into()), ("automatic", auto.into())];
            tx.audit(None, "power control", Value::map(detail));
            if let Some(op) = asks(v, &m.node) {
                operations::finish(tx, op, Phase::Cancelled, "the settings have changed");
            }
            let Some(is) = to.clone() else {
                old.into_iter().for_each(|o| tx.drop_row(o));
                return Ok(());
            };
            for x in v.rows::<PowerRow>("").iter().filter(|x| x.node != m.node) {
                let both = x.is.system.is_empty() || is.system.is_empty() || x.is.system == is.system;
                if x.is.address == is.address && both {
                    let text = "another machine has the same controller, and they would be switched as one";
                    return Err(wrong("SameController", text).fix("name the system of each: --system"));
                }
            }
            let rev = old.map_or(0, |o| o.rev);
            let new = PowerRow {
                rev,
                node: m.node,
                id: id.clone(),
                is,
                by: who.into(),
                since: tx.now,
                checked: None,
                wrong: None,
                cut: None,
                said: String::new(),
            };
            login_object(v, &new.is)?;
            tx.put(new);
            Ok(())
        })
        .await?;
        if let Some(r) = self.one(name).ok().filter(|_| to.is_some()) {
            self.check(&r).await?;
        }
        Ok(())
    }
    /// A step of its own, and never part of switching off: whoever does it has looked at the machine.
    async fn switch_on(&self, who: &str, q: &ClusterRequest, name: &str, reason: &str) -> Told<()> {
        if reason.trim().is_empty() {
            return Err(wrong("NoReason", "switching a machine on needs a reason"));
        }
        let _alone = self.busy.lock().await;
        let r = self.one(name)?;
        let no = |why: String| wrong("NotSwitched", why);
        let n = self.read_known(&r).await.map_err(no)?;
        if n.power != "Off" {
            return Err(no(format!("the controller says that {name} is {}", n.power)));
        }
        let to = n.reset.ok_or_else(|| no("the controller does not say where the order goes".into()))?;
        self.change(who, |v, tx| {
            people::check(v, who, &client::Request::Cluster(q.clone()))?;
            let m = nodes::named(v, name)?;
            let x = same_row(v, &r).ok_or_else(|| wrong("NotNow", "the settings have just changed"))?;
            if begun(&x, &boot(v, &m.node), tx.now) && m.dead.is_none() {
                return Err(wrong("NotNow", format!("{name} is being switched off now")));
            }
            let detail = [("node", name.into()), ("reason", reason.into())];
            tx.audit(None, "a machine is switched on", Value::map(detail));
            Ok(())
        })
        .await?;
        self.reset(&r, &to, "On").await.map_err(no)
    }
}

/// The settings are still the ones that somebody looked at.
fn same_row(v: &View, r: &PowerRow) -> Option<PowerRow> {
    v.row::<PowerRow>(r.node.as_str()).filter(|x| x.id == r.id)
}
/// Lost, and in the boot that is being ended.
fn still_lost(v: &View, r: &PowerRow) -> Option<MachineRow> {
    let m = v.row::<MachineRow>(r.node.as_str())?;
    let same = r.cut.as_ref().is_some_and(|c| c.boot == boot(v, &m.node));
    (same && m.state == NodeState::Lost && m.dead.is_none()).then_some(m)
}
fn cut(boot: String, by: &str, until: u64, now: u64) -> Cut {
    Cut { boot, by: by.into(), until, since: now, sent: 0, last: 0 }
}
fn about(name: &str, r: &PowerRow) -> Value {
    let c = r.cut.as_ref();
    Value::map([
        ("node", name.into()),
        ("boot", c.map_or("", |c| c.boot.as_str()).into()),
        ("wanted by", c.map_or("", |c| c.by.as_str()).into()),
        ("orders", i64::from(c.map_or(0, |c| c.sent)).into()),
    ])
}
/// The question about this machine that waits for a signature.
fn asks(v: &View, node: &Id) -> Option<OpRow> {
    let its = |op: &OpRow| {
        op.step == STEP
            && op.object == operations::nobody()
            && matches!(op.kind, OpKind::Permit { at: None })
            && op.input.get("node").and_then(Value::as_text) == Some(node.as_str())
    };
    v.rows::<OpRow>("").into_iter().find(its)
}
/// A person has signed. The rest is done by the one that leads.
pub fn signed(v: &View, tx: &mut Tx, op: OpRow, by: &str) -> Told<String> {
    let get = |k: &str| op.input.get(k).and_then(Value::as_text).unwrap_or_default().to_owned();
    let row = v.row::<PowerRow>(&get("node")).filter(|r| r.id.as_str() == get("control"));
    let lost =
        |m: &MachineRow| m.state == NodeState::Lost && m.dead.is_none() && boot(v, &m.node) == get("boot");
    let m = v.row::<MachineRow>(&get("node")).filter(lost);
    let (Some(mut r), Some(m)) = (row, m) else {
        return Err(wrong("NotNow", "the machine is not lost any more, or has started again"));
    };
    r.cut = Some(cut(get("boot"), &format!("the signature of {by}"), tx.now + SIGNED, tx.now));
    tx.audit(None, "a lost machine is being switched off", about(&m.name, &r));
    tx.put(r);
    operations::finish(tx, op, Phase::Done, "signed");
    Ok(format!("{} is being switched off: kermanich node power list", m.name))
}
/// Whether this is the controller of this machine. `false`: nobody can tell.
fn belongs(v: &View, r: &PowerRow, n: &Now) -> Result<bool, String> {
    let m = v.row::<MachineRow>(r.node.as_str()).ok_or("the machine has been removed")?;
    if n.soft {
        return Err("the controller cannot switch the machine off hard (ForceOff)".into());
    }
    if n.reset.is_none() {
        return Err("the controller does not say where the order goes".into());
    }
    if m.state == NodeState::Ready && n.power == "Off" {
        return Err(format!(
            "the controller says that the machine is off, and {} runs: it belongs to another machine",
            m.name
        ));
    }
    let Some(there) = &n.hardware else { return Ok(false) };
    let twice = |x: &&PowerRow| x.node != r.node && x.checked.as_ref().is_some_and(|c| c.hardware == *there);
    if v.rows::<PowerRow>("").iter().find(twice).is_some() {
        return Err("this is the hardware that already belongs to another machine here".into());
    }
    let own = v.row::<NodeRow>(m.node.as_str()).and_then(|h| hardware(&h.hello.hardware));
    match own {
        None => Ok(false),
        Some(own) if is_same(&own, there) => Ok(true),
        Some(_) => Err(format!(
            "the controller belongs to another machine than {}: its hardware ID is another one",
            m.name
        )),
    }
}
/// The settings, with everything written in one way.
fn good(p: &PowerControl) -> Told<PowerControl> {
    let bad = |t: &str| Err(wrong("BadPowerControl", t));
    let mut p = p.clone();
    p.address = p.address.trim_end_matches('/').to_ascii_lowercase();
    let host = p.address.strip_prefix("https://").unwrap_or_default();
    if host.is_empty() || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b)) {
        return bad(
            "the address is written as https://10.0.0.21. It is never plain, because a login goes there",
        );
    }
    p.system = p.system.trim_end_matches('/').into();
    if !p.system.is_empty() && !(local(&p.system) && p.system.starts_with(SYSTEMS)) {
        return bad("the system is a path such as /redfish/v1/Systems/1");
    }
    if let Some(c) = &mut p.certificate {
        *c = c.chars().filter(|c| *c != ':').map(|c| c.to_ascii_lowercase()).collect();
        if c.len() != 64 || !c.chars().all(|c| c.is_ascii_hexdigit()) {
            return bad("the certificate is named by its SHA-256, 64 digits");
        }
    }
    Ok(p)
}
fn login_object(v: &View, p: &PowerControl) -> Told<Object> {
    let (namespace, label) = &p.secret;
    let s = v.namespace_at(namespace).and_then(|n| v.named(&n.id, label));
    let s = s.filter(|_| label.starts_with("Secret/")).ok_or_else(|| {
        wrong("NotFound", format!("there is no {label} in {namespace}")).fix(
            "declare a `Secret` with `import` and the keys `username` and `password`, and give it a value",
        )
    })?;
    // Only what a person brings can be a login of such a controller.
    let keys = s.spec.get("source.import.keys").and_then(Value::as_list).unwrap_or_default();
    match ["username", "password"].iter().all(|w| keys.iter().any(|k| k.as_text() == Some(w))) {
        true => Ok(s),
        false => Err(wrong(
            "WrongSecret",
            format!("{label} needs `import` with the keys `username` and `password`"),
        )),
    }
}
fn login_of(v: &View, r: &PowerRow) -> Result<(Id, secrets::VersionRef), String> {
    let s = login_object(v, &r.is).map_err(|f| f.text)?;
    match crate::courier::version(&s) {
        0 => Err(format!("{} has no value yet: kermanich secret set", s.label())),
        n => Ok((r.id.clone(), secret::what(&s, n))),
    }
}
/// Who may use which login, for the courier.
pub fn uses(v: &View) -> Vec<(Id, secrets::VersionRef)> {
    v.rows::<PowerRow>("").iter().filter_map(|r| login_of(v, r).ok()).collect()
}
/// What happens with a machine that is lost, in words. Empty: nothing.
pub fn said(v: &View, node: &Id) -> String {
    v.row::<PowerRow>(node.as_str()).map(|r| r.said).unwrap_or_default()
}
pub fn list(v: &View) -> Vec<PowerView> {
    let mut all: Vec<PowerView> = nodes::machines(v)
        .into_iter()
        .map(|m| {
            let Some(r) = v.row::<PowerRow>(m.node.as_str()) else {
                return PowerView { name: m.name, ..Default::default() };
            };
            PowerView {
                name: m.name,
                by: r.by,
                since: r.since,
                checked: r.checked.as_ref().map_or(0, |c| c.at),
                same: r.checked.as_ref().is_some_and(|c| c.same),
                wrong: r.wrong.map(|w| w.1).unwrap_or_default(),
                now: r.said,
                asks: asks(v, &m.node).map(|op| op.id),
                power: String::new(),
                is: Some(r.is),
            }
        })
        .collect();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_same_hardware_in_both_ways_of_writing() {
        let own = hardware("4C4C4544-0051-3510-8052-B4C04F564431").unwrap();
        assert!(is_same(&own, &hardware("4c4c4544-0051-3510-8052-b4c04f564431").unwrap()));
        assert!(is_same(&own, &hardware("44454c4c-5100-1035-8052-b4c04f564431").unwrap()));
        assert!(!is_same(&own, &hardware("44454c4c-5100-1035-8052-b4c04f564432").unwrap()));
        for none in [
            "",
            "Not Settable",
            "00000000-0000-0000-0000-000000000000",
            "FFFFFFFF-FFFF-FFFF-FFFF-FFFFFFFFFFFF",
            "03000200-0400-0500-0006-000700080009",
            "4C4C4544-0051-3510-8052-B4C04F56443",
        ] {
            assert_eq!(hardware(none), None, "{none}");
        }
    }
    #[test]
    fn a_login_never_goes_to_another_host() {
        for bad in [
            "https://evil.example/redfish/v1",
            "//evil.example/redfish/",
            "/redfish//evil",
            "/redfish/../x",
            "/other",
            "/redfish/v1/x y",
            "/redfish/v1?x=1",
            "/redfish/v1#x",
            "",
        ] {
            assert!(!local(bad), "{bad}");
        }
        assert!(local("/redfish/v1/Systems/System.Embedded.1/Actions/ComputerSystem.Reset"));
        let body = br##"{"PowerState":"Off","Actions":{"#ComputerSystem.Reset":{"target":"https://evil.example/x"}}}"##;
        let n = read_system("/redfish/v1/Systems/1".into(), body).unwrap();
        assert!(n.reset.is_none() && n.power == "Off");
    }
    #[test]
    fn only_words_of_the_standard_count() {
        let power = |b: &str| read_system(String::new(), b.as_bytes()).map(|n| n.power);
        assert_eq!(power(r#"{"PowerState":"Off"}"#), Ok("Off"));
        for odd in
            [r#"{"PowerState":"off"}"#, r#"{"PowerState":null}"#, r#"{"PowerState":false}"#, "{}", "[]"]
        {
            assert_eq!(power(odd), Ok("unknown"), "{odd}");
        }
        assert!(power("<html>Off</html>").is_err() && power("").is_err());
    }
    #[test]
    fn settings_are_written_in_one_way() {
        let p = |address: &str, system: &str, c: Option<&str>| {
            good(&PowerControl {
                address: address.into(),
                system: system.into(),
                secret: ("/x".into(), "Secret/bmc".into()),
                certificate: c.map(str::to_owned),
                automatic: false,
            })
        };
        let x = p("https://10.0.0.21/", "/redfish/v1/Systems/1/", Some(&"AB:".repeat(32))).unwrap();
        assert_eq!((x.address.as_str(), x.system.as_str()), ("https://10.0.0.21", "/redfish/v1/Systems/1"));
        assert_eq!(x.certificate, Some("ab".repeat(32)));
        for (a, s, c) in [
            ("http://10.0.0.21", "", None),
            ("https://", "", None),
            ("https://a@b", "", None),
            ("https://a/b", "", None),
            ("https://a", "/redfish/v1/Chassis/1", None),
            ("https://a", "Systems/1", None),
            ("https://a", "", Some("abc")),
        ] {
            assert!(p(a, s, c).is_err(), "{a} {s} {c:?}");
        }
    }
}
