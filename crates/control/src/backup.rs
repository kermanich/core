//! What the core remembers about backups, and the hold after a restore: a core that came out of a
//! backup knows only what was true then. It touches nothing until a person says that the machines from
//! before are gone.
//!
//! Prior art: etcd's `--mark-compacted` and `--bump-revision` at a restore, because controllers with
//! old knowledge do harm, and Velero, which restores into a cluster that runs nothing yet.
use crate::{
    courier::Courier,
    db::{CopyRow, Db, NodeRow, Row, Tx, View, VolumeRow},
    link::Nodes,
    nodes::{Dead, MachineRow, NodeState},
};
use kermanich_model::{Answer, Condition, Object, State, Value};
use kermanich_proto::{
    Fault,
    cluster::{BackupView, ClusterReply, ClusterRequest},
    secrets::{Reply, Request, VersionRef},
};
use serde::{Deserialize, Serialize};

const HOUR_MS: u64 = 3_600_000;
/// The timer runs every 15 minutes, so some tries have failed by then. For `status` and for the alert.
pub const LATE_MS: u64 = HOUR_MS;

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
    /// Versions of secrets that the store names and OpenBao does not have, in words for people. `None`: OpenBao
    /// has not answered for all of them yet.
    #[serde(default)]
    pub missing: Option<Vec<String>>,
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
/// Says of a key that is never made anew by itself (`onLoss: ask`) whether a backup of the control plane holds
/// it. What only such a key can open is lost with the machines before that, however many copies it has.
pub fn told(v: &View, mut secret: Object) -> Object {
    let asks = secret.spec.get("onLoss").and_then(Value::as_text) == Some("ask");
    if secret.kind == "Secret" && asks {
        let c = in_backup(&secret, last(v).0.as_ref());
        secret.set_condition(c);
    }
    secret
}
fn in_backup(secret: &Object, last: Option<&BackupView>) -> Condition {
    // The clocks of two members may differ a little.
    const SLACK: u64 = 60_000;
    let made = secret.condition("Ready").filter(|c| c.answer == Answer::Yes).map(|c| c.since);
    let yes = made.zip(last).is_some_and(|(made, b)| b.time > made + SLACK);
    let (reason, text) = match last {
        _ if yes => ("Held", ""),
        Some(_) => ("NotYet", "the next backup of the control plane will hold this key"),
        None => ("NoBackup", "the control plane has no backup: kermanich backup setup"),
    };
    Condition {
        name: "BackedUp".into(),
        answer: if yes { Answer::Yes } else { Answer::No },
        reason: reason.into(),
        text: text.into(),
        fix: String::new(),
        since: made.unwrap_or_default(),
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
        out.extend(lacks(&h));
    }
    out.extend(crate::past::notes(v));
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

pub(crate) async fn write(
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
/// Before anything else that this leader does. It is the same write that takes back every yes from before: `again.rs`.
pub async fn hold(db: &Db, from: &BackupView) -> Result<(), Fault> {
    write(db, "setup", |v, tx| {
        let before = held(v);
        // This write was made, and then the program ended. A hold from inside the backup is about an earlier one.
        if before.as_ref().is_some_and(|h| h.from == *from) {
            return Ok(());
        }
        let detail = [("backup", from.name.as_str().into()), ("from", from.member.as_str().into())];
        tx.audit(None, "restored", Value::map(detail));
        crate::again::ask_again(v, tx);
        tx.put(HoldRow {
            rev: before.map_or(0, |h| h.rev),
            from: from.clone(),
            since: tx.now,
            missing: None,
        });
        Ok(())
    })
    .await
}

/// Every version that the store names, with words for people. Only what was there once: a version that is still
/// being made is no loss.
fn named(v: &View) -> Vec<(String, VersionRef)> {
    let secrets = v.of_kind("Secret").into_iter().filter(|o| o.state != State::Retiring).filter_map(|o| {
        let version = crate::courier::version(&o);
        // One that leads to the value of another one has nothing under its own ID.
        let what = crate::builtin::secret::what(&o, version);
        (version > 0).then(|| (format!("{} {} version {version}", v.path(&o.namespace), o.label()), what))
    });
    let keys = v.rows::<VolumeRow>("").into_iter().filter_map(|r| {
        let what = r.key?;
        let volume = v.object(&r.volume).map_or_else(|| r.volume.to_string(), |o| o.label());
        Some((format!("{} the key of {volume}", v.path(&what.namespace)), what))
    });
    let mut all: Vec<_> = secrets.chain(keys).collect();
    let mut known: std::collections::BTreeSet<VersionRef> = all.iter().map(|x| x.1.clone()).collect();
    let mut more = |words: String, what: VersionRef| {
        if known.insert(what.clone()) {
            all.push((words, what));
        }
    };
    // Nobody can make the key of a root again, and callers would have to get a new root.
    for (words, what) in crate::builtin::own::keys(v).into_iter().chain(crate::builtin::certificate::keys(v))
    {
        more(words, what);
    }
    // What programs and disks use now can be older than the newest version.
    for c in crate::courier::placements(v).copies {
        for what in c.secrets {
            let of = v.object(&what.secret).map_or_else(|| what.secret.to_string(), |o| o.label());
            more(format!("{} {of} version {}, in use", v.path(&what.namespace), what.version), what);
        }
    }
    // Without its password a backup is only noise. It outlives the volume and its namespace: `backup adopt` gives it to
    // a new one.
    for h in v.rows::<crate::histories::HistoryRow>("").into_iter().filter(|h| h.key_made && !h.over) {
        more(format!("the password of the backups of {}", h.name), h.key);
    }
    for p in v.rows::<crate::past::PastRow>("") {
        for f in &p.folders {
            more(
                format!("{} the key of the backups of database {}", v.path(&f.key.namespace), p.id),
                f.key.clone(),
            );
        }
    }
    all.sort();
    all
}
/// The same for a store that does not run: `member alone` asks an OpenBao for each before anything is changed.
pub fn every_secret(v: &View) -> Vec<(String, VersionRef)> {
    named(v)
}
/// Asks for each version once, as long as the restore is held. One that OpenBao cannot tell of is no missing one:
/// then everything is asked again. Ends when the list is written.
pub async fn look_for_secrets(db: &Db, courier: &dyn Courier) {
    'again: loop {
        let Some(h) = held(&db.view()) else { return };
        if h.missing.is_some() {
            return;
        }
        let mut missing = vec![];
        for (words, what) in named(&db.view()) {
            match courier.ask(Request::Exists { what }).await {
                Ok(Reply::Exists(true)) => {}
                Ok(Reply::Exists(false)) => missing.push(words),
                Ok(_) | Err(_) => {
                    crate::world::sleep_ms(2000).await;
                    continue 'again;
                }
            }
        }
        let r = write(db, "setup", |v, tx| {
            let Some(h) = held(v) else { return Ok(()) };
            if !missing.is_empty() {
                let list = missing.iter().map(|m| Value::text(m.as_str())).collect();
                tx.audit(
                    None,
                    "secrets are missing after a restore",
                    Value::map([("missing", Value::List(list))]),
                );
            }
            tx.put(HoldRow { missing: Some(missing.clone()), ..h });
            Ok(())
        });
        if r.await.is_ok() {
            return;
        }
        crate::world::sleep_ms(2000).await;
    }
}
/// What `status` says about that.
fn lacks(h: &HoldRow) -> Vec<String> {
    match &h.missing {
        None => vec![
            "whether the backup has all secrets is not known yet: OpenBao has not answered for all of them"
                .into(),
        ],
        Some(m) if m.is_empty() => vec!["every secret that the backup names is there".into()],
        Some(m) => vec![format!(
            "the backup names {} secrets that are not in it. Another backup may have them. Without them the \
             programs that use them do not start, and an encrypted volume without its key stays closed: {}",
            m.len(),
            m.join(", ")
        )],
    }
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
        ClusterRequest::WentAlone { .. } if who != "root" => {
            Err(Fault::new("NotAllowed", "only root on a member notes this"))
        }
        ClusterRequest::WentAlone { member, missing, reason } => {
            write(db, who, |_, tx| {
                let list = missing.iter().map(|m| Value::text(m.as_str())).collect();
                let detail = [
                    ("member", member.as_str().into()),
                    ("missing secrets", Value::List(list)),
                    ("reason", reason.as_str().into()),
                ];
                tx.audit(None, "a member goes on alone", Value::map(detail));
                Ok(())
            })
            .await
        }
        ClusterRequest::BackedUp(b) => {
            write(db, who, |v, tx| {
                let rev = v.row::<BackupRow>("last").map_or(0, |r| r.rev);
                tx.put(BackupRow { rev, last: b.clone() });
                Ok(())
            })
            .await
        }
        ClusterRequest::WithoutBackup { reason } if reason.trim().is_empty() => {
            Err(Fault::new("NoReason", "say why it began without a backup"))
        }
        ClusterRequest::WithoutBackup { reason } => {
            let why = Value::map([("reason", reason.as_str().into())]);
            write(db, who, |_, tx| {
                tx.audit(None, "upgraded without a good backup", why.clone());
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
                "does one still run? Bring it back first: kermanich node replace-key <machine>, and there \
                 kermanich-node new-core <token>. If all of them are off for good: kermanich backup release \
                 --why … --dead {list}"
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
        crate::histories::renew(v, tx, &hold.from);
        tx.drop_row(hold);
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_key_is_safe_once_a_later_backup_holds_it() {
        let mut key = Object {
            id: kermanich_model::Id::fresh(),
            kind: "Secret".into(),
            definition: String::new(),
            namespace: kermanich_model::Id::from_parts(1, 1),
            name: "orders-pg-backup".into(),
            owner: None,
            origin: kermanich_model::Origin::default(),
            spec: Value::Null,
            spec_version: 1,
            status: Value::Null,
            engine_state: Value::Null,
            state: kermanich_model::State::Wanted,
            conditions: vec![],
            revision: 1,
            created: 0,
        };
        let at = |time: u64| BackupView {
            name: "b".into(),
            to: "x".into(),
            member: "m".into(),
            time,
            revision: 9,
            size: 1,
        };
        let ask = |key: &Object, last: Option<u64>| {
            let c = in_backup(key, last.map(at).as_ref());
            (c.answer == Answer::Yes, c.reason)
        };
        assert!(!ask(&key, Some(u64::MAX)).0, "it has no value yet");
        key.set_condition(Condition {
            name: "Ready".into(),
            answer: Answer::Yes,
            reason: "Stored".into(),
            text: String::new(),
            fix: String::new(),
            since: 1_000_000,
        });
        assert_eq!(ask(&key, None), (false, "NoBackup".into()));
        assert_eq!(ask(&key, Some(900_000)), (false, "NotYet".into()));
        assert_eq!(ask(&key, Some(1_000_001)), (false, "NotYet".into()), "too close to be sure");
        assert_eq!(ask(&key, Some(1_100_000)), (true, "Held".into()));
    }
}
