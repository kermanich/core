//! What the core remembers about backups, and the hold after a restore: a core that came out of a
//! backup knows only what was true then. It touches nothing until a person says that the machines from
//! before are gone.
//!
//! Prior art: etcd's `--mark-compacted` and `--bump-revision` at a restore, because controllers with
//! old knowledge do harm, and Velero, which restores into a cluster that runs nothing yet.
use crate::{
    db::{CopyRow, Db, NodeRow, Row, Tx, View},
    link::Nodes,
    nodes::{Dead, MachineRow, NodeState},
};
use kermanich_model::Value;
use kermanich_proto::{
    Fault,
    cluster::{BackupView, ClusterReply, ClusterRequest},
};
use serde::{Deserialize, Serialize};

const HOUR_MS: u64 = 3_600_000;
/// The timer runs every 15 minutes.
const LATE_MS: u64 = 2 * HOUR_MS;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BackupRow {
    #[serde(skip)]
    pub rev: u64,
    pub last: BackupView,
}
impl Row for BackupRow {
    const TABLE: &'static str = "backups";
    fn key(&self) -> String {
        "last".into()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}
/// As long as it is there, the leader answers questions and does nothing else.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HoldRow {
    #[serde(skip)]
    pub rev: u64,
    pub from: BackupView,
    pub since: u64,
}
impl Row for HoldRow {
    const TABLE: &'static str = "restored";
    fn key(&self) -> String {
        "hold".into()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}
pub fn held(v: &View) -> Option<HoldRow> {
    v.row("hold")
}
/// The last backup, and whether anything was written that is not in it. Noting a backup is a write too, and the
/// only one that does not count: others can come while the backup is still being made.
pub fn last(v: &View) -> (Option<BackupView>, bool) {
    match v.row::<BackupRow>("last") {
        Some(b) => {
            let changed = v.revision() > b.rev || b.rev > b.last.revision + 1;
            (Some(b.last), changed)
        }
        None => (None, true),
    }
}
fn clock(ms: u64) -> String {
    jiff::Timestamp::from_millisecond(ms as i64).map(|t| format!("{t:.0}")).unwrap_or_default()
}
/// What `status` and the console tell everybody.
pub fn notes(v: &View, now: u64) -> Vec<String> {
    let mut out = vec![];
    if let Some(h) = held(v) {
        out.push(format!(
            "this is a restore of the backup from {}. Nothing is started, stopped or changed until: kermanich backup release",
            clock(h.from.time)
        ));
    }
    if let (Some(b), changed) = last(v) {
        let age = now.saturating_sub(b.time);
        if (changed && age > LATE_MS) || age > 26 * HOUR_MS {
            out.push(format!(
                "the last backup is from {}. Look at `journalctl -u kermanich-backup` on the member that leads",
                clock(b.time)
            ));
        }
    }
    out
}

async fn write(
    db: &Db,
    who: &str,
    mut f: impl FnMut(&View, &mut Tx) -> Result<(), Fault>,
) -> Result<(), Fault> {
    loop {
        let (v, mut tx) = (db.view(), db.tx(who));
        f(&v, &mut tx)?;
        match db.commit(tx).await {
            Ok(_) => return Ok(()),
            Err(crate::db::WriteError::Conflict(_)) => crate::world::sleep_ms(5).await,
            Err(e) => return Err(e.into()),
        }
    }
}
/// Before anything else that this leader does.
pub async fn hold(db: &Db, from: &BackupView) -> Result<(), Fault> {
    write(db, "setup", |v, tx| {
        if held(v).is_none() {
            let detail = [("backup", from.name.as_str().into()), ("from", from.member.as_str().into())];
            tx.audit(None, "restored", Value::map(detail));
            tx.put(HoldRow { rev: 0, from: from.clone(), since: tx.now });
        }
        Ok(())
    })
    .await
}

/// `None`: not about backups.
pub async fn answer(
    db: &Db,
    nodes: &Nodes,
    who: &str,
    q: &ClusterRequest,
) -> Option<Result<ClusterReply, Fault>> {
    let r = match q {
        ClusterRequest::BackedUp(_) if who != "root" => {
            Err(Fault::new("NotAllowed", "only root on a member notes a backup"))
        }
        ClusterRequest::BackedUp(b) => {
            write(db, who, |v, tx| {
                let rev = v.row::<BackupRow>("last").map_or(0, |r| r.rev);
                tx.put(BackupRow { rev, last: b.clone() });
                Ok(())
            })
            .await
        }
        ClusterRequest::Release { reason, dead } => release(db, nodes, who, reason, dead).await,
        _ => return None,
    };
    Some(r.map(|()| ClusterReply::Noted))
}
/// The statement covers every machine that this core has not heard since the restore.
async fn release(db: &Db, nodes: &Nodes, who: &str, reason: &str, named: &[String]) -> Result<(), Fault> {
    if reason.trim().is_empty() {
        return Err(Fault::new("NoReason", "say how you know that the machines from before are off"));
    }
    write(db, who, |v, tx| {
        let hold = held(v).ok_or_else(|| Fault::new("NotHeld", "nothing is held back here"))?;
        let here = nodes.each(|id, _| id.clone());
        let gone = v.rows::<MachineRow>("").into_iter().filter(|m| !here.contains(&m.node));
        let mut gone: Vec<String> = gone.map(|m| m.name).collect();
        let mut named = named.to_vec();
        gone.sort();
        named.sort();
        if gone != named {
            let list = gone.join(",");
            return Err(Fault::new(
                "Confirm",
                format!("these machines do not answer and would count as dead: {list}"),
            )
            .fix(format!(
                "if all of them are off for good: kermanich backup release --why … --dead {list}"
            )));
        }
        let mut dead = vec![];
        for m in v.rows::<MachineRow>("").into_iter().filter(|m| !here.contains(&m.node)) {
            let copies: Vec<CopyRow> =
                v.rows::<CopyRow>("").into_iter().filter(|c| c.node == m.node && !c.lost).collect();
            let boot = v.row::<NodeRow>(m.node.as_str()).map(|n| n.hello.boot).unwrap_or_default();
            let over = m.over.iter().cloned().chain(copies.iter().map(|c| c.id.clone())).collect();
            for c in copies {
                tx.put(CopyRow {
                    lost: true,
                    reason: "NodeDead".into(),
                    text: format!("{who} confirmed after a restore that {} is off", m.name),
                    ..c
                });
            }
            dead.push(Value::text(m.name.as_str()));
            let d = Dead { boot, by: who.into(), reason: reason.into(), at: tx.now, off: false };
            tx.put(MachineRow { dead: Some(d), state: NodeState::Lost, why: reason.into(), over, ..m });
        }
        let detail = [("reason", reason.into()), ("dead", Value::List(dead))];
        tx.audit(None, "released after a restore", Value::map(detail));
        tx.drop_row(hold);
        Ok(())
    })
    .await
}
