//! Copies as rows: the scheduler, starting, stopping and clearing.
use super::{Context, refused, write};
use crate::{
    compile::{Compiled, compile},
    db::{CopyRow, NodeRow, Tx, View, VolumeRow},
};
use kermanich_model::{Id, Object};
use kermanich_proto::engine::{Outcome, Perform};
use serde::{Deserialize, Serialize};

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
        }
    }
}
impl Copy {
    pub fn live(&self) -> bool {
        !self.over && !self.stopping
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

/// What one copy needs.
pub struct Need {
    pub cpu_milli: u64,
    pub memory: u64,
    /// A disk lies on one node, and the copy has to go there.
    pub node: Option<Id>,
}
/// The scheduler: a function from needs and a table of nodes to a proposal. The commit fails if the
/// room has gone meanwhile.
pub fn choose(v: &View, need: &Need) -> Result<Id, String> {
    let nodes: Vec<NodeRow> = v.rows("");
    if nodes.is_empty() {
        return Err("no node has joined yet".into());
    }
    let copies: Vec<CopyRow> = v.rows("");
    let mut best: Option<(u64, Id)> = None;
    let mut why = String::new();
    for n in nodes {
        let h = &n.hello;
        if need.node.as_ref().is_some_and(|w| *w != h.node) {
            continue;
        }
        let here = || copies.iter().filter(|c| c.node == h.node && !c.is_over());
        let cpu: u64 = here().map(|c| c.cpu_milli).sum();
        let memory: u64 = here().map(|c| c.memory).sum();
        let free = h.memory_bytes.saturating_sub(memory);
        let missing = [
            (here().count() >= h.slots as usize, "address"),
            (cpu + need.cpu_milli > h.cpu_milli, "CPU"),
            (need.memory > free, "memory"),
        ];
        match missing.iter().find(|m| m.0) {
            Some((_, what)) => why = format!("{} has not enough free {what}", h.name),
            None if best.as_ref().is_none_or(|b| free > b.0) => best = Some((free, h.node.clone())),
            None => {}
        }
    }
    best.map(|b| b.1)
        .ok_or_else(|| if why.is_empty() { "the node with its disk is not known".into() } else { why })
}

/// IDs that are the same for every repeat of one call: the time of the token, then a hash.
fn copy_id(token: &str, n: usize) -> Id {
    let hash = kermanich_model::Value::text(format!("{token}/{n}")).digest();
    let random = u128::from_str_radix(&hash, 16).unwrap_or_default();
    Id::from_parts(Id::parse(token).map_or(0, |t| crate::driver::millis(&t)), random)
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
    mut more: impl FnMut(&View, &mut Tx) -> Result<(), Outcome> + Send,
) -> Outcome {
    let o = &p.subject.object;
    write(c, |v, tx| {
        if v.copy(&copy_id(&p.token, 0)).is_some() {
            return Ok(()); // This very call has worked before.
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
        let mut node = None;
        let mut disks: Vec<VolumeRow> = vec![];
        for id in t.template.volumes.iter().map(|m| &m.volume) {
            let Some(d) = v.row::<VolumeRow>(id.as_str()) else {
                return Err(refused("VolumeMissing", "a volume it needs does not exist yet"));
            };
            node = Some(d.node.clone());
            if t.writes.contains(id) && !disks.iter().any(|x| x.volume == *id) {
                let holder = d.holder.as_ref().and_then(|h| v.copy(h)).filter(|h| !h.is_over());
                if holder.is_some() {
                    return Err(refused("VolumeInUse", "another copy still writes to its volume"));
                }
                disks.push(d);
            }
        }
        let count = if disks.is_empty() { s.count } else { 1 };
        let need = Need { cpu_milli: t.cpu_milli, memory: t.memory, node };
        // One batch puts all copies on one node; the next turn continues elsewhere if it is full.
        let place =
            choose(v, &need).map_err(|why| refused("NoRoom", format!("no room for another copy: {why}")))?;
        let mut free = room(v, &place);
        tx.claim_room(v, &place);
        for n in 0..count {
            let fits = free.0 >= need.cpu_milli && free.1 >= need.memory && free.2 > 0;
            if !fits {
                break;
            }
            free = (free.0 - need.cpu_milli, free.1 - need.memory, free.2 - 1);
            let id = copy_id(&p.token, n);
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
                cpu_milli: need.cpu_milli,
                memory: need.memory,
                volumes: disks.iter().map(|d| d.volume.clone()).collect(),
                secrets: t.template.secrets.clone(),
                run: s.run.clone(),
                env: s.env.clone(),
                deadline_seconds: s.deadline_seconds,
                lost: false,
            });
        }
        if stored.is_none() {
            tx.put_template(&o.id, s.version, &t.template);
        }
        more(v, tx)
    })
    .await
}
fn from_template(template: kermanich_proto::node::Assignment) -> Compiled {
    let writes = template.volumes.iter().filter(|m| !m.read_only).map(|m| m.volume.clone()).collect();
    Compiled {
        cpu_milli: template.containers.iter().map(|c| c.cpu_milli).sum(),
        memory: template.containers.iter().map(|c| c.memory_bytes).sum(),
        writes,
        template,
    }
}
/// Free CPU, memory and addresses.
fn room(v: &View, node: &Id) -> (u64, u64, u64) {
    let Some(n) = v.row::<NodeRow>(node.as_str()) else { return (0, 0, 0) };
    let here: Vec<CopyRow> =
        v.rows("").into_iter().filter(|c: &CopyRow| c.node == *node && !c.is_over()).collect();
    (
        n.hello.cpu_milli.saturating_sub(here.iter().map(|c| c.cpu_milli).sum()),
        n.hello.memory_bytes.saturating_sub(here.iter().map(|c| c.memory).sum()),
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
