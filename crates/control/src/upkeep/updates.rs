//! Updates of the system, one machine after the other: node/spec9-care.md, part 2.
//!
//! Prior art: kured `84d4f136eb0d` (`cmd/kured/main.go`: a window, one lock, what blocks), Flatcar's update operator
//! `09311b826403` (`pkg/operator/operator.go`: agents ask, one place decides) and locksmith `6ea5e7c73bb8`
//! (`README.md`: windows that begin on a day). Different: after a machine is back it is watched before the next one
//! begins, one that does not come back stops all, and the members of the store are counted.
use super::{DRAIN_MS, ME, Upkeep, UpkeepRow, facts, hardware, uneasy};
use crate::{
    db::{Row, Tx, View, VolumeRow},
    nodes::{self, Drain, MachineRow, NodeState},
};
use kermanich_model::{Id, Value, units};
use kermanich_proto::{
    Fault,
    care::{Care, CareOrder, LOOKED_AFTER, Measured, Package, WorkState},
    cluster::{DueView, Grade, UpdatesView},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MINUTE: u64 = 60_000;
const DAY: u64 = 1440 * MINUTE;
const FETCH_MS: u64 = 30 * MINUTE;
const EMPTY_MS: u64 = 30 * MINUTE;
const INSTALL_MS: u64 = 60 * MINUTE;
const BACK_MS: u64 = 15 * MINUTE;
/// Programs that come back to a machine need their time, and then the watch begins.
const SETTLE_MS: u64 = 15 * MINUTE;
/// A machine that was skipped is tried again after this, or when a person starts it.
const SKIPPED_MS: u64 = 12 * 60 * MINUTE;
/// Lists of packages that are older say little.
const OLD_LISTS_MS: u64 = 3 * DAY;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    /// The packages are fetched while everything still runs there.
    Fetch,
    Drain,
    Install,
    Reboot,
    Watch,
}
impl Step {
    fn word(self) -> &'static str {
        match self {
            Step::Fetch => "fetches the packages",
            Step::Drain => "is emptied",
            Step::Install => "installs",
            Step::Reboot => "starts again",
            Step::Watch => "is watched",
        }
    }
}
/// The machine on which something is done now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Update {
    pub id: String,
    pub step: Step,
    /// Of this step.
    pub since: u64,
    pub packages: Vec<Package>,
    /// Why a reboot was due before anything was installed.
    pub reboot: Vec<String>,
    /// The boot in which it began.
    pub boot: String,
    /// During the watch: since when all is calm.
    #[serde(default)]
    pub calm: Option<u64>,
}
/// How the last one ended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Last {
    pub at: u64,
    /// Why nothing came of it.
    pub skipped: Option<String>,
    /// Reasons for a reboot that a reboot did not end. They are no reason for another one.
    #[serde(default)]
    pub stays: Vec<String>,
}
/// About all machines together.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RunRow {
    #[serde(skip)]
    pub rev: u64,
    /// Nothing begins until a person says so: when, who or which machine, and why.
    pub stopped: Option<Stopped>,
    /// A person wants it now, without waiting for the window.
    pub started: Option<u64>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stopped {
    pub at: u64,
    pub why: String,
    /// `None`: no fault, a person wants it so.
    pub machine: Option<String>,
}
impl Row for RunRow {
    const TABLE: &'static str = "upkeep_run";
    fn key(&self) -> String {
        "updates".into()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}
impl RunRow {
    pub fn of(v: &View) -> RunRow {
        v.row("updates").unwrap_or_default()
    }
}

/// What the owner has declared.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Updates {
    /// `None`: only when a person starts them.
    pub window: Option<Window>,
    pub watch: u64,
    pub except: BTreeSet<String>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    /// 0 is Monday. The day on which it begins.
    pub days: BTreeSet<i8>,
    /// Minutes of the day.
    pub from: i64,
    pub until: i64,
    pub zone: String,
}
const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
fn minutes(t: &str) -> Option<i64> {
    let (h, m) = t.split_once(':')?;
    let (h, m) = (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?);
    (t.len() == 5 && (0..24).contains(&h) && (0..60).contains(&m)).then_some(h * 60 + m)
}
pub fn settings(u: &Value) -> Result<Updates, (String, String)> {
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_text).map(str::to_owned);
    let bad = |path: &str, what: &str| (format!("spec.updates.{path}"), what.to_owned());
    let list = |v: &Value, k: &str| -> Vec<String> {
        let all = v.get(k).and_then(Value::as_list).unwrap_or_default();
        all.iter().filter_map(|t| t.as_text().map(str::to_owned)).collect()
    };
    let watch = u.get("watch").and_then(Value::as_text).map_or(Some(10 * MINUTE), units::duration);
    let watch =
        watch.filter(|w| (MINUTE..=DAY).contains(w)).ok_or_else(|| bad("watch", "is from 1m to 24h"))?;
    let window = match u.get("window") {
        None => None,
        Some(w) => {
            let at = |k: &str| {
                text(w, k)
                    .and_then(|t| minutes(&t))
                    .ok_or_else(|| bad(&format!("window.{k}"), "is a time such as 02:00"))
            };
            let zone = text(w, "zone").unwrap_or_else(|| "UTC".into());
            if jiff::tz::TimeZone::get(&zone).is_err() {
                return Err(bad("window.zone", "is no time zone such as Europe/Berlin"));
            }
            let mut days: BTreeSet<i8> = list(w, "days")
                .iter()
                .filter_map(|d| DAYS.iter().position(|x| x == d))
                .map(|d| d as i8)
                .collect();
            if days.is_empty() {
                days = (0..7).collect();
            }
            let w = Window { days, from: at("from")?, until: at("until")?, zone };
            if w.from == w.until {
                return Err(bad("window", "would never be open"));
            }
            Some(w)
        }
    };
    Ok(Updates { window, watch, except: list(u, "except").into_iter().collect() })
}
impl Window {
    pub fn open(&self, now: u64) -> bool {
        let Ok(at) = jiff::Timestamp::from_millisecond(now as i64) else { return false };
        let Ok(z) = at.in_tz(&self.zone) else { return false };
        let m = i64::from(z.hour()) * 60 + i64::from(z.minute());
        let today = z.weekday().to_monday_zero_offset();
        let on = |d: i8| self.days.contains(&d);
        match self.from < self.until {
            true => on(today) && (self.from..self.until).contains(&m),
            // It began yesterday, or begins today and goes on over midnight.
            false => (on(today) && m >= self.from) || (on((today + 6) % 7) && m < self.until),
        }
    }
    fn say(&self) -> String {
        let days: Vec<&str> = self.days.iter().map(|d| DAYS[*d as usize]).collect();
        let t = |m: i64| format!("{:02}:{:02}", m / 60, m % 60);
        let days = if days.len() == 7 { "every day".into() } else { days.join(", ") };
        format!("{days} {} to {} {}", t(self.from), t(self.until), self.zone)
    }
}

/// What is due on one machine. `None`: nobody can say.
fn due(care: Option<&Care>, r: &UpkeepRow) -> Option<(Vec<Package>, Vec<String>)> {
    let u = care?.updates.as_ref()?;
    let stays = r.last.as_ref().map(|l| l.stays.clone()).unwrap_or_default();
    let reboot = u.reboot.iter().filter(|w| !stays.contains(w)).cloned().collect();
    Some((u.due.known()?.clone(), reboot))
}
/// Programs that a drain takes elsewhere. The others belong to this machine, or their disk lies there: they stop
/// in order when it goes down, and start again with it.
fn leaves(v: &View, node: &Id) -> (Vec<String>, Vec<String>) {
    let (mut go, mut stay) = (BTreeSet::new(), BTreeSet::new());
    for c in nodes::on(v, node) {
        let Some(o) = v.object(&c.workload) else { continue };
        if o.kind == "NodeService" {
            continue;
        }
        // An image of Ceph goes with its program.
        let follows = |i: &Id| v.row::<VolumeRow>(i.as_str()).is_some_and(|r| crate::builtin::ceph::has(&r));
        if c.volumes.iter().all(follows) { &mut go } else { &mut stay }.insert(super::place(v, &o));
    }
    (go.into_iter().collect(), stay.into_iter().collect())
}

impl Upkeep {
    /// Machines in the order in which they come: without a member first, and the one that leads last.
    fn order(&self, v: &View) -> Vec<MachineRow> {
        let members = self.crew.members();
        let mut all: Vec<MachineRow> = v.rows("");
        all.sort_by_key(|m| {
            let x = members.iter().find(|x| x.name == m.name);
            (x.map_or(0, |x| 1 + u8::from(x.leads)), m.name.clone())
        });
        all
    }
    /// Sends an order to a machine, if its agent knows such orders. It comes again with every look, until the
    /// machine says that it has done it.
    fn tell(&self, v: &View, node: &Id, o: CareOrder) {
        let row = v.row::<crate::db::NodeRow>(node.as_str());
        if row.is_some_and(|n| n.hello.features.iter().any(|f| f == LOOKED_AFTER)) {
            self.c.nodes.care(node, o);
        }
    }

    /// One look. `true`: another member has to lead before it can go on.
    pub(super) fn updates(&self, v: &View, tx: &mut Tx) -> bool {
        let now = self.c.db.world.now();
        let s = super::declared(v).and_then(|s| s.updates);
        let facts = facts(&self.c);
        let rows: BTreeMap<Id, UpkeepRow> =
            v.rows::<UpkeepRow>("").into_iter().map(|r| (r.node.clone(), r)).collect();
        let machines = self.order(v);
        if let Some(m) = machines.iter().find(|m| rows.get(&m.node).is_some_and(|r| r.update.is_some())) {
            let watch = s.as_ref().map_or(10 * MINUTE, |s| s.watch);
            let care = facts.get(&m.node).and_then(|f| f.0.as_deref());
            return self.go_on(v, tx, m, &rows[&m.node], care, watch);
        }
        let Some(s) = s else { return false };
        // Every machine asks for new packages once a day, not all at the same moment.
        for m in &machines {
            let offset =
                u64::from_str_radix(&Value::text(m.node.as_str()).digest()[..8], 16).unwrap_or(0) % DAY;
            let id = format!("look/{}", (now + offset) / DAY);
            let work = facts.get(&m.node).and_then(|f| f.0.as_ref()?.work.as_ref());
            if work.is_none_or(|w| w.id != id || w.state == WorkState::Runs) {
                self.tell(v, &m.node, CareOrder::Look { id });
            }
        }
        let mut run = RunRow::of(v);
        let open = s.window.as_ref().is_some_and(|w| w.open(now));
        if run.stopped.is_some() || !(open || run.started.is_some()) {
            return false;
        }
        let mut left = false;
        for m in machines.iter().filter(|m| !s.except.contains(&m.name)) {
            let r = rows.get(&m.node).cloned().unwrap_or_else(|| UpkeepRow::of(v, &m.node));
            let Some((care, _)) = facts.get(&m.node) else { continue };
            let Some((packages, reboot)) = due(care.as_deref(), &r) else { continue };
            let skipped = r.last.as_ref().is_some_and(|l| {
                l.skipped.is_some() && l.at + SKIPPED_MS > now && run.started.is_none_or(|t| t < l.at)
            });
            if (packages.is_empty() && reboot.is_empty()) || skipped {
                continue;
            }
            left = true;
            if m.open(now).is_err() || !uneasy(&self.c, v, &self.crew.members(), m, false).is_empty() {
                continue;
            }
            let id = self.c.db.world.id().to_string();
            let step = if packages.is_empty() { Step::Drain } else { Step::Fetch };
            let detail = [("node", m.name.as_str().into()), ("packages", (packages.len() as i64).into())];
            tx.audit(None, "update begins", Value::map(detail));
            if step == Step::Drain {
                self.empty(tx, m, now);
            }
            let boot = self.c.nodes.boot(&m.node).unwrap_or_default();
            let update = Update { id, step, since: now, packages, reboot, boot, calm: None };
            tx.put(UpkeepRow { update: Some(update), ..r });
            return false;
        }
        if !left && run.started.take().is_some() {
            tx.put(run);
        }
        false
    }
    fn empty(&self, tx: &mut Tx, m: &MachineRow, now: u64) {
        let d = Drain { reason: "updates of the system".into(), by: ME.into(), until: now + DRAIN_MS };
        tx.put(MachineRow { drain: Some(d), ..m.clone() });
    }

    /// The machine on which something is done now.
    fn go_on(
        &self,
        v: &View,
        tx: &mut Tx,
        m: &MachineRow,
        r: &UpkeepRow,
        care: Option<&Care>,
        watch: u64,
    ) -> bool {
        let now = self.c.db.world.now();
        let (mut r, mut m) = (r.clone(), m.clone());
        let Some(u) = r.update.clone() else { return false };
        let late = |most: u64| now > u.since + most;
        let work =
            |what: &str| care.and_then(|c| c.work.as_ref()).filter(|w| w.id == format!("{}/{what}", u.id));
        let mine = m.drain.as_ref().is_some_and(|d| d.by == ME && r.drained_for.is_empty());
        let to = |step: Step| Some(Update { step, since: now, calm: None, ..u.clone() });
        let (mut skip, mut stop, mut keep) = (None, None, false);
        match u.step {
            Step::Fetch => match work("fetch").map(|w| &w.state) {
                Some(WorkState::Done) => {
                    if uneasy(&self.c, v, &self.crew.members(), &m, false).is_empty() {
                        self.empty(tx, &m, now);
                        r.update = to(Step::Drain);
                        tx.put(r);
                        return false;
                    }
                    if late(FETCH_MS) {
                        skip = Some("something else was wrong before it could begin".to_owned());
                    }
                }
                Some(WorkState::Failed(why)) => skip = Some(format!("its packages cannot be fetched: {why}")),
                _ if late(FETCH_MS) => skip = Some("its packages were not fetched in time".into()),
                _ => self.tell(
                    v,
                    &m.node,
                    CareOrder::Fetch { id: format!("{}/fetch", u.id), packages: u.packages.clone() },
                ),
            },
            Step::Drain => {
                let (go, _) = leaves(v, &m.node);
                if !mine {
                    skip = Some("somebody has ended the drain".into());
                } else if go.is_empty() {
                    r.update = to(if u.packages.is_empty() { Step::Reboot } else { Step::Install });
                } else if late(EMPTY_MS) {
                    skip = Some(format!("these programs did not leave it in time: {}", go.join(", ")));
                }
            }
            Step::Install => match work("install").map(|w| &w.state) {
                Some(WorkState::Done) => {
                    // Asked after the installation, and not before.
                    let since = care.and_then(|c| c.updates.as_ref());
                    if let Some(new) = since.filter(|x| x.after == format!("{}/install", u.id)) {
                        let mut more = to(Step::Watch).expect("just made");
                        more.reboot = new.reboot.clone();
                        if !new.reboot.is_empty() {
                            more.step = Step::Reboot;
                        } else if mine {
                            m.drain = None;
                        }
                        r.update = Some(more);
                    } else if late(INSTALL_MS) {
                        stop = Some("it does not say whether it has to start again".to_owned());
                    }
                }
                Some(WorkState::Failed(why)) => stop = Some(format!("the updates were not installed: {why}")),
                _ if late(INSTALL_MS) => stop = Some("the updates were not installed within an hour".into()),
                _ => self.tell(
                    v,
                    &m.node,
                    CareOrder::Install { id: format!("{}/install", u.id), packages: u.packages.clone() },
                ),
            },
            Step::Reboot => {
                let boot = self.c.nodes.boot(&m.node);
                let again = boot.as_ref().is_some_and(|b| *b != u.boot);
                if again && m.state == NodeState::Ready && m.locked.is_none() {
                    if mine {
                        m.drain = None;
                    }
                    r.update = to(Step::Watch);
                } else if late(BACK_MS) {
                    let how = match m.locked.is_some() {
                        true => "its keys do not open since its reboot",
                        false => "it did not come back after its reboot",
                    };
                    (stop, keep) = (Some(how.to_owned()), true);
                } else if boot.is_some() && !again {
                    let all = self.crew.members();
                    let it = all.iter().find(|x| x.name == m.name);
                    // Looked at once more, because minutes have passed since the beginning.
                    if it.is_some() && super::votes(&all, &m.name).is_some() {
                        return false;
                    }
                    if it.is_some_and(|x| x.leads) {
                        return true;
                    }
                    self.tell(
                        v,
                        &m.node,
                        CareOrder::Reboot { id: format!("{}/reboot", u.id), boot: u.boot.clone() },
                    );
                }
            }
            Step::Watch => {
                let mut why = uneasy(&self.c, v, &self.crew.members(), &m, false);
                if m.state != NodeState::Ready || care.is_none() {
                    why.insert(0, "it is away again".into());
                } else if m.locked.is_some() {
                    why.insert(0, "its keys do not open".into());
                }
                let clock = self.c.nodes.clock(&m.node).unwrap_or_default();
                let all = care.map(|c| hardware::troubles(c, clock)).unwrap_or_default();
                let bad = all.iter().find(|t| t.grade == Grade::Serious && !r.accepted.contains(&t.name));
                why.extend(bad.map(|t| t.text.clone()));
                match (why.first(), u.calm) {
                    (None, None) => r.update = Some(Update { calm: Some(now), ..u.clone() }),
                    (None, Some(since)) if since + watch <= now => {
                        let stays = care.and_then(|c| c.updates.as_ref()).map(|x| x.reboot.clone());
                        r.last = Some(Last { at: now, skipped: None, stays: stays.unwrap_or_default() });
                        r.update = None;
                        tx.audit(None, "update ends", Value::map([("node", m.name.as_str().into())]));
                    }
                    (None, _) => {}
                    (Some(first), _) if late(watch + SETTLE_MS) => {
                        stop = Some(format!("not all is well after its update: {first}"));
                    }
                    (Some(_), Some(_)) => r.update = Some(Update { calm: None, ..u.clone() }),
                    _ => {}
                }
            }
        }
        if let Some(why) = skip {
            let detail = [("node", m.name.as_str().into()), ("reason", why.as_str().into())];
            tx.audit(None, "update skipped", Value::map(detail));
            let stays = r.last.as_ref().map(|l| l.stays.clone()).unwrap_or_default();
            r.last = Some(Last { at: now, skipped: Some(why), stays });
            r.update = None;
            if mine {
                m.drain = None;
            }
        }
        if let Some(why) = stop {
            let detail = [("node", m.name.as_str().into()), ("reason", why.as_str().into())];
            tx.audit(None, "updates stopped", Value::map(detail));
            tx.put(RunRow {
                stopped: Some(Stopped { at: now, why, machine: Some(m.name.clone()) }),
                started: None,
                ..RunRow::of(v)
            });
            r.update = None;
            // One that is away gets nothing when it comes back, until somebody has looked at it.
            if mine && !keep {
                m.drain = None;
            }
        }
        let ends = r.update.is_none() || matches!(&r.update, Some(x) if x.step == Step::Watch);
        if let Some(d) = m.drain.as_mut().filter(|d| mine && (!ends || keep) && d.until < now + DRAIN_MS / 2)
        {
            d.until = now + if keep { DAY } else { DRAIN_MS };
        }
        if v.row::<MachineRow>(m.node.as_str()).as_ref() != Some(&m) {
            tx.put(m);
        }
        if v.row::<UpkeepRow>(r.node.as_str()).as_ref() != Some(&r) {
            tx.put(r);
        }
        false
    }

    /// The plan: reads only, and says why nothing happens.
    pub(super) fn plan(&self) -> UpdatesView {
        let (v, now) = (self.c.db.view(), self.c.db.world.now());
        let s = super::declared(&v).and_then(|s| s.updates);
        let run = RunRow::of(&v);
        let members = self.crew.members();
        let facts = facts(&self.c);
        let mut machines = vec![];
        for m in self.order(&v) {
            let r = UpkeepRow::of(&v, &m.node);
            let care = facts.get(&m.node).and_then(|f| f.0.as_deref());
            let known = due(care, &r);
            let (packages, reboot) = known.clone().unwrap_or_default();
            let mut state = match &known {
                None => match care.and_then(|c| c.updates.as_ref()).map(|u| &u.due) {
                    Some(Measured::Missing(why)) => format!("unknown: {why}"),
                    _ => "unknown: it says nothing about updates".into(),
                },
                Some((p, r)) if p.is_empty() && r.is_empty() => "up to date".into(),
                _ => "due".into(),
            };
            let mut why = vec![];
            if let Some(u) = &r.update {
                state = u.step.word().into();
            } else if state == "due" {
                if s.as_ref().is_some_and(|s| s.except.contains(&m.name)) {
                    why.push("`except` names it".into());
                }
                why.extend(m.open(now).err().map(|w| format!("it {w}")));
                why.extend(uneasy(&self.c, &v, &members, &m, false));
            }
            let skipped = r.last.as_ref().and_then(|l| Some((l.at, l.skipped.clone()?)));
            let u = care.and_then(|c| c.updates.as_ref());
            machines.push(DueView {
                name: m.name.clone(),
                state,
                stops: if packages.is_empty() && reboot.is_empty() { vec![] } else { leaves(&v, &m.node).1 },
                packages,
                reboot,
                others: u.map_or(0, |u| u.others),
                asked: u.map_or(0, |u| u.at),
                alone: u.is_some_and(|u| u.alone),
                why,
                skipped,
            });
        }
        let window = s.as_ref().and_then(|s| s.window.as_ref());
        UpdatesView {
            declared: s.is_some(),
            window: window.map(Window::say),
            open: window.is_some_and(|w| w.open(now)),
            started: run.started.is_some(),
            stopped: run
                .stopped
                .map(|s| (s.at, s.machine.map_or(s.why.clone(), |m| format!("{m}: {}", s.why)))),
            machines,
        }
    }
    pub(super) async fn steer(&self, who: &str, stop: Option<&str>) -> Result<(), Fault> {
        if stop.is_some_and(|w| w.trim().is_empty()) {
            return Err(Fault::new("NoReason", "to stop the updates needs a reason"));
        }
        loop {
            let (v, mut tx) = (self.c.db.view(), self.c.db.tx(who));
            if v.format() < 2 {
                return Err(Fault::new("NotYet", "not every member knows about updates")
                    .fix("kermanich upgrade finish, when all machines have the new release"));
            }
            if stop.is_none() && super::declared(&v).and_then(|s| s.updates).is_none() {
                let text = "nobody has declared that machines may be updated";
                return Err(Fault::new("NotDeclared", text).fix("kermanich explain Upkeep.updates"));
            }
            let now = tx.now;
            let old = RunRow::of(&v);
            let what = if stop.is_some() { "updates stopped" } else { "updates started" };
            tx.audit(None, what, Value::map([("reason", stop.unwrap_or_default().into())]));
            tx.put(match stop {
                Some(why) => {
                    let s = Stopped { at: now, why: format!("{who} says: {why}"), machine: None };
                    RunRow { stopped: Some(s), started: None, ..old }
                }
                None => RunRow { stopped: None, started: Some(now), ..old },
            });
            match self.c.db.commit(tx).await {
                Ok(_) => return Ok(()),
                Err(crate::db::WriteError::Conflict(_)) => crate::world::sleep_ms(5).await,
                Err(e) => return Err(e.into()),
            }
        }
    }
}
/// The machine is away because it was told to start again, and has some time left. Nobody should take its power now.
pub fn restarts(v: &View, node: &Id, now: u64) -> Option<String> {
    let u = UpkeepRow::of(v, node).update.filter(|u| u.step == Step::Reboot)?;
    (now < u.since + BACK_MS).then(|| "it starts again for updates of the system".into())
}
/// For `alerts`: name, text, what to do, urgent.
pub fn findings(
    v: &View,
    care: &BTreeMap<String, (Option<Box<Care>>, u64)>,
) -> Vec<(String, String, String, bool)> {
    let mut out = vec![];
    if let Some(Stopped { why, machine: Some(m), .. }) = RunRow::of(v).stopped {
        // Our own words, except what apt has said.
        let why = why.split(": ").next().unwrap_or_default();
        let next = "kermanich updates, then look at the machine, then kermanich updates start".into();
        out.push(("updates:stopped".into(), format!("the updates have stopped at {m}: {why}"), next, true));
    }
    if super::declared(v).and_then(|s| s.updates).is_none() {
        return out;
    }
    for m in v.rows::<MachineRow>("") {
        let r = UpkeepRow::of(v, &m.node);
        if r.last.as_ref().is_some_and(|l| l.skipped.is_some()) {
            let text = format!("{} was not updated, and the others go on without it", m.name);
            out.push((format!("updates:{}/skipped", m.name), text, "kermanich updates".into(), false));
        }
        let Some((Some(c), clock)) = care.get(&m.name) else { continue };
        let Some(u) = &c.updates else { continue };
        if u.at + OLD_LISTS_MS < *clock && matches!(u.due, Measured::Known(_)) {
            let text = format!("{} has not reached its package servers for days", m.name);
            out.push((
                format!("updates:{}/old", m.name),
                text,
                "apt-get update on that machine".into(),
                false,
            ));
        }
        if u.alone {
            let text = format!("{} may start again by itself at any time", m.name);
            let next = "remove Unattended-Upgrade::Automatic-Reboot from /etc/apt/apt.conf.d there";
            out.push((format!("updates:{}/alone", m.name), text, next.into(), false));
        }
    }
    out
}
