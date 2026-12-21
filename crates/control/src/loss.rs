//! Which nodes are silent, which are lost, and when nothing may follow from that.
//!
//! Compared with Kubernetes 1218fe6f, pkg/controller/nodelifecycle/node_lifecycle_controller.go
//! (`monitorNodeHealth`, `handleDisruption`): the same stop when too many are silent at once, and the
//! same new start of all clocks when we were blind ourselves. Different: neighbours are asked before a
//! node counts as lost, the share is a third, it holds for three nodes too, and it is counted over the
//! whole cluster. Kubernetes counts by zone, stops nothing in a zone that is silent as a whole, and slows
//! down where more than half are. With zones of one or two machines a share says nothing.
use crate::{
    db::{CopyRow, Db, Tx, View, WriteError},
    link::Nodes,
    nodes::{self, MachineRow, NodeState},
    world::sleep_ms,
};
use kermanich_model::{Id, Value};
use std::{collections::BTreeSet, sync::Arc};

pub const SILENT_MS: u64 = 15_000;
pub const LOST_MS: u64 = 30_000;
/// After a change of leader every node gets this long to find the new one.
pub const GRACE_MS: u64 = 60_000;
/// Nodes that went silent within this time of each other went together.
const TOGETHER_MS: u64 = 120_000;
/// How long the next lost node waits for the replacement of an earlier one. A service that is not well
/// for other reasons must not keep all others from being replaced.
pub const REPLACE_MS: u64 = 600_000;

/// One node, as the leader knows it now.
#[derive(Clone, Debug)]
pub struct Known {
    pub node: Id,
    pub state: NodeState,
    /// It has spoken to this leader.
    pub heard: bool,
    /// Its last pulse.
    pub last: u64,
    /// What its neighbours said: `None` if none of them answered.
    pub seen: Option<bool>,
    /// It was lost a short time ago, and something that ran on it has no replacement yet.
    pub open: bool,
}

/// The new state of every node that changes it, and the reason in words.
pub fn judge(all: &[Known], now: u64) -> Vec<(Id, NodeState, String)> {
    let mut out = vec![];
    let mut busy = all.iter().filter(|k| k.state == NodeState::Lost && k.open).count();
    for k in all {
        let quiet = now.saturating_sub(k.last);
        if quiet < SILENT_MS {
            if k.heard {
                out.push((k.node.clone(), NodeState::Ready, String::new()));
            }
            continue;
        }
        if k.state == NodeState::Lost {
            continue;
        }
        if quiet < LOST_MS {
            if k.state == NodeState::Ready {
                out.push((k.node.clone(), NodeState::Silent, "it has not been heard for 15 s".into()));
            }
            continue;
        }
        let silent = |o: &&Known| now.saturating_sub(o.last) >= SILENT_MS;
        let together = all.iter().filter(silent).filter(|o| o.last.abs_diff(k.last) <= TOGETHER_MS).count();
        let (state, why) = match k.seen {
            _ if together * 3 > all.len() => {
                let why = format!(
                    "{together} of {} nodes went silent together, so the fault is probably not theirs. \
                     Nothing moves",
                    all.len()
                );
                (NodeState::Silent, why)
            }
            None => (NodeState::Silent, "no neighbour could be asked about it. Nothing moves".into()),
            Some(true) => (NodeState::Unreachable, "a neighbour still sees it, so its copies stay".into()),
            Some(false) if busy >= (all.len() / 10).max(1) => {
                (NodeState::Silent, "another node is being replaced. This one comes after it".into())
            }
            Some(false) => {
                busy += 1;
                (NodeState::Lost, "it has not been heard for 30 s, and no neighbour sees it".into())
            }
        };
        out.push((k.node.clone(), state, why));
    }
    out
}

/// What follows for the copies of a lost node. Nobody else may run one that writes to a disk or has a
/// number until there is a proof that it has stopped, so such a copy only stops counting as ready.
fn leave(tx: &mut Tx, v: &View, m: &MachineRow) {
    for c in nodes::on(v, &m.node) {
        let text = format!("its node {} is lost", m.name);
        let movable = c.volumes.is_empty() && c.run.is_none() && c.slot.is_none();
        let stop = c.stop.clone().or_else(|| movable.then(|| text.clone()));
        tx.put(CopyRow { ready: false, reason: "NodeLost".into(), text, stop, ..c });
    }
}

/// Looks every second. Runs on the leader only.
pub async fn watch(db: Db, live: Arc<Nodes>) -> Result<(), WriteError> {
    let start = db.world.now() + GRACE_MS;
    loop {
        sleep_ms(1_000).await;
        look(&db, &live, start).await?;
    }
}
/// One look. Silence of a node that this leader has never heard counts from `start`.
pub async fn look(db: &Db, live: &Nodes, start: u64) -> Result<(), WriteError> {
    let v = db.view();
    let now = db.world.now();
    let mut known: Vec<Known> = nodes::machines(&v)
        .into_iter()
        .map(|m| {
            let last = live.last_pulse(&m.node);
            let since = if m.state == NodeState::Ready || now < start { start } else { m.since };
            Known {
                state: m.state,
                heard: last.is_some(),
                last: last.unwrap_or(since),
                seen: None,
                open: m.state == NodeState::Lost && now < m.since + REPLACE_MS && waits_for(&v, &m.node),
                node: m.node,
            }
        })
        .collect();
    let quiet = |k: &Known| now.saturating_sub(k.last);
    let near: Vec<Id> =
        known.iter().filter(|k| k.heard && quiet(k) < SILENT_MS).map(|k| k.node.clone()).collect();
    for k in known.iter_mut().filter(|k| quiet(k) >= LOST_MS && k.state != NodeState::Lost) {
        k.seen = live.ask_neighbours(&near, &k.node, now).await;
    }
    for (node, state, why) in judge(&known, now) {
        match turn(db, live, &node, state, &why).await {
            Ok(()) => {}
            Err(e @ (WriteError::Full | WriteError::Unclear(_) | WriteError::Conflict(_))) => {
                eprintln!("core: cannot write the state of a node now: {e}");
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
async fn turn(db: &Db, live: &Nodes, node: &Id, state: NodeState, why: &str) -> Result<(), WriteError> {
    loop {
        let v = db.view();
        let Some(m) = v.row::<MachineRow>(node.as_str()) else { return Ok(()) };
        // It may have spoken while its neighbours were asked.
        let spoke = live.last_pulse(node).is_some_and(|l| l + SILENT_MS > db.world.now());
        if (m.state, m.why.as_str()) == (state, why) || (spoke && state != NodeState::Ready) {
            return Ok(());
        }
        let mut tx = db.tx("core");
        tx.urgent = true;
        let changed = m.state != state;
        let since = if changed { tx.now } else { m.since };
        let new = MachineRow { state, why: why.into(), since, ..m.clone() };
        if changed {
            let detail = [("node", m.name.as_str().into()), ("why", why.into())];
            tx.audit(None, &format!("node is {}", new.word()), Value::map(detail));
            if state == NodeState::Lost {
                leave(&mut tx, &v, &m);
            }
        }
        tx.put(new);
        match db.commit(tx).await {
            Ok(_) => return Ok(()),
            Err(WriteError::Conflict(_)) => sleep_ms(5).await,
            Err(e) => return Err(e),
        }
    }
}
/// A service that had a copy on this node is not whole again.
fn waits_for(v: &View, node: &Id) -> bool {
    let mut seen = BTreeSet::new();
    nodes::on(v, node)
        .into_iter()
        .filter(|c| c.volumes.is_empty() && seen.insert(c.workload.clone()))
        .any(|c| v.object(&c.workload).is_some_and(|o| !o.is_ready() && o.kind == "Service"))
}
