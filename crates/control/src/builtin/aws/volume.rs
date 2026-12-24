//! `Volume` with the class `aws`: a disk of EBS, which follows its program to other machines of its zone.
//!
//! Two parts: the disk, and its attachment to one machine. The row says which machine that is, and whether
//! it may use the disk now. A disk leaves a machine in this order: no copy writes to it any more, the machine
//! is told to let go, the attachment goes, another machine is chosen, the disk is attached there. The
//! attachment goes only with a proof that the old machine cannot write: its agent says that it has let go,
//! or AWS says that the machine is stopped. The engine looks after that; see `machine`.
use super::{child, group, have, link, not_ready, part};
use crate::{
    builtin::{Context, call, change, done, next, one_role, refused, retiring, set, wait, write},
    builtin::{is_workload, volume as local},
    compile::size,
    db::{CloudDisk, Tx, View, VolumeRow},
    limits::{self, Amounts},
    loads::{Need, Spread},
    nodes::{self, MachineRow},
};
use kermanich_model::{Id, Loss, Object, State, Value, units};
use kermanich_proto::{
    Fault,
    cluster::Counted,
    engine::{Child, Effect, Machine, Next, Outcome, Perform, Step, Subject},
    node::{CoreAt, EBS, ENCRYPTS, LUKS_BYTES, VolumeIs, VolumeWant},
    secrets::{Recipe, Request, VersionRef},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const DISK: &str = "AWS::EC2::Volume";
pub const ATTACHMENT: &str = "AWS::EC2::VolumeAttachment";
/// Labels by which a person says that a machine is one of EC2. Nothing else makes it ours: a wrong one could
/// stop the machine of somebody else.
pub const INSTANCE: &str = "ec2-instance";
/// How many disks it takes beside its own, if that is not the usual number.
pub const DISKS: &str = "ec2-disks";
/// EBS user guide, "Instance volume limits": most types share 28 places between disks and network cards, and
/// the disk of the system needs one too. AWS refuses what is too much, so this only has to be careful.
const USUAL_DISKS: usize = 20;
const GIB: u64 = 1 << 30;
/// Two keys of 256 bits, as for local disks.
const KEY_BYTES: u32 = 64;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Seen {
    /// There is a row.
    known: bool,
    machine: String,
    instance: String,
    zone: String,
    /// A name for the disk on its machine that no other disk there has.
    device: String,
    released: bool,
    /// What the machine said about the last order.
    state: Option<String>,
    pub(crate) text: String,
    /// The disk that the machine was told to use.
    disk: String,
    bytes: u64,
    trashed_at: u64,
    has_key: bool,
    /// The copy that may still write.
    holder: Option<String>,
    /// Why no copy can run where the disk is now.
    unfit: Option<String>,
    /// The machine cannot answer.
    silent: bool,
}

fn instance(m: &MachineRow) -> Option<&str> {
    m.labels.get(INSTANCE).map(String::as_str).filter(|i| i.starts_with("i-"))
}
fn zone(m: &MachineRow) -> &str {
    m.labels.get("zone").map_or("", String::as_str)
}
fn text<'a>(o: &'a Object, k: &str) -> &'a str {
    o.spec.get(k).and_then(Value::as_text).unwrap_or_default()
}
/// Whole GiB, as AWS counts, with the room for what LUKS notes.
fn gib(o: &Object) -> u64 {
    (local::bytes(o) + LUKS_BYTES).div_ceil(GIB)
}
fn disk(o: &Object, zone: &str) -> Child {
    let aws = |k: &str| o.spec.get(&format!("aws.{k}")).filter(|v| **v != Value::Null).cloned();
    let mut spec: BTreeMap<String, Value> = BTreeMap::from([
        ("AvailabilityZone".to_owned(), zone.into()),
        ("Size".into(), (gib(o) as i64).into()),
        ("VolumeType".into(), aws("type").unwrap_or_else(|| "gp3".into())),
    ]);
    spec.extend(aws("iops").map(|v| ("Iops".into(), v)));
    spec.extend(aws("throughput").map(|v| ("Throughput".into(), v)));
    part(DISK, &o.name, Value::Map(spec))
}
fn attachment(o: &Object, instance: &str, device: &str) -> Child {
    let spec = Value::map([
        ("VolumeId", link(DISK, &o.name, "")),
        ("InstanceId", instance.into()),
        ("Device", device.into()),
    ]);
    part(ATTACHMENT, &o.name, spec)
}
/// For the plan, before a machine is chosen.
pub fn parts(o: &Object) -> Vec<Child> {
    vec![disk(o, ""), attachment(o, "", "")]
}

/// The machine of an attachment that a `Volume` made, for the engine. Only with this it may stop a machine,
/// and only the label of a person says which one it is.
pub fn machine(v: &View, o: &Object) -> Option<Machine> {
    if o.kind != ATTACHMENT {
        return None;
    }
    let r = v.row::<VolumeRow>(v.object(o.owner.as_ref()?)?.id.as_str())?;
    let released = r.cloud.as_ref()?.released && said(&r) == Some(VolumeIs::Released);
    let m = v.row::<MachineRow>(r.node.as_str());
    let instance = m.as_ref().and_then(instance).unwrap_or_default().to_owned();
    Some(Machine { name: m.map(|m| m.name).unwrap_or_default(), instance, released, free: false })
}
/// The attachment of a disk that follows its program, which is still wanted: it is made again at once.
pub fn moves(v: &View, o: &Object) -> bool {
    let parent = || v.object(o.owner.as_ref()?);
    o.kind == ATTACHMENT && parent().is_some_and(|p| p.kind == "Volume" && p.state == State::Wanted)
}
/// Only an answer to the last order counts.
fn said(r: &VolumeRow) -> Option<VolumeIs> {
    r.state.filter(|(order, _)| *order == r.order).map(|(_, s)| s)
}
/// What goes to the machine. `None`: nothing, because its agent does not know such disks.
pub fn order(v: &View, r: &VolumeRow) -> Option<VolumeWant> {
    let Some(cloud) = &r.cloud else { return Some(r.want.clone()) };
    if !nodes::knows(v, &r.node, EBS) {
        return None;
    }
    Some(if cloud.released { VolumeWant::Released } else { r.want.clone() })
}
fn is_ebs(r: &VolumeRow) -> bool {
    r.cloud.as_ref().is_some_and(|c| c.ceph.is_none())
}

const MORE: &str = "add machines with a NodeGroup: these can have such disks. Or leave `class: aws` out, and the disk is \
                    on the machine of its program and stays there";

/// Machines that can have the disk, and why the others cannot. Never one that hosts the core: its role may not touch
/// such an instance (`access/src/template.rs`), and a disk can only be taken from a silent machine by stopping it.
/// The label would not help there, so nobody is asked for one.
fn able(v: &View, cores: &[CoreAt], zone_: &str, volume: &Id, now: u64) -> Result<Vec<Id>, String> {
    let all = nodes::machines(v);
    let rows = v.rows::<VolumeRow>("");
    let mut seen = BTreeSet::new();
    // Two machines with one label: one of them is wrong, and nobody knows which.
    let twice: BTreeSet<&str> = all.iter().filter_map(instance).filter(|i| !seen.insert(*i)).collect();
    let (mut out, mut why, mut members) = (vec![], BTreeSet::new(), BTreeSet::new());
    for m in &all {
        if group::hosts_core(cores, m.key.as_ref(), &group::hosts(v, &m.node, None)) == Some(true) {
            members.insert(m.name.as_str());
            continue;
        }
        let used = rows.iter().filter(|r| r.node == m.node && is_ebs(r) && r.volume != *volume).count();
        let most = m.labels.get(DISKS).and_then(|n| n.parse().ok()).unwrap_or(USUAL_DISKS);
        let no = match instance(m) {
            None => format!("has no label {INSTANCE}"),
            Some(i) if twice.contains(i) => format!("has the label {INSTANCE}={i}, and so has another one"),
            _ if zone(m).is_empty() => "has no label zone, such as eu-central-1a".into(),
            _ if !zone_.is_empty() && zone(m) != zone_ => format!("is not in the zone {zone_} of the disk"),
            _ if !nodes::knows(v, &m.node, EBS) => "has an agent that is too old for disks of EBS".into(),
            _ if !nodes::knows(v, &m.node, ENCRYPTS) => {
                "cannot encrypt volumes: `apt install cryptsetup-bin`, then `systemctl restart kermanich-node`"
                    .into()
            }
            _ if used >= most => format!("has {used} disks, and takes no more"),
            _ => match m.free(now) {
                Err(why) => why,
                Ok(()) => {
                    out.push(m.node.clone());
                    continue;
                }
            },
        };
        why.insert(format!("{} {no}", m.name));
    }
    if !members.is_empty() {
        let names = members.into_iter().collect::<Vec<_>>().join(", ");
        why.insert(format!("machines with the core of kermanich never get one ({names})"));
    }
    match out.is_empty() {
        true if why.is_empty() => Err("no node has joined yet".into()),
        true => {
            Err(format!("no machine can have this disk: {}", why.into_iter().collect::<Vec<_>>().join("; ")))
        }
        false => Ok(out),
    }
}
/// For the plan: which disks would wait, because no machine can have them now and no group is there to make one.
pub fn waiting(v: &View, cores: &[CoreAt], wanted: &[(&str, &Object)], now: u64) -> Vec<String> {
    let of_ours = |o: &&Object| o.kind == group::KIND && super::is_class(o) && o.state == State::Wanted;
    let new =
        |o: &&Object| o.kind == "Volume" && super::is_class(o) && v.row::<VolumeRow>(o.id.as_str()).is_none();
    let all: Vec<&Object> = wanted.iter().map(|w| w.1).collect();
    if !all.iter().copied().any(|o| new(&o))
        || all.iter().copied().any(|o| of_ours(&o))
        || v.of_kind(group::KIND).iter().any(|o| of_ours(&o))
    {
        return vec![];
    }
    let why = |o: &Object| able(v, cores, "", &o.id, now).err();
    let say = |o: &Object| Some(format!("{}: {}, so it waits. To go on, {MORE}", o.label(), why(o)?));
    all.into_iter().filter(new).filter_map(say).collect()
}
/// Where another disk of the same program is that this one goes to, and whether that one is a local disk.
/// Local disks come first, and then the oldest: so two that were placed at the same moment find together.
pub fn beside(v: &View, o: &Object) -> Option<(Id, bool)> {
    let others = crate::builtin::volume::Company::of(v, o).together.into_iter().filter(|x| x.id != o.id);
    let rows = others.filter_map(|x| v.row::<VolumeRow>(x.id.as_str()));
    let first = rows
        .filter(|r| r.cloud.is_none() || r.volume < o.id)
        .min_by_key(|r| (r.cloud.is_some(), r.volume.clone()));
    first.map(|r| (r.node, r.cloud.is_none()))
}
/// A machine for the disk, where its program has room and its other disks are.
fn place(c: &Context, v: &View, o: &Object, zone_: &str, now: u64) -> Result<MachineRow, Outcome> {
    let able = able(v, &c.nodes.cores(), zone_, &o.id, now)
        .map_err(|why| Outcome::Refused { fault: Fault::new("NoNode", why).fix(MORE), permanent: false })?;
    let user = v.users(o).into_iter().find(|u| is_workload(&u.kind));
    let beside = match beside(v, o) {
        Some((n, _)) if able.contains(&n) => Some(n),
        // The other one is a disk of a machine, and never leaves it.
        Some((_, true)) => {
            let why = "a local disk of the same program is on a machine that cannot have this one";
            return Err(refused("DisksApart", why));
        }
        // It moves as well, and then the two meet.
        _ => None,
    };
    let full: Vec<Id> =
        nodes::machines(v).into_iter().map(|m| m.node).filter(|n| !able.contains(n)).collect();
    let (cpu_milli, memory) = user.as_ref().map_or((0, 0), |u| size(&u.spec));
    let need = Need {
        node: beside.as_ref(),
        full: &full,
        spread: Spread::default(),
        processors: user.as_ref().map(crate::loads::processors).unwrap_or_default(),
        ..Need::new(cpu_milli, memory)
    };
    let node = c.db.loads().choose(&need, &[], 0, now).map_err(|why| refused("NoNode", why))?;
    v.row::<MachineRow>(node.as_str()).ok_or_else(|| refused("NoNode", "the machine has just gone"))
}
/// Is it a disk of this class, and is there another machine for it and its program?
pub fn can_move(c: &Context, v: &View, id: &Id, now: u64) -> bool {
    let (Some(r), Some(o)) = (v.row::<VolumeRow>(id.as_str()), v.object(id)) else { return false };
    r.cloud
        .is_some_and(|x| !x.zone.is_empty() && place(c, v, &o, &x.zone, now).is_ok_and(|m| m.node != r.node))
}
/// `/dev/xvdba` to `/dev/xvdcz`, as the EBS user guide names them ("Device names for volumes"). The machine
/// finds the disk by its serial number, so this only has to differ from the others there. Each disk begins
/// elsewhere: a name that was just given free can hang in `attaching` (aws-ebs-csi-driver, 88a60b2,
/// `devicemanager/allocator.go`).
fn device(v: &View, o: &Object, instance: &str) -> String {
    let all: Vec<Object> = nodes::machines(v)
        .iter()
        .filter(|m| self::instance(m) == Some(instance))
        .flat_map(|m| v.rows::<VolumeRow>("").into_iter().filter(move |r| r.node == m.node))
        .filter(|r| is_ebs(r) && r.volume != o.id)
        .flat_map(|r| v.children(&r.volume))
        .filter(|c| c.kind == ATTACHMENT)
        .collect();
    let at = |c: &Object| (text(c, "InstanceId") == instance).then(|| text(c, "Device").to_owned());
    if let Some(mine) = v.children(&o.id).iter().find(|c| c.kind == ATTACHMENT)
        && let Some(d) = at(mine)
        // Two that chose at the same moment: the younger one chooses again.
        && !all.iter().any(|c| c.id < mine.id && at(c).as_ref() == Some(&d))
    {
        return d;
    }
    let taken: BTreeSet<String> = all.iter().filter_map(at).collect();
    let name = |i: usize| {
        let (a, b) = ((b'b' + (i / 26) as u8) as char, (b'a' + (i % 26) as u8) as char);
        format!("/dev/xvd{a}{b}")
    };
    let start = usize::from_str_radix(&Value::text(o.id.as_str()).digest()[..4], 16).unwrap_or(0);
    let mut free = (0..52).map(|i| name((start + i) % 52)).filter(|d| !taken.contains(d));
    free.next().unwrap_or_else(|| name(start % 52))
}

pub fn look(c: &Context, s: &Subject) -> Seen {
    let (v, o, now) = (c.db.view(), &s.object, c.db.world.now());
    let Some(r) = v.row::<VolumeRow>(o.id.as_str()) else { return Seen::default() };
    let Some(cloud) = &r.cloud else { return Seen::default() };
    let m = v.row::<MachineRow>(r.node.as_str());
    let instance = m.as_ref().and_then(instance).unwrap_or_default().to_owned();
    let holder = r.holder.as_ref().and_then(|h| v.copy(h)).filter(|h| !h.is_over());
    let unfit = match &m {
        None => Some("its machine has been removed".to_owned()),
        Some(m) if zone(m) != cloud.zone || instance.is_empty() => {
            Some(format!("the labels {INSTANCE} and zone of {} have changed", m.name))
        }
        // A drain, a machine that is lost, or one that is blocked.
        Some(m) => m.open(now).err().map(|why| format!("{} {why}", m.name)),
    };
    let apart = || {
        let (n, _) = beside(&v, o).filter(|(n, _)| *n != r.node)?;
        let able = able(&v, &c.nodes.cores(), &cloud.zone, &o.id, now).is_ok_and(|a| a.contains(&n));
        able.then(|| "another disk of its program is on another machine".to_owned())
    };
    let unfit = unfit.or_else(|| holder.is_none().then(apart).flatten());
    let (disk, bytes) = match &r.want {
        VolumeWant::Attached { disk, bytes, .. } => (disk.clone(), *bytes),
        _ => Default::default(),
    };
    Seen {
        known: true,
        machine: m.as_ref().map(|m| m.name.clone()).unwrap_or_default(),
        device: device(&v, o, &instance),
        instance,
        zone: cloud.zone.clone(),
        released: cloud.released,
        state: said(&r).map(|s| format!("{s:?}")),
        text: crate::builtin::newer::text(&v, &r),
        disk,
        bytes,
        trashed_at: r.trashed_at,
        has_key: r.key.is_some(),
        holder: holder.map(|h| h.id.short().to_owned()),
        unfit,
        silent: m.is_none_or(|m| m.state == nodes::NodeState::Lost || m.blocked.is_some())
            || !nodes::knows(&v, &r.node, EBS),
    }
}

/// The attachment goes away. `None`: it has gone. `keep`: the parts that stay.
fn leave(s: &Subject, seen: &Seen, keep: Vec<Child>) -> Option<Step> {
    let there = s.children.iter().find(|c| c.kind == ATTACHMENT);
    // A machine that answers is always asked first. The engine refuses without a proof in any case.
    if there.is_some() && seen.state.as_deref() != Some("Released") && !seen.silent {
        let why = if seen.text.is_empty() { "the disk is being unmounted" } else { &seen.text };
        return Some(wait(30, format!("{}: {why}", seen.machine)));
    }
    let there = there?;
    if there.state == State::Wanted {
        return Some(Step::Children(keep));
    }
    let why = there.condition("Ready").map_or("", |c| &c.text);
    Some(wait(10, format!("the disk is being taken off {}. {why}", seen.machine)))
}

pub fn decide(s: &Subject, seen: &Seen) -> Next {
    let o = &s.object;
    let hurry =
        o.engine_state.get("hurry") == Some(&true.into()) || s.operation.as_deref() == Some("destroy");
    let step = if retiring(s) { end(s, seen, hurry) } else { live(s, seen) };
    let ready = matches!(step, Step::Settled { .. });
    let mut n = next(s, step);
    if hurry || o.engine_state != Value::Null {
        set(&mut n.engine_state, "hurry", (hurry && retiring(s)).into());
    }
    if seen.known {
        let state = if seen.released { "Moving" } else { seen.state.as_deref().unwrap_or("Working") };
        set(&mut n.status, "node", seen.machine.as_str().into());
        set(&mut n.status, "zone", seen.zone.as_str().into());
        set(&mut n.status, "state", state.into());
        if !seen.disk.is_empty() {
            set(&mut n.status, "disk", seen.disk.as_str().into());
        }
        if state == "Ready" {
            set(&mut n.status, "encrypted", true.into());
        }
    }
    if ready {
        n.connection = Some(one_role(BTreeMap::new()));
    }
    n
}
fn live(s: &Subject, seen: &Seen) -> Step {
    let o = &s.object;
    if !seen.known {
        return call("create", Effect::Create, Loss::Nothing, Value::Null);
    }
    let own = disk(o, &seen.zone);
    if seen.trashed_at > 0 {
        return change("undelete", Value::Null);
    }
    if seen.released {
        // It has to leave first, wherever it is attached.
        let here = child(s, ATTACHMENT, &o.name)
            .is_some_and(|c| c.state == State::Wanted && text(c, "InstanceId") == seen.instance);
        if seen.unfit.is_some() || s.children.iter().any(|c| c.kind == ATTACHMENT) && !here {
            if let Some(step) = leave(s, seen, vec![own]) {
                return step;
            }
            return change("choose", Value::Null);
        }
    } else if let Some(why) = &seen.unfit {
        return match &seen.holder {
            Some(h) => wait(30, format!("{why}, and the copy {h} may still write to the disk")),
            None => change("release", Value::Null),
        };
    }
    let want = [own, attachment(o, &seen.instance, &seen.device)];
    if !have(s, &want) {
        return Step::Children(want.into());
    }
    if let Some(step) = not_ready(s) {
        return step;
    }
    let real = child(s, DISK, &o.name)
        .map_or("", |c| c.status.get("identifier").and_then(Value::as_text).unwrap_or(""));
    match seen.state.as_deref() {
        _ if real.is_empty() => wait(15, "AWS has not said the name of the disk yet"),
        _ if seen.released || seen.disk != real || seen.bytes < local::bytes(o) => {
            change("use", Value::map([("disk", real.into())]))
        }
        Some("Ready") => Step::Settled { recheck_seconds: 300 },
        Some("Missing") => {
            let code = "DataMissing";
            match s.answers.get(code).map(String::as_str) {
                Some("create-empty") => change("create-empty", Value::map([("disk", real.into())])),
                Some(_) => change("look-again", Value::map([("disk", real.into())])),
                None => Step::Ask {
                    code: code.into(),
                    // The agent knows whether it is blank or was never completed.
                    question: format!("{}: {}. Put an empty file system on it?", o.label(), {
                        if seen.text.is_empty() { "the disk has no content" } else { &seen.text }
                    }),
                    answers: vec!["look-again".into(), "create-empty".into()],
                },
            }
        }
        _ if seen.text.is_empty() => wait(60, "the machine is working on the disk"),
        _ => wait(60, seen.text.clone()),
    }
}
fn end(s: &Subject, seen: &Seen, hurry: bool) -> Step {
    let o = &s.object;
    let forget = seen.has_key && !s.done.iter().any(|d| d.step == "forget-key");
    let nothing_left = || if forget { change("forget-key", Value::Null) } else { Step::Gone };
    if !seen.known {
        return super::retire(s);
    }
    if seen.trashed_at == 0 {
        let undo = o.spec.get("keepAfterDelete").and_then(Value::as_text).unwrap_or("7d");
        let what = format!("everything on the disk. It can be undone for {undo}");
        return call("trash", Effect::Delete, Loss::Named(what), Value::Null);
    }
    if let Some(step) = leave(s, seen, vec![disk(o, &seen.zone)]) {
        return step;
    }
    let until = seen.trashed_at + local::keep_for(o);
    let there = s.children.iter().any(|c| c.state == State::Wanted);
    if there && s.now < until && !hurry {
        let days = (until - s.now).div_ceil(86_400_000);
        let why = format!(
            "the disk is kept, and paid for, for {days} more days: `kermanich undelete {}`",
            o.label()
        );
        return wait(((until - s.now) / 1000).clamp(1, 3600), why);
    }
    // The disk itself is an object that holds data, so its delete needs a signature of its own.
    match super::retire(s) {
        Step::Gone => nothing_left(),
        step => step,
    }
}

fn key_of(o: &Object) -> VersionRef {
    VersionRef { namespace: o.namespace.clone(), secret: o.id.clone(), version: 1 }
}
fn in_use(v: &View, r: &VolumeRow) -> Result<(), Outcome> {
    let holder = r.holder.as_ref().and_then(|h| v.copy(h)).filter(|h| !h.is_over());
    holder.map_or(Ok(()), |h| {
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
    if step == "release"
        && let Err(stays) = local::may_leave(c, o).await
    {
        return stays;
    }
    // Somebody has made it meanwhile. It may have data, and gets no other key.
    if step == "create" && c.db.view().row::<VolumeRow>(o.id.as_str()).is_some() {
        return done();
    }
    if matches!(step, "create" | "create-empty") {
        // The key is there before anything names it. To ask again for the same one changes nothing.
        let keys = vec![("key".into(), Recipe::Bytes(KEY_BYTES))];
        if let Err(fault) = c.courier.ask(Request::Generate { what: key_of(o), keys }).await {
            return Outcome::Refused { fault, permanent: false };
        }
    }
    let real = p.call.request.get("disk").and_then(Value::as_text).unwrap_or_default();
    let decision = match local::decision(p) {
        Ok(d) => d,
        Err(refused) => return refused,
    };
    let wants = |first, anew: Option<Id>| VolumeWant::Attached {
        disk: real.into(),
        bytes: local::bytes(o),
        filesystem: o.spec.get("filesystem").and_then(Value::as_text).unwrap_or("ext4").into(),
        first,
        key: key_of(o),
        anew: anew.filter(|_| first),
    };
    write(c, |v, tx| {
        let Some(mut r) = v.row::<VolumeRow>(o.id.as_str()) else {
            return if step == "create" { create(c, v, tx, o, wants(true, None)) } else { Ok(()) };
        };
        let old = r.clone();
        let Some(cloud) = r.cloud.as_mut() else {
            return Err(refused("Bug", "a local disk has the class aws"));
        };
        match step {
            "create" => return Ok(()),
            "release" => {
                in_use(v, &old)?;
                (cloud.released, r.holder) = (true, None);
            }
            "trash" => {
                in_use(v, &old)?;
                (cloud.released, r.holder, r.trashed_at) = (true, None, tx.now);
            }
            // It is not in use anywhere, and gets a machine as if it moved.
            "undelete" => r.trashed_at = 0,
            "choose" => {
                // Nobody has it now, whatever has happened since this was decided.
                if v.children(&o.id).iter().any(|c| c.kind == ATTACHMENT) || !cloud.released {
                    return Ok(());
                }
                r.node = place(c, v, o, &cloud.zone, tx.now)?.node;
                r.order += 1;
                // Nothing to let go of there.
                (r.state, r.text) = (Some((r.order, VolumeIs::Released)), String::new());
                tx.put(r);
                return Ok(());
            }
            "use" | "look-again" | "create-empty" => {
                let at = v.row::<MachineRow>(old.node.as_str());
                let to = at.as_ref().and_then(instance).unwrap_or_default();
                let there = v.children(&o.id).into_iter().find(|c| c.kind == ATTACHMENT);
                if there.is_none_or(|c| c.state != State::Wanted || text(&c, "InstanceId") != to) {
                    return Ok(()); // It is on its way elsewhere.
                }
                let VolumeWant::Attached { bytes, first, anew, .. } = &old.want else { return Ok(()) };
                if decision.is_some() && decision == *anew {
                    return Ok(()); // This call was carried out before, and only its end was not written down.
                }
                if decision.is_some() && said(&old) != Some(VolumeIs::Missing) {
                    return Ok(()); // It was found after all, or nobody knows. Nothing is given up for that.
                }
                let more = local::bytes(o).saturating_sub(*bytes);
                if more > 0 {
                    limits::take(v, tx, &o.namespace, &Amounts::from([(Counted::Disk, more)]), 1)?;
                }
                if decision.is_some() {
                    local::stop_users(v, tx, &old);
                }
                // The decision of a person goes along with every later order. The machine takes each one only once.
                r.want = wants(*first || decision.is_some(), decision.clone().or(anew.clone()));
                cloud.released = false;
            }
            s => return Err(refused("Bug", format!("unknown step {s}"))),
        }
        r.order += 1;
        tx.put(r);
        Ok(())
    })
    .await
}
fn create(c: &Context, v: &View, tx: &mut Tx, o: &Object, want: VolumeWant) -> Result<(), Outcome> {
    let m = place(c, v, o, "", tx.now)?;
    limits::take(v, tx, &o.namespace, &Amounts::from([(Counted::Disk, local::bytes(o))]), 1)?;
    tx.put(VolumeRow {
        rev: 0,
        volume: o.id.clone(),
        node: m.node.clone(),
        order: 1,
        want,
        // It was never there, so there is nothing to let go of.
        state: Some((1, VolumeIs::Released)),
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
        cloud: Some(CloudDisk { zone: zone(&m).into(), released: true, ceph: None }),
    });
    Ok(())
}

/// What this class cannot do, said in the plan and not after it.
pub fn check(old: Option<&Object>, o: &Object) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![];
    let mut say = |at: &str, why: String| out.push((at.into(), why));
    let has = |k: &str| o.spec.get(k).is_some_and(|v| *v != Value::Null);
    if old.is_some_and(|old| !super::is_class(old)) {
        say("spec.class", "cannot be given to a local disk, which would stay behind with its content. Make a second Volume, and copy".into());
    }
    if o.owner.is_some() {
        say("spec.class", "is not for the disks of a StatefulService yet".into());
    }
    if has("snapshots") {
        let why = "are not made for the class aws yet, and nothing else makes them. Use AWS Backup, or leave this out";
        say("spec.snapshots", why.into());
    }
    if has("backup") {
        let why = "is not made for the class aws yet (planned). Use AWS Backup, or leave this out";
        say("spec.backup", why.into());
    }
    if has("from") {
        say("spec.from", "names snapshots of local disks, and the class aws cannot begin with one".into());
    }
    if text(o, "mode") == "shared" {
        say(
            "spec.mode",
            "a disk of EBS is for one machine at a time. Use the class aws without `mode: shared`".into(),
        );
    }
    let kind = o.spec.get("aws.type").and_then(Value::as_text).unwrap_or("gp3");
    // CreateVolume, EC2 API reference: sizes in GiB, and operations a second.
    let (least, most) = match kind {
        "gp3" => (1, 65_536),
        "gp2" => (1, 16_384),
        "io1" => (4, 16_384),
        "io2" => (4, 65_536),
        _ => (125, 16_384),
    };
    let size = gib(o);
    if local::bytes(o) > 0 && !(least..=most).contains(&size) {
        let text = format!(
            "needs a disk of {size} GiB with the 16 MiB for encryption, and {kind} has {least} to {most}"
        );
        say("spec.size", text);
    }
    let int = |k: &str| o.spec.get(&format!("aws.{k}")).and_then(Value::as_int);
    let iops = match kind {
        "gp3" => Some((3_000, 80_000)),
        "io1" => Some((100, 64_000)),
        "io2" => Some((100, 256_000)),
        _ => None,
    };
    match (int("iops"), iops) {
        (Some(_), None) => say("spec.aws.iops", format!("cannot be chosen for {kind}")),
        (Some(n), Some((a, b))) if !(a..=b).contains(&n) => {
            say("spec.aws.iops", format!("is {a} to {b} for {kind}"));
        }
        (None, _) if kind.starts_with("io") => say("spec.aws.iops", format!("is required for {kind}")),
        _ => {}
    }
    match int("throughput") {
        Some(_) if kind != "gp3" => say("spec.aws.throughput", format!("cannot be chosen for {kind}")),
        Some(n) if !(125..=2_000).contains(&n) => say("spec.aws.throughput", "is 125 to 2000".into()),
        _ => {}
    }
    let keep = o.spec.get("keepAfterDelete").and_then(Value::as_text).and_then(units::duration);
    if keep.is_some_and(|ms| ms > 90 * 86_400_000) {
        say(
            "spec.keepAfterDelete",
            "is more than 90 days, and AWS takes money for the disk all that time".into(),
        );
    }
    out
}
