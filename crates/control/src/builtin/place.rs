//! Copies as rows: the scheduler, starting, stopping and clearing.
use super::{Context, MORE_MACHINES, refused, refused_until, write};
use crate::{
    compile::{Compiled, compile},
    db::{CopyRow, NodeRow, Slot, Tx, View, VolumeRow},
    limits,
    loads::{Full, Need},
    nodes::MachineRow,
};
use kermanich_model::{Id, Object};
use kermanich_proto::engine::{Outcome, Perform};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A copy as a controller sees it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Copy {
    pub id: Id,
    pub version: String,
    pub stopping: bool,
    pub over: bool,
    pub finished: bool,
    pub ready: bool,
    pub ready_since: u64,
    pub restarts: u32,
    pub exit_code: Option<i32>,
    pub reason: String,
    pub text: String,
    pub run: Option<(Id, u32)>,
    /// Number of a copy that keeps its name.
    #[serde(default)]
    pub number: Option<u32>,
    /// Its node is being emptied, or another one has fewer copies, so it has to go elsewhere.
    #[serde(default)]
    pub away: bool,
    #[serde(default)]
    pub node: Option<Id>,
    /// The label `zone` of its node.
    #[serde(default)]
    pub zone: String,
}
impl Copy {
    pub fn all(v: &View, o: &Id, now: u64) -> Vec<Copy> {
        let of = |c: &CopyRow| {
            let m = v.row::<MachineRow>(c.node.as_str());
            let away = c.moving || m.as_ref().is_some_and(|m| m.draining(now));
            let zone = m.and_then(|m| m.labels.get("zone").cloned()).unwrap_or_default();
            Copy { away, zone, ..Copy::from(c) }
        };
        v.copies(o).iter().map(of).collect()
    }
}
impl From<&CopyRow> for Copy {
    fn from(c: &CopyRow) -> Copy {
        Copy {
            id: c.id.clone(),
            version: c.version.clone(),
            stopping: c.stop.is_some(),
            over: c.is_over(),
            finished: c.phase == Some(kermanich_proto::node::Phase::Finished),
            ready: c.serves(),
            ready_since: c.ready_since,
            restarts: c.restarts,
            exit_code: c.exit_code,
            reason: c.reason.clone(),
            text: c.text.clone(),
            run: c.run.clone(),
            number: c.slot.as_ref().map(|s| s.number),
            away: false,
            node: Some(c.node.clone()),
            zone: String::new(),
        }
    }
}
impl Copy {
    pub fn live(&self) -> bool {
        !self.over && !self.stopping
    }
    /// On a machine that nobody reaches. It may still run there.
    pub fn lost(&self) -> bool {
        self.reason == "NodeLost" && !self.over
    }
    /// Why it does not serve, in words.
    pub fn trouble(&self) -> String {
        match (self.reason.as_str(), self.text.as_str()) {
            ("", "") => "it is starting".into(),
            (r, "") => r.into(),
            ("", t) => t.into(),
            (r, t) => format!("{r}: {t}"),
        }
    }
}

/// IDs that are the same for every repeat of one call: the time of the token, then a hash.
fn copy_id(token: &str, n: usize) -> Id {
    let hash = kermanich_model::Value::text(format!("{token}/{n}")).digest();
    let random = u128::from_str_radix(&hash, 16).unwrap_or_default();
    Id::from_parts(Id::parse(token).map_or(0, |t| crate::driver::millis(&t)), random)
}

/// `None`: another copy fits, on this node or on any. `mine`: copies that could go before it.
pub(super) fn full(
    c: &Context,
    o: &Object,
    t: &Compiled,
    node: Option<&Id>,
    mine: &[Id],
    now: u64,
) -> Option<Full> {
    let v = c.db.view();
    let old = too_old(&v, &t.template);
    let need = Need { node, old: &old, ..Need::of(o, &t.template.version, t.cpu_milli, t.memory) };
    let machines = c.db.loads().full(&need, mine, now);
    let limit = limits::full(&v, &o.namespace, &limits::one_copy(t.cpu_milli, t.memory), mine, now);
    limits::both(machines, limit)
}

pub struct Start<'a> {
    pub version: &'a str,
    pub count: usize,
    pub run: Option<(Id, u32)>,
    pub env: Vec<(String, String)>,
    pub deadline_seconds: Option<u32>,
}
/// Adds rows for new copies, as many as fit. `more` writes what belongs to the same change.
pub async fn start(
    c: &Context,
    p: &Perform,
    s: Start<'_>,
    more: impl FnMut(&View, &mut Tx) -> Result<(), Outcome> + Send,
) -> Outcome {
    start_as(c, p, s, None, None, more).await
}
/// The same for one copy with a name of its own, or for one that belongs on this node.
pub async fn start_as(
    c: &Context,
    p: &Perform,
    s: Start<'_>,
    slot: Option<Slot>,
    on: Option<&Id>,
    mut more: impl FnMut(&View, &mut Tx) -> Result<(), Outcome> + Send,
) -> Outcome {
    let o = &p.subject.object;
    let _turn = c.db.placing.acquire().await;
    let from = c.db.world.below(1 << 30) as usize;
    let mut held: Vec<Id> = vec![];
    let done = write(c, |v, tx| {
        if v.copy(&copy_id(&p.token, 0)).is_some() {
            return Ok(()); // This very call has worked before.
        }
        // A capture can have begun since this step was decided.
        if let Some(why) = crate::capture::closed(v, o) {
            return Err(refused("Held", why));
        }
        if let Some(n) = slot.as_ref().map(|s| s.number)
            && v.copies(&o.id).iter().any(|c| !c.is_over() && c.slot.as_ref().is_some_and(|s| s.number == n))
        {
            return Err(refused("NumberInUse", format!("a copy with the number {n} may still run")));
        }
        let stored = v.template(&o.id, s.version);
        let t = match compile(v, o, &c.installation) {
            Ok(x) if x.template.version == s.version => x,
            // An older version, kept alive while the new one does not work.
            other => match stored.clone() {
                Some(template) => from_template(template),
                None => {
                    let why =
                        other.err().map_or_else(|| "its version has changed meanwhile".into(), |b| b.text);
                    return Err(refused("Changed", why));
                }
            },
        };
        let mut node = on.cloned();
        let mut disks: Vec<VolumeRow> = vec![];
        let own = slot.iter().flat_map(|s| &s.mounts);
        let writes =
            |id: &Id| t.writes.contains(id) || slot.iter().flat_map(|s| &s.mounts).any(|m| m.volume == *id);
        for id in t.template.volumes.iter().chain(own).map(|m| &m.volume) {
            let Some(d) = v.row::<VolumeRow>(id.as_str()) else {
                return Err(refused("VolumeMissing", "a volume it needs does not exist yet"));
            };
            if d.closed_for.is_some() {
                return Err(refused("DiskClosed", "a disk it needs is being captured"));
            }
            if d.cloud.as_ref().is_some_and(|c| c.released) {
                return Err(refused("DiskMoves", "a disk it needs is on its way to another machine"));
            }
            if node.as_ref().is_some_and(|n| *n != d.node) {
                return Err(refused("DisksApart", "the disks that it needs lie on different nodes"));
            }
            node = Some(d.node.clone());
            if writes(id) && !disks.iter().any(|x| x.volume == *id) {
                let holder = d.holder.as_ref().and_then(|h| v.copy(h)).filter(|h| !h.is_over());
                if holder.is_some() {
                    return Err(refused("VolumeInUse", "another copy still writes to its volume"));
                }
                disks.push(d);
            }
        }
        let identity = match crate::compile::identity(v, o) {
            Ok(i) => i.filter(|_| t.template.certificate || !t.template.tokens.is_empty()),
            Err(_) => return Err(refused("NoIdentity", "the Identity that it acts as does not exist")),
        };
        let count = if disks.is_empty() { s.count } else { 1 };
        let count = limits::take(v, tx, &o.namespace, &limits::one_copy(t.cpu_milli, t.memory), count)?;
        let chosen = {
            let mut loads = c.db.loads();
            let old = too_old(v, &t.template);
            let need =
                Need { node: node.as_ref(), old: &old, ..Need::of(o, s.version, t.cpu_milli, t.memory) };
            let chosen = loads.choose_many(&need, count, from, tx.now).map_err(|closed| {
                let why = Some(loads.missing(&need, tx.now)).filter(|w| !w.is_empty()).unwrap_or(closed);
                refused_until("NoRoom", format!("no room for another copy: {why}"), MORE_MACHINES)
            })?;
            loads.end(&held);
            held.clone_from(&chosen);
            loads.begin(&held);
            chosen
        };
        // The table may be a moment behind, so the room is counted again from the rows.
        let mut by_node: BTreeMap<&Id, Vec<(Id, Id)>> = BTreeMap::new();
        let mut free: BTreeMap<&Id, (u64, u64, u64)> = BTreeMap::new();
        for (n, place) in chosen.iter().enumerate() {
            let f = free.entry(place).or_insert_with(|| room(v, place));
            if f.0 < t.cpu_milli || f.1 < t.memory || f.2 == 0 {
                continue;
            }
            *f = (f.0 - t.cpu_milli, f.1 - t.memory, f.2 - 1);
            by_node.entry(place).or_default().push((o.id.clone(), copy_id(&p.token, n)));
        }
        if by_node.is_empty() {
            return Err(refused("NoRoom", "the room for another copy has just gone"));
        }
        for (place, new) in &by_node {
            tx.claim_room(v, place, new);
        }
        for (place, id) in by_node.into_iter().flat_map(|(p, l)| l.into_iter().map(move |c| (p, c.1))) {
            for d in &disks {
                tx.put(VolumeRow { holder: Some(id.clone()), ..d.clone() });
            }
            tx.add_copy(CopyRow {
                rev: 0,
                id,
                workload: o.id.clone(),
                version: s.version.into(),
                node: place.clone(),
                revision: 1,
                created: tx.now,
                stop: None,
                phase: None,
                ready: false,
                ready_since: 0,
                address: None,
                restarts: 0,
                exit_code: None,
                reason: String::new(),
                text: String::new(),
                last_output: String::new(),
                cpu_milli: t.cpu_milli,
                memory: t.memory,
                volumes: disks.iter().map(|d| d.volume.clone()).collect(),
                secrets: t.template.secrets.clone(),
                run: s.run.clone(),
                env: s.env.clone(),
                deadline_seconds: s.deadline_seconds,
                lost: false,
                slot: slot.clone(),
                identity: identity.clone(),
                audiences: t.template.tokens.iter().map(|t| t.audience.clone()).collect(),
                moving: false,
                logins: t.template.logins.iter().map(|l| l.secret.clone()).collect(),
            });
        }
        if stored.is_none() {
            tx.put_template(&o.id, s.version, &t.template);
        }
        more(v, tx)
    })
    .await;
    c.db.loads().end(&held);
    done
}
/// Nodes that would refuse the copy, because their agent does not know files on a server yet.
fn too_old(v: &View, t: &kermanich_proto::node::Assignment) -> Vec<Id> {
    if t.shared.is_empty() {
        return vec![];
    }
    let all = v.rows::<NodeRow>("").into_iter();
    all.filter(|n| !n.hello.features.iter().any(|f| f == "shared-files")).map(|n| n.hello.node).collect()
}
pub(super) fn from_template(template: kermanich_proto::node::Assignment) -> Compiled {
    let writes = template.volumes.iter().filter(|m| !m.read_only).map(|m| m.volume.clone()).collect();
    Compiled {
        cpu_milli: template.containers.iter().map(|c| c.cpu_milli).sum(),
        memory: template.containers.iter().map(|c| c.memory_bytes).sum(),
        writes,
        template,
    }
}
/// Free CPU, memory and addresses, counted from the rows.
fn room(v: &View, node: &Id) -> (u64, u64, u64) {
    let Some(n) = v.row::<NodeRow>(node.as_str()) else { return (0, 0, 0) };
    let here = v.placed(node);
    (
        n.hello.cpu_milli.saturating_sub(here.iter().map(|c| c.takes().0).sum()),
        n.hello.memory_bytes.saturating_sub(here.iter().map(|c| c.takes().1).sum()),
        u64::from(n.hello.slots).saturating_sub(here.len() as u64),
    )
}

/// Orders copies to stop. The node gets the order once nobody sends them anything any more.
pub fn stop(v: &View, tx: &mut Tx, which: &[Id], why: &str) {
    for mut c in which.iter().filter_map(|i| v.copy(i)).filter(|c| c.stop.is_none()) {
        c.stop = Some(why.into());
        tx.put(c);
    }
}
/// Forgets copies that are over, gives their disks free, and drops templates that nobody needs.
pub fn clear(v: &View, tx: &mut Tx, o: &Object, keep: &[String]) {
    let (over, rest): (Vec<CopyRow>, Vec<CopyRow>) = v.copies(&o.id).into_iter().partition(CopyRow::is_over);
    for c in over {
        for d in c.volumes.iter().filter_map(|i| v.row::<VolumeRow>(i.as_str())) {
            if d.holder.as_ref() == Some(&c.id) {
                tx.put(VolumeRow { holder: None, ..d });
            }
        }
        tx.drop_copy(c);
    }
    for t in v.templates(&o.id) {
        if !keep.contains(&t) && !rest.iter().any(|c| c.version == t) {
            tx.drop_template(&o.id, &t);
        }
    }
}
