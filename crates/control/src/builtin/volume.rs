//! `Volume`: one local disk. A delete first moves it aside, and only much later destroys it.
use super::{
    Context, Controller, MORE_DISK, MORE_MACHINES, call, change, next, one_role, refused, refused_until,
    retiring, set, wait, write,
};
use crate::db::{CopyRow, NodeRow, Tx, View, VolumeRow};
use crate::{
    compile::size,
    limits::{self, Amounts},
    loads::{Need, Spread, Survives},
    nodes::MachineRow,
    pool,
    why::room,
};
use kermanich_model::{Id, Loss, Object, Value, units};
use kermanich_proto::{
    BoxFuture,
    backup::{BACKS_UP, BackupSource},
    cluster::Counted,
    disk::CROWDED,
    engine::{Effect, Next, Outcome, Perform, Reading, Step, Subject},
    node::{
        ANEW, ENCRYPTS, LUKS_BYTES, NOT_COMING, SNAPSHOTS, SnapshotRule, SnapshotSource, Trimmed, VolumeIs,
        VolumeWant,
    },
    secrets::{Recipe, Reply, Request, VersionRef},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub struct Volumes;

/// Two keys of 256 bits: AES-256 in the mode XTS.
pub(crate) const KEY_BYTES: u32 = 64;
/// How long a node keeps one without a rule, in seconds.
const KEPT_BY_HAND: u64 = 7 * 86_400;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Seen {
    // No list or map here may have the name of a field in the spec: the driver compares those with what the plan has
    // promised, and says that the plan was wrong.
    /// Everything about a disk of EBS. The rest is about local ones.
    #[serde(default, rename = "awsDisk")]
    aws: Option<super::aws::volume::Seen>,
    /// The same for an image of Ceph.
    #[serde(default, rename = "cephImage")]
    ceph: Option<super::ceph::Seen>,
    /// The same for a disk of a test environment.
    #[serde(default)]
    trial: Option<pool::disk::Seen>,
    /// Bytes that were ordered last.
    bytes: u64,
    want: String,
    /// What the node said about the last order.
    state: Option<String>,
    text: String,
    node: String,
    trashed_at: u64,
    /// A person confirmed that the machine with the disk is off. It answers no order any more.
    #[serde(default)]
    dead: bool,
    /// It belongs to a numbered copy, and `replace` of the StatefulService decides about it.
    #[serde(default)]
    numbered: bool,
    /// `false` until the disk has been ordered.
    known: bool,
    /// The secret store has a key for it, or had one.
    #[serde(default)]
    has_key: bool,
    /// The node cannot open it, and the secret store says that there is no such key.
    #[serde(default)]
    key_missing: bool,
    #[serde(default)]
    encrypted: Option<bool>,
    #[serde(default, rename = "snapshotsThere")]
    snapshots: Vec<u64>,
    #[serde(default)]
    trim: Option<Trimmed>,
    /// `every` and `keep` as the node has them.
    #[serde(default)]
    rule: Option<(u64, u64)>,
    /// The agent on its node knows nothing of snapshots.
    #[serde(default)]
    no_snapshots: bool,
    /// About its backups, for every class.
    #[serde(default, rename = "backups")]
    backup: crate::histories::Seen,
    /// The name of its machine, if the agent there cannot begin again with an empty disk.
    #[serde(default)]
    too_old: Option<String>,
    /// A person decided that it begins again with the files of its backup, and they are not all there yet.
    #[serde(default)]
    filling: bool,
}
/// Server and folder of a volume that is no disk of ours. There is nothing to make, to grow or to destroy.
pub fn shared(spec: &Value) -> Option<(String, String)> {
    let text = |f: &str| spec.get(f).and_then(Value::as_text).map(str::to_owned);
    if text("mode").as_deref() != Some("shared") {
        return None;
    }
    Some((text("nfs.server").unwrap_or_default(), text("nfs.path").unwrap_or_default()))
}
/// What a plan says once about files on a server.
pub fn note(o: &Object) -> Option<String> {
    let (server, path) = shared(&o.spec).filter(|_| o.kind == "Volume")?;
    Some(format!(
        "{} is the folder {path} on the NFS server {server}, which is not ours: no encryption, snapshots or backup \
         by us, and deleting the volume leaves every file there. Its export needs `all_squash`, or the copies \
         cannot use each other's files. Images that run `chown` on the folder at their start fail there",
        o.label()
    ))
}
/// What is wrong with a volume as a disk, or as a folder on a server.
pub fn wrong_mode(spec: &Value) -> Vec<(&'static str, String)> {
    let has = |f: &str| spec.get(f).is_some_and(|x| *x != Value::Null);
    let mut out = vec![];
    let Some((server, path)) = shared(spec) else {
        if !has("size") {
            out.push(("spec.size", "is missing. A disk needs it".into()));
        }
        if has("nfs") {
            out.push(("spec.nfs", "is only for `mode: shared`".into()));
        }
        return out;
    };
    if !has("nfs") {
        out.push(("spec.nfs", "is missing: `mode: shared` needs the server and the folder".into()));
        return out;
    }
    for (f, path, why) in [
        ("size", "spec.size", "is not for `mode: shared`: the server decides how much there is"),
        ("snapshots", "spec.snapshots", "is not for `mode: shared`: make them on the server"),
        ("from", "spec.from", "is not for `mode: shared`: the files are on the server already"),
    ] {
        if has(f) {
            out.push((path, why.into()));
        }
    }
    let address: Option<std::net::IpAddr> = server.parse().ok();
    let name = !server.is_empty()
        && server.split('.').all(|l| {
            let good = |c: char| c.is_ascii_alphanumeric() || c == '-';
            !l.is_empty() && l.len() < 64 && l.chars().all(good) && !l.starts_with('-') && !l.ends_with('-')
        });
    if address.is_none() && !name {
        out.push(("spec.nfs.server", "is neither a host name nor an address".into()));
    }
    if server == "localhost" || address.is_some_and(|a| a.is_loopback() || a.is_unspecified()) {
        let why = "means another server on each machine. Give the name or address that all of them can reach";
        out.push(("spec.nfs.server", why.into()));
    }
    let odd = |p: &str| p.chars().any(char::is_control) || p.split('/').any(|x| x == "..");
    if !path.starts_with('/') || odd(&path) {
        out.push(("spec.nfs.path", "is not a full path".into()));
    }
    out
}
/// In seconds.
pub fn rule(o: &Object) -> Option<SnapshotRule> {
    let s = o.spec.get("snapshots").filter(|s| **s != Value::Null)?;
    let seconds = |f: &str| s.get(f).and_then(Value::as_text).and_then(units::duration).map(|ms| ms / 1000);
    Some(SnapshotRule { every: seconds("every")?, keep: seconds("keep")? })
}
/// Gives the machine the rule that is declared. To keep less than before loses snapshots.
pub fn set_rule(o: &Object, before: Option<(u64, u64)>, some: bool) -> Step {
    let keep = |r: Option<u64>| r.unwrap_or(KEPT_BY_HAND);
    let less = keep(rule(o).map(|r| r.keep)) < keep(before.map(|r| r.1));
    let loss = if less && some { Loss::Named("older snapshots".into()) } else { Loss::Nothing };
    call("set-snapshots", Effect::Change, loss, Value::Null)
}
/// What is wrong with `snapshots`. The node looks every 10 s, and each snapshot makes every write a bit slower.
pub fn wrong_rule(spec: &Value) -> Option<(&'static str, String)> {
    let ms = |f: &str| {
        let t = spec.get(&format!("snapshots.{f}")).and_then(Value::as_text);
        t.and_then(units::duration)
    };
    let (every, keep) = (ms("every")?, ms("keep")?);
    match () {
        () if every < 5 * 60_000 => Some(("spec.snapshots.every", "is less than 5m".into())),
        () if keep < every => Some(("spec.snapshots.keep", "is less than `every`".into())),
        () if keep / every > 200 => Some((
            "spec.snapshots.keep",
            format!("makes {} snapshots at a time, and 200 are the most", keep / every),
        )),
        () => None,
    }
}
/// What `from` names.
pub struct Source {
    pub label: String,
    /// In seconds.
    pub at: u64,
    /// Not a snapshot on a machine here.
    pub backup: bool,
}
/// `Volume/uploads@2026-12-21T10:00:00Z` or `Volume/uploads@backup/2026-12-21T10:00:00Z`.
pub fn source(spec: &Value) -> Option<Result<Source, String>> {
    let t = spec.get("from").and_then(Value::as_text)?;
    let read = || {
        let (label, at) = t.split_once('@')?;
        let (backup, at) = at.strip_prefix("backup/").map_or((false, at), |at| (true, at));
        let at = u64::try_from(at.parse::<jiff::Timestamp>().ok()?.as_second()).ok()?;
        label.starts_with("Volume/").then_some(Source { label: label.to_owned(), at, backup })
    };
    let how =
        "is not like Volume/uploads@2026-12-21T10:00:00Z, or Volume/uploads@backup/2026-12-21T10:00:00Z";
    Some(read().ok_or_else(|| how.into()))
}
/// The backup that a new disk begins with, if it is there and has room.
/// `path`: of its namespace, which may not be stored yet.
pub fn find_backup(v: &View, o: &Object, path: &str, s: &Source) -> Result<BackupSource, String> {
    let (b, whole) = crate::histories::find(v, &o.namespace, path, &s.label, s.at)?;
    fits(v, o, b, whole)
}
/// Can this backup become this volume here?
fn fits(v: &View, o: &Object, b: BackupSource, whole: u64) -> Result<BackupSource, String> {
    if let Some(why) = crate::histories::unable(v) {
        return Err(format!("cannot be done, because {why}"));
    }
    // Memory that is only taken at the moment can become free. `why` says it then.
    let largest = v.rows::<NodeRow>("").iter().map(|n| n.hello.memory_bytes).max();
    if let Some(most) = largest.filter(|m| *m < b.needs()) {
        return Err(format!(
            "cannot come back here: {}, and the largest one has {}. Add a larger machine",
            needs_memory(&b),
            room(most)
        ));
    }
    if whole > bytes(o) {
        return Err(format!("needs {} for its files, and `size` is smaller", room(whole)));
    }
    Ok(b)
}
/// When the room of deleted files went back to the pool, for a person.
pub fn trimmed(t: &Trimmed) -> String {
    let mut out = match t.at {
        0 => "not yet. Its machine does it once a week".to_owned(),
        at => format!("{}: {} came back", time(at), room(t.back)),
    };
    if t.at > 0 && t.held > 0 {
        out += &format!(", {} are held by snapshots until they go", room(t.held));
    }
    if !t.text.is_empty() {
        out += &format!(". The last try did not end: {}", t.text);
    }
    out
}
pub fn time(at: u64) -> String {
    super::cron::rfc3339(at * 1000)
}
/// The row of the volume that `from` names, if that snapshot is there.
pub fn find_snapshot(v: &View, namespace: &Id, label: &str, at: u64) -> Result<VolumeRow, String> {
    let r = v.named(namespace, label).and_then(|o| v.row::<VolumeRow>(o.id.as_str()));
    let r = r.ok_or_else(|| format!("there is no {label} with a disk here"))?;
    if r.snapshots.contains(&at) {
        return Ok(r);
    }
    let newest: Vec<String> = r.snapshots.iter().rev().take(5).map(|t| time(*t)).collect();
    Err(match newest.is_empty() {
        true => format!("{label} has no snapshots"),
        false => format!("{label} has no snapshot of {}. The newest are {}", time(at), newest.join(", ")),
    })
}
/// The first and only version of the key of a volume. It is no `Secret` object, so nobody can be given it.
fn key_of(o: &Object) -> VersionRef {
    VersionRef { namespace: o.namespace.clone(), secret: o.id.clone(), version: 1 }
}
pub fn bytes(o: &Object) -> u64 {
    size_of(&o.spec)
}
/// Of a `Volume`, or of one entry of `volumes`.
pub fn size_of(spec: &Value) -> u64 {
    let text = match spec.get("size") {
        Some(Value::Text(t)) => t.clone(),
        Some(Value::Int(i)) => i.to_string(),
        _ => String::new(),
    };
    units::size(&text).unwrap_or(0)
}
pub(crate) fn filesystem(o: &Object) -> String {
    o.spec.get("filesystem").and_then(Value::as_text).unwrap_or("ext4").into()
}
pub fn keep_for(o: &Object) -> u64 {
    o.spec.get("keepAfterDelete").and_then(Value::as_text).and_then(units::duration).unwrap_or(7 * 86_400_000)
}

impl Controller for Volumes {
    const KIND: &'static str = "Volume";
    const CHILDREN: &'static [&'static str] = &[super::aws::volume::DISK, super::aws::volume::ATTACHMENT];
    type Seen = Seen;
    fn look<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<Seen, Reading>> {
        Box::pin(async move {
            let v = c.db.view();
            let mut backup = crate::histories::look(&v, &s.object.id);
            // The database asks for all of its disks at once.
            if v.owners(&s.object).iter().filter_map(|i| v.object(i)).any(|o| o.kind == "Postgres") {
                backup.never_as_a_disk();
            }
            self.disk(c, s).await.map(|seen| Seen { backup, ..seen })
        })
    }
    fn next(&self, s: &Subject, seen: Seen) -> Next {
        let backup = seen.backup.clone();
        let text = match (&seen.aws, &seen.ceph, &seen.trial) {
            (Some(x), ..) => x.text.clone(),
            (_, Some(x), _) => x.text.clone(),
            (.., Some(x)) => x.text.clone(),
            _ => seen.text.clone(),
        };
        let mut n = self.next_of_disk(s, seen);
        if let (Step::Wait { .. }, Some(f)) = (&n.step, super::newer::fault(&s.object, &text, retiring(s))) {
            n.step = Step::Failed(f);
        }
        crate::histories::next(s, &backup, &mut n);
        n
    }
    fn act<'a>(&'a self, c: &'a Context, p: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            if p.call.step == crate::histories::STEP {
                return write(c, |v, tx| {
                    crate::histories::set_rule(v, tx, &p.subject.object);
                    Ok(())
                })
                .await;
            }
            if p.call.step == crate::histories::HAND_OUT {
                return write(c, |v, tx| {
                    crate::histories::hand_out(v, tx, &p.subject.object);
                    Ok(())
                })
                .await;
            }
            self.act_on_disk(c, p).await
        })
    }
}
impl Volumes {
    fn disk<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<Seen, Reading>> {
        Box::pin(async move {
            if super::aws::is_class(&s.object) {
                return Ok(Seen { aws: Some(super::aws::volume::look(c, s)), ..Seen::default() });
            }
            if super::ceph::is_class(&s.object) {
                return Ok(Seen { ceph: Some(super::ceph::look(c, s)), ..Seen::default() });
            }
            let v = c.db.view();
            if let Some(seen) = pool::disk::look(&v, &s.object) {
                return Ok(Seen { trial: Some(seen), ..Seen::default() });
            }
            let Some(r) = v.row::<VolumeRow>(s.object.id.as_str()) else {
                return Ok(Seen::default());
            };
            // Only an answer to the last order counts.
            let state = r.state.filter(|(order, _)| *order == r.order).map(|(_, s)| format!("{s:?}"));
            let (bytes, want) = match &r.want {
                VolumeWant::Exists { bytes, .. } => (*bytes, "exists"),
                VolumeWant::Trashed => (0, "trashed"),
                VolumeWant::Destroyed => (0, "destroyed"),
                VolumeWant::Attached { .. }
                | VolumeWant::Released
                | VolumeWant::Image { .. }
                | VolumeWant::ImageGone { .. }
                // Of captures and environments, which have controllers of their own.
                | VolumeWant::Captured { .. }
                | VolumeWant::Copy { .. }
                | VolumeWant::Base { .. }
                | VolumeWant::CopyGone { .. } => (0, "exists"),
            };
            let node = r.node.to_string();
            // Only a clear no counts. A secret store that does not answer has lost nothing.
            let failed = state.as_deref() == Some("Failed");
            let mut text = super::newer::text(&v, &r);
            let mut key_missing = false;
            if let Some(what) = r.key.clone().filter(|_| failed) {
                match c.courier.ask(Request::Exists { what }).await {
                    Ok(Reply::Exists(there)) => key_missing = !there,
                    Err(f) if f.code == "NotSure" => text = format!("{text}. About its key: {}", f.text),
                    _ => {}
                }
            }
            Ok(Seen {
                aws: None,
                ceph: None,
                trial: None,
                bytes,
                want: want.into(),
                state,
                filling: begins_again(&r.want),
                text: match r.want.backup() {
                    Some(b) if text.is_empty() => {
                        format!("the files of backup {} come back", &b.snapshot[..8])
                    }
                    _ => text,
                },
                node,
                trashed_at: r.trashed_at,
                dead: is_dead(&v, &r.node),
                numbered: v
                    .owners(&s.object)
                    .iter()
                    .filter_map(|i| v.object(i))
                    .any(|o| o.kind == "StatefulService"),
                known: true,
                has_key: r.key.is_some(),
                key_missing,
                encrypted: r.encrypted,
                snapshots: r.snapshots,
                trim: r.trim,
                rule: match r.want {
                    VolumeWant::Exists { snapshots, .. } => snapshots.map(|s| (s.every, s.keep)),
                    _ => None,
                },
                no_snapshots: lacks(&v, &r.node, SNAPSHOTS),
                backup: Default::default(),
                too_old: lacks(&v, &r.node, ANEW).then(|| machine(&v, &r.node)),
            })
        })
    }
    fn next_of_disk(&self, s: &Subject, seen: Seen) -> Next {
        if let Some(seen) = &seen.aws {
            return super::aws::volume::decide(s, seen);
        }
        let backup = seen.backup.clone();
        if let Some(seen) = &seen.ceph {
            return super::ceph::decide(s, seen, &backup);
        }
        if let Some(seen) = &seen.trial {
            return pool::disk::next(s, seen);
        }
        let o = &s.object;
        let want = seen.want.as_str();
        let said = seen.state.as_deref();
        let busy = || {
            wait(
                60,
                if seen.text.is_empty() {
                    "the node is working on the disk".into()
                } else {
                    seen.text.clone()
                },
            )
        };
        if let Some((server, path)) = shared(&o.spec) {
            // It holds no data here, and nothing on the server is touched.
            let step = if retiring(s) { Step::Gone } else { Step::Settled { recheck_seconds: 3600 } };
            let mut n = next(s, step);
            if !retiring(s) {
                set(&mut n.status, "server", format!("{server}:{path}").into());
                n.connection = Some(one_role(BTreeMap::new()));
            }
            return n;
        }
        // Kept, because an operation is told only once. A delete that is taken back forgets it.
        let hurry =
            o.engine_state.get("hurry") == Some(&true.into()) || s.operation.as_deref() == Some("destroy");
        let (answers, about) = backup.ways(&o.label(), !(seen.dead && seen.numbered));
        let since = stuck_since(s, seen.filling, said, &seen.text);
        let stuck = since.filter(|t| s.now >= t + PATIENCE_MS).map(|_| seen.text.clone());
        // Nothing can read the disk again, wherever a copy of it may lie.
        let forget = seen.has_key && !s.done.iter().any(|d| d.step == "forget-key");
        let gone = || if forget { change("forget-key", Value::Null) } else { Step::Gone };
        let step = if retiring(s) {
            match (want, said) {
                ("", _) => Step::Gone,
                ("destroyed", Some("Destroyed" | "Missing")) => gone(),
                ("trashed", Some("Missing")) => Step::Gone,
                // If the machine comes back after all, it still has the disk, and nobody orders it away.
                ("destroyed", _) if seen.dead => gone(),
                ("destroyed", _) => busy(),
                ("trashed", it) if it == Some("Trashed") || seen.dead => {
                    let end = seen.trashed_at + keep_for(o);
                    if s.now < end && !hurry {
                        let days = (end - s.now).div_ceil(86_400_000);
                        let why = format!(
                            "the disk is kept for {days} more days: `kermanich undelete {}`",
                            o.label()
                        );
                        wait(((end - s.now) / 1000).min(3600), why)
                    } else {
                        call(
                            "destroy",
                            Effect::Delete,
                            Loss::Named("everything on the disk and its snapshots, for good".into()),
                            Value::Null,
                        )
                    }
                }
                ("trashed", _) => busy(),
                _ => {
                    let undo = o.spec.get("keepAfterDelete").and_then(Value::as_text).unwrap_or("7d");
                    let what = match said {
                        Some("Missing") => "everything on the disk, which cannot be found".into(),
                        _ => format!("everything on the disk. It can be undone for {undo}"),
                    };
                    call("trash", Effect::Delete, Loss::Named(what), Value::Null)
                }
            }
        } else {
            match (want, said) {
                ("", _) => call("create", Effect::Create, Loss::Nothing, Value::Null),
                ("trashed" | "destroyed", _) => change("undelete", Value::Null),
                _ if seen.dead && !seen.numbered => Step::Ask {
                    code: "DataMissing".into(),
                    question: format!(
                        "the disk of {} was on a machine that is confirmed dead. Create a new one elsewhere? \
                         Until you answer nothing is lost. Afterwards the old disk is not used again, even if its \
                         machine comes back{about}",
                        o.label(),
                    ),
                    answers: answers.clone(),
                },
                // `replace` of the StatefulService is the other way: a new number with an empty disk.
                _ if seen.dead && answers.len() > 1 => Step::Ask {
                    code: "DataMissing".into(),
                    question: format!(
                        "the disk of {} was on a machine that is confirmed dead, and it belongs to a numbered copy. \
                         If the others still have the data, `kermanich operate StatefulService/<name> replace` begins \
                         a new number, which takes it from them. A copy that comes back with older data than the \
                         others can do harm, so answer this when they are lost as well{about}",
                        o.label(),
                    ),
                    answers: answers.clone(),
                },
                _ if let Some(why) = &stuck => not_coming(o, why, &about, answers.clone()),
                (_, Some("Missing")) if let Some(machine) = &seen.too_old => Step::Ask {
                    code: "DataMissing".into(),
                    question: format!(
                        "the disk of {} cannot be found on {machine}, and the agent there is too old to begin again with \
                         an empty one. Bring it up to date, and then answer `look-again`. Nothing was made or deleted",
                        o.label()
                    ),
                    answers: vec!["look-again".into()],
                },
                (_, Some("Missing")) => Step::Ask {
                    code: "DataMissing".into(),
                    question: format!(
                        "the disk of {} cannot be found: {}. Create a new one? Until you answer nothing is lost. \
                         If the old disk is found before the new one is made, it is used, and none is made. Afterwards \
                         it is not used again, and nothing deletes it{about}",
                        o.label(),
                        seen.text,
                    ),
                    answers: answers.clone(),
                },
                _ if seen.key_missing => Step::Ask {
                    code: "KeyMissing".into(),
                    question: format!(
                        "the disk of {} is encrypted, and the secret store has no key for it. Nothing was \
                         changed on the disk. Restore the secret store from a backup, then look again?",
                        o.label()
                    ),
                    answers: vec!["look-again".into()],
                },
                _ if bytes(o) > seen.bytes => change("grow", Value::Null),
                _ if rule(o).map(|r| (r.every, r.keep)) != seen.rule => {
                    set_rule(o, seen.rule, !seen.snapshots.is_empty())
                }
                _ if s.operation.as_deref() == Some("snapshot") => {
                    change("snapshot", Value::map([("at", ((s.now / 1000) as i64).into())]))
                }
                (_, Some("Ready")) => Step::Settled { recheck_seconds: 3600 },
                _ => busy(),
            }
        };
        let code = if let Step::Ask { code, .. } = &step { code.as_str() } else { "" };
        let answer = s.answers.get(code).map(String::as_str);
        let step = match (step, answer) {
            (ask @ Step::Ask { .. }, Some(a)) => answer_of(ask, a),
            (s, _) => s,
        };
        let ready = matches!(step, Step::Settled { .. });
        let mut n = next(s, step);
        if hurry || o.engine_state != Value::Null {
            set(&mut n.engine_state, "hurry", (hurry && retiring(s)).into());
        }
        note_stuck(&mut n, since);
        if seen.known {
            set(&mut n.status, "node", seen.node.as_str().into());
            set(&mut n.status, "state", said.unwrap_or("Working").into());
            if let Some(e) = seen.encrypted {
                set(&mut n.status, "encrypted", e.into());
            }
            let all: Vec<Value> = seen.snapshots.iter().rev().map(|t| time(*t).into()).collect();
            if !all.is_empty() || n.status.get("snapshots").is_some() {
                set(&mut n.status, "snapshots", Value::List(all));
            }
            if let Some(t) = &seen.trim {
                set(&mut n.status, "trim", trimmed(t).into());
            }
            let note = match said {
                _ if seen.no_snapshots && rule(o).is_some() => {
                    "the agent on its node is too old for snapshots".into()
                }
                Some("Ready") => seen.text.clone(),
                _ => String::new(),
            };
            if !note.is_empty() || n.status.get("note").is_some() {
                set(&mut n.status, "note", note.into());
            }
        }
        if ready {
            n.connection = Some(one_role(BTreeMap::new()));
        }
        n
    }
    fn act_on_disk<'a>(&'a self, c: &'a Context, p: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            if super::aws::is_class(&p.subject.object) {
                return super::aws::volume::act(c, p).await;
            }
            if super::ceph::is_class(&p.subject.object) {
                return super::ceph::act(c, p).await;
            }
            if pool::of_namespace(&c.db.view(), &p.subject.object.namespace).is_some_and(|e| !e.kept) {
                return pool::disk::act(c, p).await;
            }
            let o = &p.subject.object;
            let exists = |first, key: &Option<VersionRef>| VolumeWant::Exists {
                bytes: bytes(o),
                filesystem: filesystem(o),
                first,
                key: key.clone(),
                snapshots: rule(o),
                take: 0,
                from: None,
                backup: None,
                anew: None,
            };
            let step = p.call.step.as_str();
            if step == "forget-key" {
                let ask = Request::Forget { what: vec![key_of(o)], permit: p.token.clone() };
                return match c.courier.ask(ask).await {
                    Ok(_) => super::done(),
                    Err(fault) => Outcome::Refused { fault, permanent: false },
                };
            }
            // Somebody has made it meanwhile. It may have data, and gets no other key.
            if step == "create" && c.db.view().row::<VolumeRow>(o.id.as_str()).is_some() {
                return super::done();
            }
            // A core or an agent of the release before would make a disk that is not encrypted, without a word.
            // The key is there before anything names it. To ask again for the same one changes nothing.
            let anew = is_anew(step);
            let key = ((step == "create" || anew) && c.db.view().format() >= 2).then(|| key_of(o));
            if let Some(what) = key.clone() {
                let keys = vec![("key".into(), Recipe::Bytes(KEY_BYTES))];
                if let Err(fault) = c.courier.ask(Request::Generate { what, keys }).await {
                    return Outcome::Refused { fault, permanent: false };
                }
            }
            if step == "create" {
                return write(c, |v, tx| {
                    if v.row::<VolumeRow>(o.id.as_str()).is_some() {
                        return Ok(());
                    }
                    let mut want = exists(true, &key);
                    let begin = match source(&o.spec) {
                        None => None,
                        Some(Err(why)) => return Err(refused("SnapshotMissing", format!("`from` {why}"))),
                        Some(Ok(s)) if s.backup => {
                            let b = find_backup(v, o, &v.path(&o.namespace), &s)
                                .map_err(|why| refused("SnapshotMissing", why))?;
                            if let VolumeWant::Exists { backup, .. } = &mut want {
                                *backup = Some(b);
                            }
                            None
                        }
                        Some(Ok(Source { label, at, .. })) => {
                            let r = find_snapshot(v, &o.namespace, &label, at)
                                .map_err(|why| refused("SnapshotMissing", why))?;
                            if lacks(v, &r.node, SNAPSHOTS) {
                                let text = "the agent on the node of the snapshot is too old for this";
                                return Err(refused("NotSupported", text));
                            }
                            if let VolumeWant::Exists { from, .. } = &mut want {
                                *from = Some(SnapshotSource { volume: r.volume, at, key: r.key });
                            }
                            Some(r.node)
                        }
                    };
                    let node = place(c, v, o, tx.now, key.is_some(), begin, want.backup())?;
                    let disk = Amounts::from([(Counted::Disk, bytes(o))]);
                    limits::take(v, tx, &o.namespace, &disk, 1)?;
                    tx.put(VolumeRow {
                        rev: 0,
                        volume: o.id.clone(),
                        node,
                        order: 1,
                        want,
                        state: None,
                        text: String::new(),
                        trashed_at: 0,
                        holder: None,
                        key: key.clone(),
                        encrypted: None,
                        snapshots: vec![],
                        closed_for: None,
                        closed: None,
                        copies: None,
                        trim: None,
                        cloud: None,
                    });
                    Ok(())
                })
                .await;
            }
            let want = match step {
                "grow" | "undelete" | "look-again" | "set-snapshots" | "snapshot" => None,
                _ if anew => {
                    let mut want = exists(true, &key);
                    if let VolumeWant::Exists { anew, .. } = &mut want {
                        *anew = match decision(p) {
                            Ok(d) => d,
                            Err(refused) => return refused,
                        };
                    }
                    Some(want)
                }
                "trash" => Some(VolumeWant::Trashed),
                "destroy" => Some(VolumeWant::Destroyed),
                s => return refused("Bug", format!("unknown step {s}")),
            };
            write(c, |v, tx| {
                let row = v.row::<VolumeRow>(o.id.as_str());
                // `first` stays true until the node has once had the disk.
                let old = row.as_ref().and_then(|r| r.key.clone());
                let mut order = want.clone().unwrap_or_else(|| exists(first(v, &o.id), &old));
                if anew && let VolumeWant::Exists { backup, .. } = &mut order {
                    *backup = of_answer(v, o, p)?;
                }
                // What it begins with is not forgotten before it is there. Else it would begin empty.
                if want.is_none()
                    && let VolumeWant::Exists { take, from, backup, snapshots, anew, .. } = &mut order
                    && let Some(VolumeWant::Exists { take: t, from: f, backup: b, snapshots: s, anew: a, .. }) =
                        row.as_ref().map(|r| &r.want)
                {
                    // Nor is the decision of a person, if the node has not heard it yet. It counts only once there.
                    (*take, *from, *backup, *anew) = (*t, f.clone(), b.clone(), a.clone());
                    // To keep less may need a person, and no other step does it along the way.
                    if step != "set-snapshots" {
                        *snapshots = s.clone();
                    }
                    if step == "snapshot" {
                        *take =
                            (*t).max(p.call.request.get("at").and_then(Value::as_int).unwrap_or(0) as u64);
                    }
                }
                if step == "snapshot"
                    && let Some(r) = &row
                {
                    if lacks(v, &r.node, SNAPSHOTS) {
                        return Err(refused(
                            "NotSupported",
                            "the agent on its node is too old for snapshots",
                        ));
                    }
                    if let Some(used) = c.nodes.pool_used(&r.node).filter(|used| *used >= CROWDED) {
                        let text = format!("the disk of its node is {used} % full, so there is no snapshot");
                        return Err(refused_until("NoRoom", text, MORE_DISK));
                    }
                }
                // This call was carried out before, and only its end was not written down.
                if anew
                    && let (VolumeWant::Exists { anew: now, .. }, Some(VolumeWant::Exists { anew: old, .. })) =
                        (&order, row.as_ref().map(|r| &r.want))
                    && now == old
                {
                    return Ok(());
                }
                // It was found after all. Nothing is given up for that.
                if anew
                    && let Some(r) = &row
                    && let Some((order, is)) = r.state
                    && (order, is_dead(v, &r.node)) == (r.order, false)
                    && found_after_all(&r.want, is)
                {
                    return Ok(());
                }
                let Some(mut r) =
                    row.filter(|r| r.want != order || step == "look-again" || is_dead(v, &r.node))
                else {
                    return Ok(());
                };
                if matches!(order, VolumeWant::Trashed | VolumeWant::Destroyed)
                    && let Some(h) = r.holder.as_ref().and_then(|h| v.copy(h)).filter(|h| !h.is_over())
                {
                    return Err(refused(
                        "VolumeInUse",
                        format!("the copy {} still writes to it", h.id.short()),
                    ));
                }
                if let (VolumeWant::Exists { bytes: new, .. }, VolumeWant::Exists { bytes: old, .. }) =
                    (&order, &r.want)
                    && new > old
                    && c.nodes.without_room(new - old, |n| coming(v, n)).contains(&r.node)
                {
                    let text = "the disk of its node has no room for a larger volume";
                    return Err(refused_until("NoRoom", text, MORE_DISK));
                }
                if let (VolumeWant::Exists { bytes: new, .. }, VolumeWant::Exists { bytes: old, .. }) =
                    (&order, &r.want)
                    && new > old
                {
                    let more = Amounts::from([(Counted::Disk, new - old)]);
                    limits::take(v, tx, &o.namespace, &more, 1)?;
                }
                // Its machine is gone for good, and a person said that a new one may take its place.
                if anew && is_dead(v, &r.node) {
                    let node = place(c, v, o, tx.now, key.is_some(), None, order.backup())?;
                    (r.node, r.state, r.holder) = (node, None, None);
                    r.snapshots.clear();
                } else if anew
                    && let Some(b) = order.backup()
                    && let Some(n) = v.row::<NodeRow>(r.node.as_str()).filter(|n| n.hello.memory_bytes < b.needs())
                {
                    let (name, has) = (n.hello.name, room(n.hello.memory_bytes));
                    let text = format!(
                        "{}, and {name}, where the volume is, has {has}. A new Volume with `from:` can go to a \
                         larger machine",
                        needs_memory(b)
                    );
                    return Err(refused("NoMemory", text));
                }
                if anew {
                    stop_users(v, tx, &r);
                    // What was said about the old one says nothing about the new one: see `first`.
                    r.state = None;
                }
                if anew && key.is_some() {
                    if let Some(no) = cannot_encrypt(v).iter().find(|(id, _)| *id == r.node) {
                        return Err(refused("CannotEncrypt", needs_program(&no.1)));
                    }
                    (r.key, r.encrypted) = (key.clone(), None);
                }
                r.order += 1;
                if order == VolumeWant::Trashed {
                    r.trashed_at = tx.now;
                }
                r.want = order;
                tx.put(r);
                Ok(())
            })
            .await
        })
    }
}
/// What goes to the machine of a volume. `None`: nothing, because its agent is too old for it.
pub fn order(v: &View, r: &VolumeRow) -> Option<VolumeWant> {
    // It would not see that line, and make an empty disk.
    if r.want.backup().is_some() && !crate::nodes::knows(v, &r.node, BACKS_UP) {
        return None;
    }
    if super::ceph::has(r) { super::ceph::order(v, r) } else { super::aws::volume::order(v, r) }
}
/// Can this volume be used from another machine, and is there one for it and its program?
pub fn can_move(c: &Context, v: &View, id: &Id, now: u64) -> bool {
    super::aws::volume::can_move(c, v, id, now) || super::ceph::can_move(c, v, id, now)
}
/// Before a disk that can move leaves its machine: the machine throws its key away then, and the next one gets it from
/// the secret store. If the store has lost it, the disk stays, because nobody could ever open it again. Only a clear
/// "it is there" counts.
pub async fn may_leave(c: &Context, o: &Object) -> Result<(), Outcome> {
    let v = c.db.view();
    let Some(r) = v.row::<VolumeRow>(o.id.as_str()) else { return Ok(()) };
    let begins =
        matches!(r.want, VolumeWant::Attached { first: true, .. } | VolumeWant::Image { first: true, .. });
    let (Some(what), Some(m)) = (&r.key, v.row::<MachineRow>(r.node.as_str())) else { return Ok(()) };
    // Nothing is on it yet, or what the machine had is gone with it.
    if begins || m.gone() {
        return Ok(());
    }
    let (o, m) = (o.label(), &m.name);
    let back = format!("start {m} if it is off, and `kermanich node undrain {m}` if it is drained");
    match c.courier.ask(Request::Exists { what: what.clone() }).await {
        Ok(Reply::Exists(true)) => Ok(()),
        Ok(Reply::Exists(false)) => Err(refused(
            "KeyOnlyThere",
            format!(
                "the secret store has lost the key of {o}. Only {m} may still have it, so the disk stays there: do \
                 not install {m} again and do not remove it. To let the program run there again, {back}. Then copy \
                 the files to a new volume. If {m} never comes back, the files are lost: `kermanich node \
                 confirm-dead {m}`"
            ),
        )),
        _ => Err(refused(
            "CannotTell",
            format!(
                "the secret store does not say whether it has the key of {o}, so the disk stays on {m} until it \
                 does: `kermanich doctor`. If that takes long, let the program run there again: {back}"
            ),
        )),
    }
}
fn is_dead(v: &View, node: &Id) -> bool {
    v.row::<MachineRow>(node.as_str()).is_some_and(|m| m.gone())
}
fn machine(v: &View, node: &Id) -> String {
    v.row::<MachineRow>(node.as_str()).map_or_else(|| "its machine".into(), |m| m.name)
}
fn lacks(v: &View, node: &Id, feature: &str) -> bool {
    v.row::<NodeRow>(node.as_str()).is_some_and(|n| !n.hello.features.iter().any(|f| f == feature))
}
/// Nodes whose agent is too old for encrypted volumes, or that lack the program for it.
fn cannot_encrypt(v: &View) -> Vec<(Id, String)> {
    let all = v.rows::<NodeRow>("").into_iter().filter(|n| !n.hello.features.iter().any(|f| f == ENCRYPTS));
    all.map(|n| (n.hello.node, n.hello.name)).collect()
}
fn needs_program(name: &str) -> String {
    format!(
        "{name} cannot encrypt volumes. Run `apt install cryptsetup-bin` there, bring its agent up to date, \
         and then run `systemctl restart kermanich-node`"
    )
}
/// `begin`: the node with the snapshot that it begins with.
pub(crate) fn place(
    c: &Context,
    v: &View,
    o: &Object,
    now: u64,
    encrypted: bool,
    begin: Option<Id>,
    backup: Option<&BackupSource>,
) -> Result<Id, Outcome> {
    let mut near = Near::of(v, o)?;
    if let Some(n) = begin {
        if near.node.as_ref().is_some_and(|other| *other != n) {
            let text = "the snapshot is on another node than the other disks of the program that uses it";
            return Err(refused("NoNode", text));
        }
        near.node = Some(n);
    }
    let unable = if encrypted { cannot_encrypt(v) } else { vec![] };
    if let Some(no) = unable.iter().find(|(id, _)| near.node.as_ref() == Some(id)) {
        return Err(refused("CannotEncrypt", needs_program(&no.1)));
    }
    let whole = bytes(o) + if encrypted { LUKS_BYTES } else { 0 };
    let mut full = c.nodes.without_room(whole, |n| coming(v, n));
    full.extend(unable.iter().map(|(id, _)| id.clone()));
    let need = Need {
        cpu_milli: near.cpu_milli,
        memory: near.memory,
        node: near.node.as_ref(),
        avoid: &near.avoid,
        full: &full,
        spread: near.spread,
        processors: near.processors.clone(),
        ..Need::new(0, 0)
    };
    choose(c, need, backup, now).map_err(|why| match unable.first() {
        Some((_, name)) => refused("NoNode", format!("{why}. {}", needs_program(name))),
        None => refused_until("NoNode", why, MORE_MACHINES),
    })
}
/// A machine that has the memory to bring the backup back, too. Its program runs only after that, so it is not both.
pub fn choose(c: &Context, need: Need, backup: Option<&BackupSource>, now: u64) -> Result<Id, String> {
    // Taken once: it is a lock, and to ask for it again while we have it waits for ever.
    let loads = c.db.loads();
    let Some(b) = backup.filter(|b| b.needs() > need.memory) else {
        return loads.choose(&need, &[], 0, now);
    };
    let more = Need { memory: b.needs(), ..need.clone() };
    let r = loads.choose(&more, &[], 0, now);
    r.map_err(|why| match loads.choose(&need, &[], 0, now) {
        Ok(_) => format!("{}, and no machine that could have it has that now", needs_memory(b)),
        Err(_) => why,
    })
}
fn needs_memory(b: &BackupSource) -> String {
    format!("to bring its {} files back a machine needs {} of free memory", b.files, room(b.needs()))
}
/// Bytes of volumes that this node was told to make and has not answered for yet.
pub(crate) fn coming(v: &View, node: &Id) -> u64 {
    let open = v.rows::<VolumeRow>("").into_iter().filter(|r| r.node == *node && r.state.is_none());
    open.map(|r| if let VolumeWant::Exists { bytes, .. } = r.want { bytes } else { 0 }).sum()
}
/// Where a new disk belongs: beside the other disks of the program that will use it, where that
/// program has room, and for a copy with a number away from the others.
struct Near {
    node: Option<Id>,
    avoid: Vec<Id>,
    cpu_milli: u64,
    memory: u64,
    /// `Survives` is left out: a disk that lies badly is better than none.
    spread: Spread,
    /// Of the program: where its disk is, it has to run.
    processors: Vec<String>,
}
fn numbered(o: &Object) -> Option<u32> {
    o.name.rsplit_once('-').and_then(|(_, n)| n.parse().ok())
}
/// The program that uses a disk, the disks that have to be where this one is (with this one), and those of the
/// other numbers of the same set.
pub struct Company {
    pub user: Option<Object>,
    pub together: Vec<Object>,
    pub others: Vec<Object>,
}
impl Company {
    pub fn of(v: &View, o: &Object) -> Company {
        let set = v.owners(o).into_iter().filter_map(|i| v.object(&i)).find(|s| s.kind == "StatefulService");
        let (user, together, others): (Option<Object>, Vec<Object>, Vec<Object>) = match set {
            Some(s) => {
                let disks = v.children(&s.id).into_iter().filter(|c| c.kind == "Volume");
                let (a, b) = disks.partition(|c| numbered(c) == numbered(o));
                (Some(s), a, b)
            }
            None => {
                let user = v.users(o).into_iter().find(|u| super::is_workload(&u.kind));
                let uses = user.iter().flat_map(|u| crate::refs::uses(&u.kind, &u.spec));
                let disks = uses.filter(|u| u.1.starts_with("Volume/"));
                let all = disks.filter_map(|u| v.named(&o.namespace, &u.1)).collect();
                (user, all, vec![])
            }
        };
        Company { user, together, others }
    }
    /// One of a lower number that has no place yet. It comes first, so that they do not all go to one machine.
    pub fn before<'a>(&'a self, v: &View, o: &Object) -> Option<&'a Object> {
        let new = |x: &&Object| v.row::<VolumeRow>(x.id.as_str()).is_none();
        self.others.iter().filter(new).find(|x| numbered(x) < numbered(o))
    }
}
impl Near {
    fn of(v: &View, o: &Object) -> Result<Near, Outcome> {
        let all = Company::of(v, o);
        let row = |x: &Object| v.row::<VolumeRow>(x.id.as_str());
        let mut node = None;
        // Files on a server are on no node.
        let disks = |x: &&Object| x.id != o.id && x.state == o.state && shared(&x.spec).is_none();
        for x in all.together.iter().filter(disks) {
            match row(x) {
                // A disk on a dead machine holds nothing in place.
                Some(r) if is_dead(v, &r.node) => {}
                Some(r) => node = Some(r.node),
                // Two that are placed at the same moment must not go apart.
                None if x.id < o.id => {
                    return Err(refused("Waits", format!("{} is placed first", x.label())));
                }
                None => {}
            }
        }
        if node.is_none()
            && let Some(x) = all.before(v, o)
        {
            return Err(refused("Waits", format!("{} is placed first", x.label())));
        }
        let (user, others) = (all.user, all.others);
        let (cpu_milli, memory) = user.as_ref().map_or((0, 0), |u| size(&u.spec));
        Ok(Near {
            node,
            avoid: others.iter().filter_map(row).map(|r| r.node).collect(),
            cpu_milli,
            memory,
            processors: user.as_ref().map(crate::loads::processors).unwrap_or_default(),
            spread: user
                .map(|u| Spread { survives: Survives::Process, ..Spread::of(&u) })
                .unwrap_or_default(),
        })
    }
}
/// How long the files of a backup may not come before a person is asked whether there is another way.
pub const PATIENCE_MS: u64 = 30 * 60_000;
/// The steps that begin a lost volume again. Each has an answer of a person behind it, and counts once.
pub fn is_anew(step: &str) -> bool {
    matches!(step, "create-empty" | crate::histories::BACK)
}
/// It is being made with the files of its backup, because a person decided that.
pub fn begins_again(want: &VolumeWant) -> bool {
    matches!(
        want,
        VolumeWant::Exists { anew: Some(_), backup: Some(_), .. }
            | VolumeWant::Image { anew: Some(_), backup: Some(_), .. }
    )
}
/// While files of a backup come, only a whole disk is one that was found.
pub fn found_after_all(want: &VolumeWant, is: VolumeIs) -> bool {
    if want.backup().is_some() { is == VolumeIs::Ready } else { is != VolumeIs::Missing }
}
/// What a person said to a question with `DataMissing`. One that is not offered any more leaves the question.
pub fn answer_of(ask: Step, answer: &str) -> Step {
    let Step::Ask { answers, .. } = &ask else { return ask };
    // It names another moment than the one that is offered, or a newer backup came in between. `act` looks for it.
    let moment = crate::histories::moment_of(answer);
    let offers = |x: &String| x == answer || moment.is_some() && crate::histories::moment_of(x).is_some();
    match (answers.iter().any(offers), moment) {
        (true, Some(at)) => change(crate::histories::BACK, Value::map([("at", (at as i64).into())])),
        (true, None) => change(answer, Value::Null),
        (false, _) => ask,
    }
}
/// The backup that the answer of a person names. `None`: they said `create-empty`.
pub fn of_answer(v: &View, o: &Object, p: &Perform) -> Result<Option<BackupSource>, Outcome> {
    if p.call.step != crate::histories::BACK {
        return Ok(None);
    }
    let at = p.call.request.get("at").and_then(Value::as_int).unwrap_or(0) as u64;
    let found = crate::histories::own(v, &o.id, at).and_then(|(b, whole)| fits(v, o, b, whole));
    found.map(Some).map_err(|why| refused("BackupMissing", format!("{}: {why}", o.label())))
}
/// Since when the files of its backup do not come.
pub fn stuck_since(s: &Subject, filling: bool, said: Option<&str>, text: &str) -> Option<u64> {
    let stuck = filling && !retiring(s) && (said == Some("Failed") || text.starts_with(NOT_COMING));
    let before = s.object.engine_state.get("stuck").and_then(Value::as_int).filter(|t| *t > 0);
    stuck.then(|| before.map_or(s.now, |t| t as u64))
}
/// To answer begins the time anew.
pub fn note_stuck(n: &mut Next, since: Option<u64>) {
    let since = since.filter(|_| !matches!(n.step, Step::Call(_)));
    if since.is_some() || n.engine_state.get("stuck").is_some() {
        set(&mut n.engine_state, "stuck", (since.unwrap_or(0) as i64).into());
    }
}
pub fn not_coming(o: &Object, why: &str, about: &str, answers: Vec<String>) -> Step {
    let question = format!(
        "the files of the backup of {} do not come: {why}. It goes on trying by itself, and until then there is no \
         disk. Another way?{about}",
        o.label()
    );
    Step::Ask { code: "DataMissing".into(), question, answers }
}
/// The name of such an answer for a machine. It stays the same for every repeat of the call, and the next
/// answer brings another one.
pub fn decision(p: &Perform) -> Result<Option<Id>, Outcome> {
    if !is_anew(&p.call.step) {
        return Ok(None);
    }
    Id::parse(&p.token).map(Some).ok_or_else(|| refused("Bug", format!("`{}` is no ID", p.token)))
}
/// Copies that still use what is lost. A program can run on for ever without its disk, and until it ends its machine
/// makes nothing new. A person has given up what was there, so they end.
pub fn stop_users(v: &View, tx: &mut Tx, r: &VolumeRow) {
    let mine = |c: &CopyRow| c.volumes.contains(&r.volume) && !c.is_over() && c.stop.is_none();
    for c in v.placed(&r.node).into_iter().filter(mine) {
        let stop = Some("its disk was lost, and a new one takes its place".to_owned());
        tx.put(CopyRow { stop, ready: false, ..c });
    }
}
fn first(v: &View, id: &Id) -> bool {
    let r = v.row::<VolumeRow>(id.as_str());
    // One that failed was never there: the first `Ready` ends `first`.
    let never = |s: &Option<(u64, VolumeIs)>| s.as_ref().is_none_or(|s| s.1 == VolumeIs::Failed);
    r.is_none_or(|r| matches!(r.want, VolumeWant::Exists { first: true, .. }) && never(&r.state))
}
/// After the node has reported a disk, it is never created again by itself. But once a person has decided that a new
/// one takes its place, only the answer to the newest order says that it is there: a late `Ready` is about the one
/// that is lost, and would take the decision back. The person would be asked again. If that one is there after all, its
/// machine finds it and uses it, whatever stands here.
pub fn reported(r: &mut VolumeRow, order: u64, state: VolumeIs, text: &str) {
    let decided = matches!(
        &r.want,
        VolumeWant::Exists { first: true, anew: Some(_), .. }
            | VolumeWant::Attached { first: true, anew: Some(_), .. }
            | VolumeWant::Image { first: true, anew: Some(_), .. }
    );
    if state == VolumeIs::Ready && !(decided && order < r.order) {
        match &mut r.want {
            VolumeWant::Exists { first, from, backup, .. } => (*first, *from, *backup) = (false, None, None),
            VolumeWant::Attached { first, .. } | VolumeWant::Copy { first, .. } => *first = false,
            VolumeWant::Image { first, backup, .. } => (*first, *backup) = (false, None),
            // Its own key opens it from now on.
            VolumeWant::Captured { first, key_of, .. } => (*first, *key_of) = (false, None),
            _ => {}
        }
    }
    (r.state, r.text) = (Some((order, state)), text.into());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_ready_does_not_take_back_what_a_person_decided() {
        let row = |anew: Option<Id>| -> VolumeRow {
            serde_json::from_value(serde_json::json!({
                "volume": Id::fresh(), "node": Id::fresh(), "order": 5, "state": null, "text": "", "trashed_at": 0,
                "holder": null,
                "want": {"Exists": {"bytes": 1, "filesystem": "ext4", "first": true, "anew": anew}},
            }))
            .unwrap()
        };
        let begins = |r: &VolumeRow| matches!(r.want, VolumeWant::Exists { first: true, .. });
        let mut r = row(Some(Id::fresh()));
        reported(&mut r, 4, VolumeIs::Ready, "");
        assert!(begins(&r) && r.state == Some((4, VolumeIs::Ready)), "it is about the one that is lost");
        reported(&mut r, 5, VolumeIs::Ready, "");
        assert!(!begins(&r), "now it is there");
        // Without a decision any `Ready` means that there was a disk, and none is made in its place.
        let mut r = row(None);
        reported(&mut r, 4, VolumeIs::Ready, "");
        assert!(!begins(&r));
    }

    #[test]
    fn a_person_reads_what_a_trim_gave() {
        let t = |at, back, held, text: &str| trimmed(&Trimmed { at, back, held, text: text.into() });
        assert_eq!(t(0, 0, 0, ""), "not yet. Its machine does it once a week");
        assert_eq!(t(1_766_383_800, 12 << 30, 0, ""), "2025-12-22T06:10:00Z: 12 GiB came back");
        assert_eq!(
            t(1_766_383_800, 5 << 20, 3 << 29, "it hangs"),
            "2025-12-22T06:10:00Z: 5 MiB came back, 1.5 GiB are held by snapshots until they go. The last try did \
             not end: it hangs"
        );
    }
}
