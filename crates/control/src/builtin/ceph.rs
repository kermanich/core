//! `Volume` with the class `ceph`: an image in a Ceph cluster, which follows its program to any machine.
//!
//! The machine that gets the image takes it, and shuts the one before out if this order says so; see
//! `rbd.rs` in the agent. Here it is decided when it may say so, and when a copy counts as over:
//!
//! - A machine that answers gives the image back first, and nobody is shut out.
//! - For a lost machine another one is chosen first. Without one nothing is taken away.
//! - Only copies of a plain `Service` can lose their disk while they may still run. They do no harm then, but
//!   may go on answering from their memory. Whatever has a number, or must not run twice, waits for the proof
//!   that its machine is off.
//! - The old copy counts as over when the new machine says that it has the image.
use super::{
    Context, aws, call, change, done, next, one_role, refused, retiring, service, set, volume as local, wait,
    write,
};
use crate::{
    compile::size,
    db::{CloudDisk, CopyRow, Tx, View, VolumeRow},
    histories,
    limits::{self, Amounts},
    loads::{Need, Spread, Survives},
    nodes::{self, MachineRow, NodeState},
    storage,
};
use kermanich_model::{Id, Loss, Object, Value};
use kermanich_proto::{
    Fault,
    backup::BackupSource,
    cluster::Counted,
    engine::{Effect, Next, Outcome, Perform, Step, Subject},
    node::{CEPH, ENCRYPTS, SnapshotSource, TAKEN, TakeOver, VolumeIs, VolumeWant},
    secrets::{Recipe, Request, VersionRef},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// How long a machine has to be lost before its image is taken. With the 30 s until it counts as lost it is a
/// minute, as for copies with a number.
const PATIENCE_MS: u64 = 30_000;
/// Two keys of 256 bits, as for local disks.
const KEY_BYTES: u32 = 64;
/// The code of a volume whose image another machine took while a program here still runs.
pub const TAKEN_CODE: &str = "DiskTaken";
/// More orders than a core can have forgotten.
const FAR: u64 = 1_000_000;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Seen {
    /// There is a row.
    known: bool,
    machine: String,
    released: bool,
    /// The image is being deleted.
    ending: bool,
    /// What the machine said about the last order.
    state: Option<String>,
    pub(crate) text: String,
    bytes: u64,
    trashed_at: u64,
    has_key: bool,
    /// The copy that may still write.
    holder: Option<String>,
    /// Why no copy can run where the volume is now.
    unfit: Option<String>,
    /// Nobody waits for an answer of the machine any more.
    lost: bool,
    /// Why the image cannot be taken from the lost machine without a proof that it is off.
    keeps: Option<String>,
    /// The settings of the cluster are others than in the last order.
    changed: bool,
    /// Why the cluster cannot be used.
    broken: Option<String>,
    /// When its snapshots were made, as the machine said last.
    #[serde(default)]
    snapshots: Vec<u64>,
    /// `every` and `keep` as the machine has them.
    #[serde(default)]
    rule: Option<(u64, u64)>,
    /// As for a local disk.
    #[serde(default)]
    filling: bool,
}

pub fn is_class(o: &Object) -> bool {
    o.spec.get("class").and_then(Value::as_text) == Some("ceph")
}
fn cluster(o: &Object) -> &str {
    o.spec.get("ceph.cluster").and_then(Value::as_text).unwrap_or("main")
}
pub fn has(r: &VolumeRow) -> bool {
    r.cloud.as_ref().is_some_and(|c| c.ceph.is_some())
}
/// The login that the machine of this volume needs.
pub fn login(r: &VolumeRow) -> Option<VersionRef> {
    match &r.want {
        VolumeWant::Image { is, .. } | VolumeWant::ImageGone { is, .. } => Some(is.login.clone()),
        _ => None,
    }
}
fn said(r: &VolumeRow) -> Option<VolumeIs> {
    r.state.filter(|(order, _)| *order == r.order).map(|(_, s)| s)
}
/// What goes to the machine. `None`: nothing, because its agent does not know such volumes.
pub fn order(v: &View, r: &VolumeRow) -> Option<VolumeWant> {
    let released = r.cloud.as_ref().is_some_and(|c| c.released);
    nodes::knows(v, &r.node, CEPH).then(|| if released { VolumeWant::Released } else { r.want.clone() })
}

// ---- when a machine may lose an image ----

fn lost(m: Option<&MachineRow>, now: u64) -> bool {
    m.is_none_or(|m| {
        m.blocked.is_some() || m.dead.is_some() || m.state == NodeState::Lost && m.since + PATIENCE_MS <= now
    })
}
/// What the next machine may do with the lock of this one.
fn over(m: Option<&MachineRow>) -> TakeOver {
    match m {
        Some(m) if m.dead.is_some() && !m.barred() => TakeOver::Off,
        _ => TakeOver::ShutOut,
    }
}
/// Does the storage alone settle it for this copy? Then it does not need the proof that its machine is off.
/// `Err`: why not.
pub fn frees(v: &View, c: &CopyRow) -> Result<(), String> {
    let Some(o) = v.object(&c.workload) else { return Err("nobody knows what it belongs to".into()) };
    let its = |i: &Id| v.row::<VolumeRow>(i.as_str());
    match () {
        () if o.kind != "Service" || c.run.is_some() || c.slot.is_some() => {
            Err(format!("a copy of {} must not run twice", o.label()))
        }
        () if service::one_only(&o) => Err(format!("{} has `oneVersionOnly`", o.label())),
        () if !c.volumes.iter().all(|i| its(i).is_some_and(|r| has(&r))) => {
            Err(format!("another disk of {} cannot leave the machine", o.label()))
        }
        () => Ok(()),
    }
}
/// Copies on the machine of this volume that use it.
fn using(v: &View, r: &VolumeRow) -> Vec<CopyRow> {
    v.placed(&r.node).into_iter().filter(|c| c.volumes.contains(&r.volume)).collect()
}
fn keeps(v: &View, r: &VolumeRow) -> Option<String> {
    using(v, r).iter().find_map(|c| frees(v, c).err())
}
/// The new machine has the image. Copies on others that have lost all their disks count as over from now on.
pub fn moved(v: &View, tx: &mut Tx, r: &VolumeRow) {
    let has_it = |x: &VolumeRow| {
        x.cloud.as_ref().is_some_and(|c| c.ceph.is_some() && !c.released) && said(x) == Some(VolumeIs::Ready)
    };
    if !has_it(r) {
        return;
    }
    let all = v.rows::<CopyRow>("").into_iter().filter(|c| c.volumes.contains(&r.volume) && !c.is_over());
    for c in all {
        // `r` is newer than what the store has.
        let gone = |i: &Id| match *i == r.volume {
            true => r.node != c.node,
            false => v.row::<VolumeRow>(i.as_str()).is_some_and(|x| x.node != c.node && has_it(&x)),
        };
        if frees(v, &c).is_err() || !c.volumes.iter().all(gone) {
            continue;
        }
        // If the machine comes back with the program, it is told to stop it.
        if let Some(mut m) = v.row::<MachineRow>(c.node.as_str())
            && !m.over.contains(&c.id)
        {
            m.over.push(c.id.clone());
            tx.put(m);
        }
        let (reason, text) = ("CutOff".into(), "its disk is on another machine now".into());
        tx.put(CopyRow { lost: true, ready: false, reason, text, ..c });
    }
}

// ---- where it goes ----

/// Where the snapshot is that a new volume begins with: the machine copies it from one image into the other, so it
/// has to have both. `None`: it has its content already, or begins empty. `Err`: nobody has the snapshot now.
fn begins(v: &View, r: &VolumeRow) -> Result<Option<Id>, String> {
    let VolumeWant::Image { first: true, from: Some(f), .. } = &r.want else { return Ok(None) };
    match v.row::<VolumeRow>(f.volume.as_str()) {
        None => Err("the volume of the snapshot that it begins with is gone".into()),
        Some(of) if of.cloud.as_ref().is_some_and(|c| c.released) => {
            Err("the volume of the snapshot that it begins with is on its way to another machine".into())
        }
        Some(of) => Ok(Some(of.node)),
    }
}
/// `begin`: the only machine that can have it.
fn place(
    c: &Context,
    v: &View,
    o: &Object,
    now: u64,
    begin: Option<Id>,
    backup: Option<&BackupSource>,
) -> Result<MachineRow, Outcome> {
    let (mut able, mut why) = (vec![], BTreeSet::new());
    let all = nodes::machines(v);
    for m in &all {
        let no = match m.free(now) {
            _ if !nodes::knows(v, &m.node, CEPH) => {
                "has no Ceph: `apt install ceph-common`, then `systemctl restart kermanich-node`".into()
            }
            _ if !nodes::knows(v, &m.node, ENCRYPTS) => {
                "cannot encrypt volumes: `apt install cryptsetup-bin`, then `systemctl restart kermanich-node`"
                    .into()
            }
            Err(why) => why,
            Ok(()) => {
                able.push(m.node.clone());
                continue;
            }
        };
        why.insert(format!("{} {no}", m.name));
    }
    if able.is_empty() {
        let why = match why.is_empty() {
            true => "no node has joined yet".into(),
            false => format!("no machine can have it: {}", why.into_iter().collect::<Vec<_>>().join("; ")),
        };
        return Err(refused("NoNode", why));
    }
    if let Some(n) = begin.as_ref().filter(|n| !able.contains(n)) {
        let m = v.row::<MachineRow>(n.as_str()).map_or("its machine".into(), |m| m.name);
        return Err(refused(
            "NoNode",
            format!("the snapshot is on {m}, which cannot have another volume now"),
        ));
    }
    let beside = match aws::volume::beside(v, o) {
        Some((n, true)) if begin.as_ref().is_some_and(|b| *b != n) => {
            let why = "the snapshot is on another machine than a local disk of the program that uses it";
            return Err(refused("DisksApart", why));
        }
        _ if begin.is_some() => begin,
        Some((n, _)) if able.contains(&n) => Some(n),
        Some((_, true)) => {
            let why = "a local disk of the same program is on a machine that cannot have this one";
            return Err(refused("DisksApart", why));
        }
        // It moves as well, and then the two meet.
        _ => None,
    };
    let full: Vec<Id> = all.into_iter().map(|m| m.node).filter(|n| !able.contains(n)).collect();
    let all = local::Company::of(v, o);
    let row = |x: &Object| v.row::<VolumeRow>(x.id.as_str());
    if let Some(x) = all.before(v, o).filter(|_| beside.is_none() && row(o).is_none()) {
        return Err(refused("Waits", format!("{} is placed first", x.label())));
    }
    let avoid: Vec<Id> = all.others.iter().filter_map(row).map(|r| r.node).collect();
    let (cpu_milli, memory) = all.user.as_ref().map_or((0, 0), |u| size(&u.spec));
    // `survives` is left out, as for local disks: one that lies badly is better than none.
    let spread = all.user.as_ref().map(|u| Spread { survives: Survives::Process, ..Spread::of(u) });
    let need = Need {
        node: beside.as_ref(),
        full: &full,
        avoid: &avoid,
        spread: spread.unwrap_or_default(),
        processors: all.user.as_ref().map(crate::loads::processors).unwrap_or_default(),
        ..Need::new(cpu_milli, memory)
    };
    let node = local::choose(c, need, backup, now).map_err(|why| refused("NoNode", why))?;
    v.row::<MachineRow>(node.as_str()).ok_or_else(|| refused("NoNode", "the machine has just gone"))
}
/// Is there another machine for it and its program?
pub fn can_move(c: &Context, v: &View, id: &Id, now: u64) -> bool {
    let (Some(r), Some(o)) = (v.row::<VolumeRow>(id.as_str()), v.object(id)) else { return false };
    let Ok(begin) = begins(v, &r) else { return false };
    has(&r) && place(c, v, &o, now, begin, r.want.backup()).is_ok_and(|m| m.node != r.node)
}

// ---- the controller ----

pub fn look(c: &Context, s: &Subject) -> Seen {
    let (v, o, now) = (c.db.view(), &s.object, c.db.world.now());
    let is = storage::image(&v, cluster(o));
    let broken = is.as_ref().err().cloned();
    let Some(r) = v.row::<VolumeRow>(o.id.as_str()) else { return Seen { broken, ..Seen::default() } };
    let m = v.row::<MachineRow>(r.node.as_str());
    let holder = r.holder.as_ref().and_then(|h| v.copy(h)).filter(|h| !h.is_over());
    let unfit = match &m {
        None => Some("its machine has been removed".to_owned()),
        Some(m) => m.open(now).err().map(|why| format!("{} {why}", m.name)),
    };
    let apart = || {
        let (n, _) = aws::volume::beside(&v, o).filter(|(n, _)| *n != r.node)?;
        let m = v.row::<MachineRow>(n.as_str())?;
        let able = m.free(now).is_ok() && nodes::knows(&v, &n, CEPH) && nodes::knows(&v, &n, ENCRYPTS);
        able.then(|| "another disk of its program is on another machine".to_owned())
    };
    // While nobody has the snapshot it stays where it is, and waits.
    let from = begins(&v, &r).ok().flatten().filter(|n| *n != r.node);
    let from = from.map(|_| "the snapshot that it begins with is on another machine".to_owned());
    let unfit = unfit.or_else(|| holder.is_none().then(|| from.or_else(apart)).flatten());
    let lost = lost(m.as_ref(), now);
    let (bytes, before, rule) = match &r.want {
        VolumeWant::Image { bytes, is, snapshots, .. } => {
            (*bytes, Some(is), snapshots.as_ref().map(|s| (s.every, s.keep)))
        }
        _ => (0, None, None),
    };
    Seen {
        known: true,
        machine: m.map(|m| m.name).unwrap_or_default(),
        released: r.cloud.as_ref().is_some_and(|c| c.released),
        ending: matches!(r.want, VolumeWant::ImageGone { .. }),
        state: said(&r).map(|s| format!("{s:?}")),
        bytes,
        trashed_at: r.trashed_at,
        has_key: r.key.is_some(),
        holder: holder.map(|h| h.id.short().to_owned()),
        unfit,
        lost,
        keeps: lost.then(|| keeps(&v, &r)).flatten(),
        changed: is.as_ref().is_ok_and(|is| before.is_some_and(|b| b != is)),
        text: super::newer::text(&v, &r),
        broken,
        snapshots: r.snapshots,
        rule,
        filling: local::begins_again(&r.want),
    }
}
pub fn decide(s: &Subject, seen: &Seen, backup: &crate::histories::Seen) -> Next {
    let o = &s.object;
    let hurry =
        o.engine_state.get("hurry") == Some(&true.into()) || s.operation.as_deref() == Some("destroy");
    let since = local::stuck_since(s, seen.filling, seen.state.as_deref(), &seen.text);
    let step = if retiring(s) { end(s, seen, hurry) } else { live(s, seen, backup, since) };
    let ready = matches!(step, Step::Settled { .. });
    let mut n = next(s, step);
    if hurry || o.engine_state != Value::Null {
        set(&mut n.engine_state, "hurry", (hurry && retiring(s)).into());
    }
    local::note_stuck(&mut n, since);
    if seen.known {
        let state = if seen.released { "Moving" } else { seen.state.as_deref().unwrap_or("Working") };
        set(&mut n.status, "node", seen.machine.as_str().into());
        set(&mut n.status, "state", state.into());
        if state == "Ready" {
            set(&mut n.status, "encrypted", true.into());
        }
        let all: Vec<Value> = seen.snapshots.iter().rev().map(|t| local::time(*t).into()).collect();
        if !all.is_empty() || n.status.get("snapshots").is_some() {
            set(&mut n.status, "snapshots", Value::List(all));
        }
        let note = if ready { seen.text.as_str() } else { "" };
        if !note.is_empty() || n.status.get("note").is_some() {
            set(&mut n.status, "note", note.into());
        }
    }
    if ready {
        n.connection = Some(one_role(BTreeMap::new()));
    }
    n
}
fn live(s: &Subject, seen: &Seen, backup: &crate::histories::Seen, stuck: Option<u64>) -> Step {
    let o = &s.object;
    let said = seen.state.as_deref();
    if !seen.known {
        return match &seen.broken {
            Some(why) => wait(60, why.clone()),
            None => call("create", Effect::Create, Loss::Nothing, Value::Null),
        };
    }
    if seen.trashed_at > 0 {
        return change("undelete", Value::Null);
    }
    if seen.released {
        if said == Some("Released") || seen.lost {
            return change("choose", Value::Null);
        }
        let why = if seen.text.is_empty() { "the image is being unmounted" } else { &seen.text };
        return wait(30, format!("{}: {why}", seen.machine));
    }
    if let Some(why) = &seen.unfit {
        return match (seen.lost, &seen.keeps, &seen.holder) {
            (true, Some(keeps), _) => wait(
                60,
                format!(
                    "{why}, and {keeps}. It goes on elsewhere when it is certain that {} is off: `kermanich node \
                     confirm-dead`, or its power control",
                    seen.machine
                ),
            ),
            (true, None, _) => change("take-over", Value::Null),
            (false, _, Some(h)) => wait(10, format!("{why}, and the copy {h} may still write")),
            (false, _, None) => change("release", Value::Null),
        };
    }
    let ask = |code: &str, question: String, answers: Vec<String>| {
        let ask = Step::Ask { code: code.into(), question, answers };
        match s.answers.get(code) {
            Some(a) => local::answer_of(ask, a),
            None => ask,
        }
    };
    let (answers, about) = backup.ways(&o.label(), true);
    match said {
        _ if stuck.is_some_and(|t| s.now >= t + local::PATIENCE_MS) => {
            let Step::Ask { code, question, answers } = local::not_coming(o, &seen.text, &about, answers)
            else {
                unreachable!("it is a question")
            };
            ask(&code, question, answers)
        }
        // Until the first answer nobody knows whether the image was ever complete.
        Some(_) if local::bytes(o) > seen.bytes || seen.changed => change("use", Value::Null),
        Some(_) if local::rule(o).map(|r| (r.every, r.keep)) != seen.rule => {
            local::set_rule(o, seen.rule, !seen.snapshots.is_empty())
        }
        Some("Ready") if s.operation.as_deref() == Some("snapshot") => {
            change("snapshot", Value::map([("at", ((s.now / 1000) as i64).into())]))
        }
        Some("Ready") => Step::Settled { recheck_seconds: 300 },
        Some("Missing") => {
            ask("DataMissing", format!("{}: {}. Create a new one?{about}", o.label(), seen.text), answers)
        }
        // The machine was not asked to let go. The number of our order was too low.
        Some("Released") => ask(
            "NewerOrder",
            format!(
                "the image of {} was given to a machine by a later order than this core knows, as after a restore \
                 of its store. Take it for {}? Whoever has it now is shut out, and a program there loses its disk",
                o.label(),
                seen.machine
            ),
            vec!["look-again".into(), "take-it".into()],
        ),
        // It goes on answering, and nothing that it writes stays.
        Some("Failed") if seen.text.contains(TAKEN) => Step::Failed(
            Fault::new(
                TAKEN_CODE,
                format!("{}: {}. A program there still runs with it", seen.machine, seen.text),
            )
            .fix("end that program: `copies: 0` for whoever uses the volume. Then you are asked who gets the image"),
        ),
        _ if seen.text.is_empty() => wait(60, "the machine is working on the image"),
        _ => wait(60, seen.text.clone()),
    }
}
fn end(s: &Subject, seen: &Seen, hurry: bool) -> Step {
    let o = &s.object;
    if !seen.known {
        return Step::Gone;
    }
    if seen.trashed_at == 0 {
        let undo = o.spec.get("keepAfterDelete").and_then(Value::as_text).unwrap_or("7d");
        let what = format!("everything on the disk. It can be undone for {undo}");
        return call("trash", Effect::Delete, Loss::Named(what), Value::Null);
    }
    if seen.ending {
        let forget = seen.has_key && !s.done.iter().any(|d| d.step == "forget-key");
        return match seen.state.as_deref() {
            Some("Destroyed" | "Missing") if forget => change("forget-key", Value::Null),
            Some("Destroyed" | "Missing") => Step::Gone,
            // A person has signed it, and it says the same for another machine.
            _ if seen.unfit.is_some() => change("go-on", Value::Null),
            _ if seen.text.is_empty() => wait(30, "the image is being deleted"),
            _ => wait(30, seen.text.clone()),
        };
    }
    let until = seen.trashed_at + local::keep_for(o);
    if s.now < until && !hurry {
        let days = (until - s.now).div_ceil(86_400_000);
        let why = format!("the image is kept for {days} more days: `kermanich undelete {}`", o.label());
        return wait(((until - s.now) / 1000).clamp(1, 3600), why);
    }
    if seen.state.as_deref() != Some("Released") && !seen.lost {
        return wait(30, format!("{}: the image is being unmounted. {}", seen.machine, seen.text));
    }
    let what = Loss::Named("everything on the disk, for good".into());
    call("destroy", Effect::Delete, what, Value::Null)
}

fn key_of(o: &Object) -> VersionRef {
    VersionRef { namespace: o.namespace.clone(), secret: o.id.clone(), version: 1 }
}
fn in_use(v: &View, r: &VolumeRow) -> Result<(), Outcome> {
    using(v, r).first().map_or(Ok(()), |h| {
        Err(refused("VolumeInUse", format!("the copy {} still writes to it", h.id.short())))
    })
}
pub async fn act(c: &Context, p: &Perform) -> Outcome {
    let o = &p.subject.object;
    let step = p.call.step.as_str();
    if step == "forget-key" {
        return match c.courier.ask(Request::Forget { what: vec![key_of(o)], permit: p.token.clone() }).await {
            Ok(_) => done(),
            Err(fault) => Outcome::Refused { fault, permanent: false },
        };
    }
    if matches!(step, "release" | "take-over" | "take-it")
        && let Err(stays) = local::may_leave(c, o).await
    {
        return stays;
    }
    // Somebody has made it meanwhile. It may have data, and gets no other key.
    if step == "create" && c.db.view().row::<VolumeRow>(o.id.as_str()).is_some() {
        return done();
    }
    let renews = local::is_anew(step);
    if step == "create" || renews {
        // The key is there before anything names it. To ask again for the same one changes nothing.
        let keys = vec![("key".into(), Recipe::Bytes(KEY_BYTES))];
        if let Err(fault) = c.courier.ask(Request::Generate { what: key_of(o), keys }).await {
            return Outcome::Refused { fault, permanent: false };
        }
    }
    let decision = match local::decision(p) {
        Ok(d) => d,
        Err(refused) => return refused,
    };
    write(c, |v, tx| {
        let is = storage::image(v, cluster(o)).map_err(|why| refused("NoStorage", why))?;
        let before = v.row::<VolumeRow>(o.id.as_str()).map(|r| r.want);
        // What it begins with is not forgotten before it is there. Else it would begin empty. To keep fewer
        // snapshots may need a person, and no other step does it along the way.
        let (rule, taken, begin, files, old_anew) = match before {
            Some(VolumeWant::Image { snapshots, take, from, backup, anew, .. }) => {
                (snapshots, take, from, backup, anew)
            }
            _ => (local::rule(o), 0, None, None, None),
        };
        if decision.is_some() && decision == old_anew {
            return Ok(()); // This call was carried out before, and only its end was not written down.
        }
        // The decision of a person goes along with every later order. The machine takes each one only once.
        let anew = decision.clone().or(old_anew);
        let want = |first, over| VolumeWant::Image {
            is: is.clone(),
            bytes: local::bytes(o),
            filesystem: o.spec.get("filesystem").and_then(Value::as_text).unwrap_or("ext4").into(),
            first,
            key: key_of(o),
            over,
            snapshots: rule.clone(),
            take: taken,
            from: begin.clone().filter(|_| first),
            backup: files.clone().filter(|_| first),
            anew: anew.clone().filter(|_| first),
        };
        let Some(old) = v.row::<VolumeRow>(o.id.as_str()) else {
            return if step == "create" { create(c, v, tx, o, want(true, TakeOver::No)) } else { Ok(()) };
        };
        let Some(CloudDisk { released, ceph: Some(name), .. }) = old.cloud.clone() else {
            return Err(refused("Bug", "a disk of another class has the class ceph"));
        };
        let mut r = old.clone();
        let mut cloud = CloudDisk { zone: String::new(), released, ceph: Some(name) };
        let m = v.row::<MachineRow>(old.node.as_str());
        let gone = lost(m.as_ref(), tx.now);
        let free = said(&old) == Some(VolumeIs::Released);
        let (first, before) = match &old.want {
            VolumeWant::Image { first, over, .. } => (*first, *over),
            _ => (false, TakeOver::No),
        };
        // Everything is looked at again: this was decided a moment ago.
        match step {
            "create" => return Ok(()),
            "release" | "trash" => {
                if step == "trash" {
                    if old.trashed_at > 0 {
                        return Ok(());
                    }
                    r.trashed_at = tx.now;
                }
                in_use(v, &old)?;
                (cloud.released, r.holder) = (true, None);
            }
            "undelete" => {
                r.trashed_at = 0;
                if let VolumeWant::ImageGone { .. } = old.want {
                    // Too late for the content, perhaps. The next machine says so, and a person decides.
                    (r.want, cloud.released) = (want(false, TakeOver::No), true);
                } else {
                    // The order to let go still stands, and so does the answer.
                    tx.put(r);
                    return Ok(());
                }
            }
            "choose" | "take-over" => {
                let due = if step == "choose" { released && (free || gone) } else { !released && gone };
                if !due || old.trashed_at > 0 {
                    return Ok(());
                }
                if let Some(why) = keeps(v, &old) {
                    return Err(refused("MayRunTwice", why));
                }
                let begin = begins(v, &old).map_err(|why| refused("SnapshotMissing", why))?;
                let to = place(c, v, o, tx.now, begin, r.want.backup())?;
                // From now on they never serve again, also if their machine comes back before the other one has it.
                for x in using(v, &old).into_iter().filter(|x| x.stop.is_none()) {
                    let stop = Some(format!("its disk goes to {}", to.name));
                    tx.put(CopyRow { stop, ready: false, ..x });
                }
                let how = if free { TakeOver::No } else { over(m.as_ref()) };
                (r.node, r.want, cloud.released) = (to.node, want(first, how), false);
                if let VolumeWant::Image { take, .. } = &mut r.want {
                    // The machine before was asked, and the next one would do it a second time.
                    *take = 0;
                }
            }
            "set-snapshots" | "snapshot" => {
                if released || old.trashed_at > 0 {
                    return Ok(());
                }
                let VolumeWant::Image { snapshots, take, .. } = &mut r.want else { return Ok(()) };
                if step == "snapshot" {
                    *take = (*take).max(p.call.request.get("at").and_then(Value::as_int).unwrap_or(0) as u64);
                } else {
                    *snapshots = local::rule(o);
                }
                if r.want == old.want {
                    return Ok(());
                }
            }
            "use" | "look-again" | "create-empty" | histories::BACK | "take-it" => {
                if released || old.trashed_at > 0 {
                    return Ok(()); // It is on its way elsewhere.
                }
                let VolumeWant::Image { bytes, .. } = &old.want else { return Ok(()) };
                // It was found after all, or nobody knows. Nothing is given up for that.
                if renews && said(&old).is_none_or(|is| local::found_after_all(&old.want, is)) {
                    return Ok(());
                }
                let files = local::of_answer(v, o, p)?;
                let more = local::bytes(o).saturating_sub(*bytes);
                if more > 0 {
                    limits::take(v, tx, &o.namespace, &Amounts::from([(Counted::Disk, more)]), 1)?;
                }
                let how = match (step, said(&old)) {
                    ("take-it", _) => TakeOver::ShutOut,
                    (_, Some(VolumeIs::Ready)) => TakeOver::No,
                    _ => before,
                };
                r.want = want(first || renews, how);
                if renews {
                    local::stop_users(v, tx, &old);
                    if let VolumeWant::Image { from, backup, .. } = &mut r.want {
                        (*from, *backup) = (None, files);
                    }
                    r.snapshots.clear();
                }
                r.order += if step == "take-it" { FAR } else { 0 };
            }
            "destroy" | "go-on" => {
                let ending = matches!(old.want, VolumeWant::ImageGone { .. });
                if old.trashed_at == 0 || ending != (step == "go-on") || !ending && !(free || gone) {
                    return Ok(());
                }
                in_use(v, &old)?;
                let over = match &old.want {
                    VolumeWant::ImageGone { over: TakeOver::No, .. } if gone => over(m.as_ref()),
                    VolumeWant::ImageGone { over, .. } => *over,
                    _ if free => TakeOver::No,
                    _ => over(m.as_ref()),
                };
                if m.is_none_or(|m| m.open(tx.now).is_err()) {
                    r.node = place(c, v, o, tx.now, None, None)?.node;
                }
                (r.want, cloud.released) = (VolumeWant::ImageGone { is, over }, false);
            }
            s => return Err(refused("Bug", format!("unknown step {s}"))),
        }
        r.order += 1;
        (r.state, r.text, r.cloud) = (None, String::new(), Some(cloud));
        tx.put(r);
        Ok(())
    })
    .await
}
fn create(c: &Context, v: &View, tx: &mut Tx, o: &Object, mut want: VolumeWant) -> Result<(), Outcome> {
    let begin = match local::source(&o.spec) {
        None => None,
        Some(Err(why)) => return Err(refused("SnapshotMissing", format!("`from` {why}"))),
        Some(Ok(s)) if s.backup => {
            let b = local::find_backup(v, o, &v.path(&o.namespace), &s)
                .map_err(|why| refused("SnapshotMissing", why))?;
            if let VolumeWant::Image { backup, .. } = &mut want {
                *backup = Some(b);
            }
            None
        }
        Some(Ok(local::Source { label, at, .. })) => {
            let r = local::find_snapshot(v, &o.namespace, &label, at)
                .map_err(|why| refused("SnapshotMissing", why))?;
            if !has(&r) {
                return Err(refused("SnapshotMissing", format!("{label} is not of the class ceph")));
            }
            if r.cloud.as_ref().is_some_and(|c| c.released) {
                return Err(refused("SnapshotMissing", format!("{label} is on its way to another machine")));
            }
            if let VolumeWant::Image { from, .. } = &mut want {
                *from = Some(SnapshotSource { volume: r.volume, at, key: None });
            }
            Some(r.node)
        }
    };
    let m = place(c, v, o, tx.now, begin, want.backup())?;
    limits::take(v, tx, &o.namespace, &Amounts::from([(Counted::Disk, local::bytes(o))]), 1)?;
    let ceph = Some(cluster(o).to_owned());
    tx.put(VolumeRow {
        rev: 0,
        volume: o.id.clone(),
        node: m.node,
        order: 1,
        want,
        state: None,
        text: String::new(),
        trashed_at: 0,
        holder: None,
        key: Some(key_of(o)),
        encrypted: None,
        snapshots: vec![],
        closed_for: None,
        closed: None,
        copies: None,
        trim: None,
        cloud: Some(CloudDisk { zone: String::new(), released: false, ceph }),
    });
    Ok(())
}

/// What a plan says once.
pub fn note(o: &Object) -> Option<String> {
    is_class(o).then(|| {
        format!(
            "{}: when its machine is lost, the disk is taken from it and the program starts elsewhere. The disk is \
             safe then. But the old program may go on for a while without it, and answer from its memory \
             whoever still reaches it. If that does harm, set `oneVersionOnly: true` on the Service: then it \
             waits until it is certain that the machine is off",
            o.label()
        )
    })
}
/// What this class cannot do, said in the plan and not after it.
pub fn check(v: &View, old: Option<&Object>, o: &Object) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![];
    let mut say = |at: &str, why: String| out.push((at.into(), why));
    let has = |k: &str| o.spec.get(k).is_some_and(|v| *v != Value::Null);
    if !is_class(o) {
        // The other half of this, from ceph to nothing, is refused by the definition.
        if has("ceph") {
            say("spec.ceph", "is only for the class ceph".into());
        }
        return out;
    }
    if v.format() < 2 {
        say("spec.class", "finish the upgrade first: `kermanich upgrade finish`".into());
    }
    if old.is_some_and(|old| !is_class(old)) {
        let why =
            "cannot be given to a volume that has its content elsewhere. Make a second Volume, and copy";
        say("spec.class", why.into());
    }
    if let Err(why) = storage::image(v, cluster(o)) {
        say("spec.ceph.cluster", format!("cannot be used: {why}"));
    }
    if o.spec.get("mode").and_then(Value::as_text) == Some("shared") {
        let why = "an image is for one machine at a time. Use the class ceph without `mode: shared`";
        say("spec.mode", why.into());
    }
    out
}
