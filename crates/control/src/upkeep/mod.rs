//! Looks after the machines: node/spec9-care.md. The agents say facts, and here is decided what follows, for one
//! machine at a time. Without an object `Upkeep` nothing follows but alerts.
//!
//! Runs on the leader only. What it has begun stands in `UpkeepRow`, so the next leader goes on with it.
pub mod hardware;
pub mod power;
pub mod updates;

use crate::{
    alerts::Silent,
    builtin::{Context, is_workload},
    db::{CopyRow, NodeRow, Row, Tx, View},
    nodes::{Closed, Drain, MachineRow, NodeState},
    world::sleep_ms,
};
use hardware::Trouble;
use kermanich_model::{Answer, Id, Object, State, Value};
use kermanich_proto::BoxFuture;
use kermanich_proto::{
    Fault,
    care::Care,
    cluster::{ClusterReply, ClusterRequest, FaultView, Grade, HealthView},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Who closes and drains, for everybody who asks why.
pub const ME: &str = "upkeep";
const EVERY_MS: u64 = 10_000;
/// A drain ends by itself. While there is a reason for it, it is made longer in time.
const DRAIN_MS: u64 = 3_600_000;
/// A program that nobody has repaired for a day must not hold up everything else for ever.
const FORGOTTEN_MS: u64 = 86_400_000;
/// A member of the store that has not answered for so long.
const SILENT_MS: u64 = 30_000;

/// What was done to a machine, and why. Kept apart from its `MachineRow`, which people change too.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpkeepRow {
    #[serde(skip)]
    pub rev: u64,
    pub node: Id,
    /// Troubles for which it was closed or drained here.
    #[serde(default)]
    pub closed_for: BTreeSet<String>,
    #[serde(default)]
    pub drained_for: BTreeSet<String>,
    /// A person has opened it again in spite of these. Forgotten when the trouble is gone.
    #[serde(default)]
    pub accepted: BTreeSet<String>,
    /// Updates of the system that are under way here.
    #[serde(default)]
    pub update: Option<updates::Update>,
    #[serde(default)]
    pub last: Option<updates::Last>,
}
impl Row for UpkeepRow {
    const TABLE: &'static str = "upkeep";
    fn key(&self) -> String {
        self.node.to_string()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}
impl UpkeepRow {
    pub(crate) fn of(v: &View, node: &Id) -> UpkeepRow {
        v.row(node.as_str()).unwrap_or_else(|| UpkeepRow {
            rev: 0,
            node: node.clone(),
            closed_for: BTreeSet::new(),
            drained_for: BTreeSet::new(),
            accepted: BTreeSet::new(),
            update: None,
            last: None,
        })
    }
}

/// What the owner has declared.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    /// `memory`, `disk`, `heat`
    pub close: BTreeSet<String>,
    pub drain_corrected: Option<u64>,
    /// `failing` or `worn`
    pub drain_disk: Option<String>,
    pub updates: Option<updates::Updates>,
}
pub fn settings(spec: &Value) -> Result<Settings, (String, String)> {
    let mut s = Settings::default();
    let text = |v: &Value| v.as_text().map(str::to_owned);
    if let Some(h) = spec.get("health") {
        s.close.extend(h.get("close").and_then(Value::as_list).unwrap_or_default().iter().filter_map(text));
        if let Some(d) = h.get("drain") {
            s.drain_corrected =
                d.get("correctedErrors").and_then(Value::as_int).and_then(|n| u64::try_from(n).ok());
            s.drain_disk = d.get("disk").and_then(text);
        }
    }
    s.updates = spec.get("updates").map(updates::settings).transpose()?;
    Ok(s)
}
/// `None`: nobody has declared anything. One that cannot be read declares nothing either.
fn declared(v: &View) -> Option<Settings> {
    let o = v.of_kind("Upkeep").into_iter().find(|o| o.state == State::Wanted)?;
    settings(&o.spec).ok()
}

/// A member of the store, as the one that leads sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    /// The same as that of its machine.
    pub name: String,
    pub votes: bool,
    pub leads: bool,
    pub silent_ms: u64,
}
/// The members. Tests have their own.
pub trait Crew: Send + Sync {
    /// Empty: this core has no replicated store.
    fn members(&self) -> Vec<Member>;
    /// This one leads no more after it, if another one can.
    fn hand_over(&self) -> BoxFuture<'_, ()>;
}

/// What the machines say now, by their ID. One that is not connected is not in it.
fn facts(c: &Context) -> BTreeMap<Id, (Option<Box<Care>>, u64)> {
    c.nodes.each(|id, l| (id.clone(), (l.pulse.care.clone(), l.pulse.clock))).into_iter().collect()
}

/// Why nothing should be begun on `m` now. Empty: all is calm. `own`: something is wrong with it already, so
/// programs that suffer from that do not count.
fn uneasy(c: &Context, v: &View, members: &[Member], m: &MachineRow, own: bool) -> Vec<String> {
    let now = c.db.world.now();
    let mut why: Vec<String> = m.battery.iter().map(|b| format!("it {b}")).collect();
    let facts = facts(c);
    let others: Vec<MachineRow> = v.rows::<MachineRow>("").into_iter().filter(|o| o.node != m.node).collect();
    for o in &others {
        if o.blocked.is_some() || o.state != NodeState::Ready || o.locked.is_some() {
            why.push(format!(
                "the machine {} is {}",
                o.name,
                if o.blocked.is_some() { "blocked" } else { o.word() }
            ));
        } else if let Some(b) = &o.battery {
            why.push(format!("the machine {} {b}", o.name));
        } else if o.draining(now) {
            why.push(format!("the machine {} is drained", o.name));
        } else if let Some((Some(care), clock)) = facts.get(&o.node) {
            let accepted = UpkeepRow::of(v, &o.node).accepted;
            let bad = hardware::troubles(care, *clock)
                .into_iter()
                .find(|t| t.grade == Grade::Serious && !accepted.contains(&t.name));
            why.extend(bad.map(|t| format!("the machine {} has trouble of its own: {}", o.name, t.text)));
        }
    }
    for x in members.iter().filter(|x| x.silent_ms >= SILENT_MS && x.name != m.name) {
        why.push(format!("the core on {} does not answer", x.name));
    }
    why.extend(votes(members, &m.name));
    let programs: BTreeSet<String> =
        v.rows::<NodeRow>("").into_iter().map(|n| n.hello.program.name).collect();
    if programs.len() > 1 {
        why.push("a release of kermanich is not on every machine yet".into());
    }
    let copies = v.rows::<CopyRow>("");
    let mut not_ready: Vec<String> = v
        .objects()
        .filter(|o| o.state == State::Wanted && is_workload(&o.kind) && o.owner.is_none())
        .filter(|o| {
            let c = o.condition("Ready");
            c.is_some_and(|c| {
                c.answer != Answer::Yes && c.since + FORGOTTEN_MS > now && c.reason != "Waiting"
            })
        })
        .filter(|o| !own || !copies.iter().any(|c| c.workload == o.id && c.node == m.node && !c.ready))
        .map(|o| place(v, &o))
        .collect();
    not_ready.sort();
    if let Some(first) = not_ready.first() {
        why.push(match not_ready.len() {
            1 => format!("{first} is not ready"),
            n => format!("{first} and {} others are not ready", n - 1),
        });
    }
    why
}
/// Why the store could not write any more without this machine. `None`: it could, or none of its members is there.
fn votes(members: &[Member], name: &str) -> Option<String> {
    let all: Vec<&Member> = members.iter().filter(|x| x.votes).collect();
    all.iter().find(|x| x.name == name)?;
    let left = all.iter().filter(|x| x.name != name && x.silent_ms < SILENT_MS).count();
    let all = all.len();
    (left * 2 <= all).then(|| {
        format!(
            "without {name} only {left} of {all} members of the store would be left, and that is no majority"
        )
    })
}
fn place(v: &View, o: &Object) -> String {
    format!("{}/{}", v.path(&o.namespace).trim_end_matches('/'), o.label())
}

pub struct Upkeep {
    c: Context,
    crew: Arc<dyn Crew>,
}
impl Upkeep {
    pub fn new(c: Context, crew: Arc<dyn Crew>) -> Arc<Upkeep> {
        Arc::new(Upkeep { c, crew })
    }
    /// Ends only when it is dropped, with the term of the one that leads.
    pub async fn run(&self) {
        tokio::join!(self.watch_machines(), self.watch_power());
    }
    async fn watch_machines(&self) {
        loop {
            sleep_ms(EVERY_MS).await;
            let v = self.c.db.view();
            // A core of the release before would lead without knowing of it.
            if v.format() < 2 || crate::backup::held(&v).is_some() {
                continue;
            }
            let mut tx = self.c.db.tx(ME);
            self.hardware(&v, &mut tx);
            if !tx.is_empty() {
                // Whoever was faster changed one of them, and the next look sees it.
                let _ = self.c.db.commit(tx).await;
                continue;
            }
            let mut tx = self.c.db.tx(ME);
            let hand_over = self.updates(&v, &mut tx);
            if !tx.is_empty() {
                let _ = self.c.db.commit(tx).await;
            }
            if hand_over {
                self.crew.hand_over().await;
            }
        }
    }

    /// What follows from broken hardware.
    fn hardware(&self, v: &View, tx: &mut Tx) {
        let (now, s) = (self.c.db.world.now(), declared(v).unwrap_or_default());
        let facts = facts(&self.c);
        let machines = v.rows::<MachineRow>("");
        for r in v.rows::<UpkeepRow>("").into_iter().filter(|r| !machines.iter().any(|m| m.node == r.node)) {
            tx.drop_row(r);
        }
        let mut busy = false;
        for m in machines {
            // A machine that says nothing has not said that it is well, nor that it is not.
            let Some((Some(care), clock)) = facts.get(&m.node) else { continue };
            let all = hardware::troubles(care, *clock);
            let old = UpkeepRow::of(v, &m.node);
            let (mut r, mut m) = (old.clone(), m);
            let mine = |by: &str| by == ME;
            // A person has decided otherwise.
            if !m.closed.as_ref().is_some_and(|c| mine(&c.by)) && !r.closed_for.is_empty() {
                let gone = std::mem::take(&mut r.closed_for);
                if m.closed.is_none() {
                    r.accepted.extend(gone);
                    r.accepted.extend(all.iter().filter(|t| t.closes(&s)).map(|t| t.name.clone()));
                }
            }
            let drain_mine = m.drain.as_ref().is_some_and(|d| mine(&d.by));
            if !drain_mine && !r.drained_for.is_empty() {
                let gone = std::mem::take(&mut r.drained_for);
                if m.drain.is_none() {
                    r.accepted.extend(gone.iter().map(|n| format!("{n}/drain")));
                }
            }
            // What is known to be over needs no word of a person any more.
            r.accepted.retain(|a| {
                let n = a.trim_end_matches("/drain");
                all.iter().any(|t| t.name == n || t.hides(n))
            });

            let closes: Vec<&Trouble> =
                all.iter().filter(|t| t.closes(&s) && !r.accepted.contains(&t.name)).collect();
            if !closes.is_empty() && m.closed.as_ref().is_none_or(|c| mine(&c.by)) {
                let names: BTreeSet<String> = closes.iter().map(|t| t.name.clone()).collect();
                if m.closed.is_none() || !names.is_subset(&r.closed_for) {
                    let reason = closes.iter().map(|t| t.text.as_str()).collect::<Vec<_>>().join(", ");
                    let detail = [("node", m.name.as_str().into()), ("reason", reason.as_str().into())];
                    tx.audit(None, "node closed", Value::map(detail));
                    m.closed = Some(Closed { reason, by: ME.into(), at: now });
                    r.closed_for.extend(names);
                }
            }

            let drains: Vec<&Trouble> = all
                .iter()
                .filter(|t| t.drains(&s, care) && !r.accepted.contains(&format!("{}/drain", t.name)))
                .collect();
            if let Some(d) = m.drain.as_mut().filter(|d| mine(&d.by) && !r.drained_for.is_empty()) {
                // It has begun, so it goes on, also when others get into trouble meanwhile. What cannot be read now
                // is not repaired.
                let unknown = all.iter().any(|t| r.drained_for.iter().any(|n| t.hides(n)));
                if (!drains.is_empty() || unknown) && d.until < now + DRAIN_MS / 2 {
                    d.until = now + DRAIN_MS;
                }
                busy = true;
            } else if let Some(t) = drains.first()
                && m.state == NodeState::Ready
                && m.drain.as_ref().is_none_or(|d| d.until <= now)
                && !busy
                && uneasy(&self.c, v, &self.crew.members(), &m, true).is_empty()
            {
                let reason = t.text.clone();
                let detail = [("node", m.name.as_str().into()), ("reason", reason.as_str().into())];
                tx.audit(None, "drain", Value::map(detail));
                m.drain = Some(Drain { reason, by: ME.into(), until: now + DRAIN_MS });
                r.drained_for = drains.iter().map(|t| t.name.clone()).collect();
                busy = true;
            }
            let before = v.row::<MachineRow>(m.node.as_str());
            if before.as_ref() != Some(&m) {
                tx.put(m);
            }
            if r != old {
                tx.put(r);
            }
        }
    }

    /// `None`: not about this.
    pub async fn answer(&self, who: &str, q: &ClusterRequest) -> Option<Result<ClusterReply, Fault>> {
        match q {
            ClusterRequest::Health => Some(Ok(ClusterReply::Health(self.health()))),
            ClusterRequest::Updates => Some(Ok(ClusterReply::Updates(Box::new(self.plan())))),
            ClusterRequest::StartUpdates => {
                Some(self.steer(who, None).await.map(|()| ClusterReply::Updates(Box::new(self.plan()))))
            }
            ClusterRequest::StopUpdates { reason } => Some(
                self.steer(who, Some(reason)).await.map(|()| ClusterReply::Updates(Box::new(self.plan()))),
            ),
            _ => None,
        }
    }
    fn health(&self) -> Vec<HealthView> {
        let facts = facts(&self.c);
        let mut out: Vec<HealthView> = vec![];
        for m in self.c.db.view().rows::<MachineRow>("") {
            let (care, clock) = facts.get(&m.node).cloned().unwrap_or_default();
            let all = care.as_ref().map(|c| hardware::troubles(c, clock)).unwrap_or_default();
            let faults =
                all.into_iter().map(|t| FaultView { name: t.name, grade: t.grade, text: t.text }).collect();
            out.push(HealthView { name: m.name, care, faults });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }
}
/// Members that have not answered for a while, for alerts.
pub fn silent(all: &[Member]) -> Vec<Silent> {
    all.iter().filter(|m| m.silent_ms > SILENT_MS).map(|m| (m.name.clone(), m.silent_ms)).collect()
}
