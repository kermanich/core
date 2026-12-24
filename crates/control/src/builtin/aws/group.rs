//! `NodeGroup` with the class `aws`: machines that kermanich makes in EC2 itself, one instance each from a
//! launch template, and removes again one at a time. No Auto Scaling group: that one would choose by itself
//! which machine goes.
//!
//! A smaller number empties the last machine with a drain, takes it off the list of machines, writes down
//! that it did so, and only then lets its instance go. That instance may be deleted without a signature,
//! but only if the gate finds all of what `facts` collects true. Everything else about machines still needs
//! a signature: deleting the group, an empty or missing file, a machine that never joined.
use super::{child, link, not_ready, part, retire};
use crate::{
    builtin::{Context, Controller, change, next, refused, retiring, wait, write},
    db::{NodeRow, Row, View, VolumeRow},
    gate::MachineFacts,
    nodes::{self, Drain, MachineRow, NodeState},
};
use kermanich_model::{Id, Object, State, Value};
use kermanich_proto::{
    BoxFuture,
    cloud::{access_boundary, access_path},
    engine::{Child, Next, Outcome, Perform, Reading, Step, Subject},
    join::base64,
    node::CoreAt,
    tls::PublicKey,
};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

pub const KIND: &str = "NodeGroup";
pub const TEMPLATE: &str = "AWS::EC2::LaunchTemplate";
pub const INSTANCE: &str = "AWS::EC2::Instance";
pub const ROLE: &str = "AWS::IAM::Role";
pub const PROFILE: &str = "AWS::IAM::InstanceProfile";
/// The label that says which group a machine is of.
pub const GROUP: &str = "group";

/// What the core wrote down when a group took a machine off the list: the only record that it was
/// drained and held nothing then. Without it an instance of a group is deleted only with a signature.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GoneMachineRow {
    #[serde(skip)]
    pub rev: u64,
    /// `i-0abc`
    pub instance: String,
    pub node: Id,
    pub name: String,
    /// The `NodeGroup` that made it.
    pub group: Id,
    pub drained: bool,
    /// Its key and the addresses it had, to see whether it hosts a member of the core.
    pub key: Option<PublicKey>,
    pub hosts: Vec<IpAddr>,
    pub at: u64,
}
impl Row for GoneMachineRow {
    const TABLE: &'static str = "gone_machines";
    fn key(&self) -> String {
        self.instance.clone()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}

fn count(o: &Object) -> usize {
    o.spec.get("machines").and_then(Value::as_int).unwrap_or(0).max(0) as usize
}
/// `web-3` is the third machine of the group `web`.
pub fn number(group: &str, name: &str) -> Option<usize> {
    name.strip_prefix(group)?.strip_prefix('-')?.parse().ok()
}
fn aws(o: &Object, k: &str) -> Value {
    o.spec.get(&format!("aws.{k}")).cloned().unwrap_or(Value::Null)
}
/// The role of the machines, by which they join by themselves. `None`: they join with a token.
pub(crate) fn role(o: &Object) -> Option<String> {
    aws(o, "role").as_text().filter(|r| !r.is_empty()).map(str::to_owned)
}
/// What the machines of a group with a role need to join by themselves.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Joining {
    /// Where its role lies, and the policy that limits it: the writer may make no other.
    path: String,
    boundary: String,
    /// The first start of a machine runs it. `None`: no member of the core is known, so there is nobody to ask.
    script: Option<String>,
}
fn joining(c: &Context, v: &View, o: &Object) -> Option<Joining> {
    role(o)?;
    let account = crate::proof::account_of(v, o)?.place.account;
    // In a fixed order, or the template would change each time that somebody else leads.
    let mut cores = c.nodes.cores();
    cores.sort_by_key(|c| (c.address, c.key));
    let token = crate::proof::token(v, o, &cores, &c.installation).and_then(|t| t.write().ok());
    Some(Joining {
        path: access_path(&c.installation),
        boundary: format!("arn:aws:iam::{account}:policy/{}", access_boundary(&c.installation)),
        script: token.map(|t| script(&t)),
    })
}
/// cloud-init runs it once, as root, with the programs of the image. The agent asks by itself from then on.
fn script(token: &str) -> String {
    let path = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
    format!("#!/bin/sh\nPATH={path}\nexport PATH\nexec kermanich setup --join {token}\n")
}
/// A role that may do nothing, and the profile with which EC2 gives it to a machine. It only says who the machine is.
fn identity(name: &str, j: &Joining) -> [Child; 2] {
    let trust = Value::map([
        ("Version", "2012-10-17".into()),
        (
            "Statement",
            Value::List(vec![Value::map([
                ("Effect", "Allow".into()),
                ("Principal", Value::map([("Service", "ec2.amazonaws.com".into())])),
                ("Action", "sts:AssumeRole".into()),
            ])]),
        ),
    ]);
    let role = Value::map([
        ("RoleName", name.into()),
        ("Path", Value::text(&j.path)),
        ("PermissionsBoundary", Value::text(&j.boundary)),
        ("AssumeRolePolicyDocument", trust),
    ]);
    let profile = Value::map([
        ("InstanceProfileName", name.into()),
        ("Path", Value::text(&j.path)),
        ("Roles", Value::List(vec![link(ROLE, name, "RoleName")])),
    ]);
    [part(ROLE, name, role), part(PROFILE, name, profile)]
}
fn template(o: &Object, j: &Joining) -> Child {
    let mut meta = vec![("HttpTokens", "required".into()), ("HttpEndpoint", "enabled".into())];
    if role(o).is_some() {
        // An answer does not live long enough to reach a copy, whose network is one step further.
        meta.push(("HttpPutResponseHopLimit", Value::Int(1)));
    }
    let mut data = vec![
        ("ImageId", aws(o, "image")),
        ("InstanceType", aws(o, "type")),
        // Only with a token from IMDSv2, and no tags in the metadata: nothing there is a secret anyway.
        ("MetadataOptions", Value::map(meta)),
        (
            "BlockDeviceMappings",
            Value::List(vec![Value::map([
                ("DeviceName", "/dev/xvda".into()),
                (
                    "Ebs",
                    Value::map([
                        ("VolumeSize", (disk_gib(o) as i64).into()),
                        ("VolumeType", "gp3".into()),
                        ("Encrypted", true.into()),
                        ("DeleteOnTermination", true.into()),
                    ]),
                ),
            ])]),
        ),
    ];
    if aws(o, "spot") != Value::Bool(false) {
        // Stopped and not ended when AWS takes the room back, so that its disks stay. That needs a
        // persistent request (EC2 user guide, "Interruption behavior").
        let spot = Value::map([
            ("SpotInstanceType", "persistent".into()),
            ("InstanceInterruptionBehavior", "stop".into()),
        ]);
        data.push((
            "InstanceMarketOptions",
            Value::map([("MarketType", "spot".into()), ("SpotOptions", spot)]),
        ));
    }
    if let Value::List(g) = aws(o, "securityGroups") {
        data.push(("SecurityGroupIds", Value::List(g)));
    }
    if let Some(r) = role(o) {
        let name = link(PROFILE, &r, "InstanceProfileName");
        data.push(("IamInstanceProfile", Value::map([("Name", name)])));
        let script = j.script.as_deref().unwrap_or_default();
        data.push(("UserData", Value::text(base64(script.as_bytes()))));
    }
    let spec = Value::map([
        ("LaunchTemplateName", Value::text(format!("kermanich-{}", o.name))),
        ("LaunchTemplateData", Value::map(data)),
    ]);
    part(TEMPLATE, &o.name, spec)
}
fn disk_gib(o: &Object) -> u64 {
    let bytes = o.spec.get("aws.disk").and_then(Value::as_text).and_then(kermanich_model::units::size);
    bytes.unwrap_or(20u64 << 30).div_ceil(1 << 30)
}
const VERSION: &str = "LatestVersionNumber";
/// `version`: the one that it is made with, for good. A link would follow the template, and then every change of
/// the group would want to replace the machines that are there.
fn instance(o: &Object, n: usize, version: Option<Value>) -> Child {
    let lt = Value::map([
        // Its name stays the same, also when somebody deletes it in AWS and it is made again.
        ("LaunchTemplateName", link(TEMPLATE, &o.name, "LaunchTemplateName")),
        ("Version", version.unwrap_or_else(|| link(TEMPLATE, &o.name, VERSION))),
    ]);
    part(
        INSTANCE,
        format!("{}-{n}", o.name),
        Value::map([("LaunchTemplate", lt), ("SubnetId", aws(o, "subnet"))]),
    )
}
/// The newest version of the template, as text.
fn version(s: &Subject, group: &str) -> Option<Value> {
    let v = child(s, TEMPLATE, group)?.status.get(VERSION)?;
    v.as_text().filter(|t| !t.is_empty()).map(Value::text)
}
/// A machine that is there, as it was made. Those of earlier programs have a link to the version. Nothing has
/// changed the template since, or they would have been asked about already, so it is the one that it has now.
fn as_made(s: &Subject, c: &Object) -> Child {
    let mut spec = c.spec.clone();
    if let Value::Map(m) = &mut spec
        && let Some(Value::Map(t)) = m.get_mut("LaunchTemplate")
        && t.get("Version").is_some_and(|v| v.as_text().is_none())
        && let Some(v) = version(s, &s.object.name)
    {
        t.insert("Version".into(), v);
    }
    part(INSTANCE, &c.name, spec)
}
/// For the plan, and for new machines. One that exists keeps what it was made with: a new template applies
/// to new machines, and replacing a machine would be a delete. A new one waits until the template is ready.
pub fn parts(o: &Object, now: Option<(&Subject, &Seen)>, j: &Joining) -> Vec<Child> {
    let s = now.map(|n| n.0);
    let mut all: Vec<Child> = role(o).iter().flat_map(|r| identity(r, j)).collect();
    let is = s.and_then(|s| child(s, TEMPLATE, &o.name)).filter(|c| c.state == State::Wanted);
    let template = match is {
        // Who knows no member has no better one.
        Some(c) if role(o).is_some() && j.script.is_none() => part(TEMPLATE, &c.name, c.spec.clone()),
        _ => template(o, j),
    };
    let ready = now.is_some_and(|(s, seen)| seen.template && super::is_there(s, &template));
    all.push(template);
    all.extend((1..=count(o)).filter_map(|n| {
        let Some(s) = s else { return Some(instance(o, n, None)) };
        let stays = |c: &&Object| {
            c.state == State::Wanted || now.is_some_and(|(_, seen)| seen.back.contains(&c.name))
        };
        let there = child(s, INSTANCE, &format!("{}-{n}", o.name)).filter(stays);
        match there {
            Some(c) => Some(as_made(s, c)),
            None if ready => version(s, &o.name).map(|v| instance(o, n, Some(v))),
            None => None,
        }
    }));
    all
}

/// The machine that goes next, and what stands in its way.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Seen {
    /// Name of the instance part.
    victim: Option<String>,
    /// `i-0abc`, as AWS said it.
    instance: String,
    /// Its node, if it joined and is on the list.
    node: Option<Id>,
    machine: String,
    drained: bool,
    /// Copies and volumes still there.
    left: Vec<String>,
    /// `None`: nobody can tell.
    member: Option<bool>,
    /// Another machine of the group is lost or emptied by somebody else: nothing more goes now.
    brake: Option<String>,
    written_down: bool,
    /// Machines of the group that joined, by name.
    joined: Vec<String>,
    /// AWS is still making it, and has not said which instance it is.
    making: bool,
    /// A machine that is going now.
    going: Option<String>,
    /// Ordered to go, still there, and wanted again: the files have the old number again, or an order to delete the
    /// whole group was taken back. They are named again, or a question about them would stay, and whoever answers it
    /// late would delete a machine that is wanted.
    #[serde(default)]
    back: Vec<String>,
    /// Of machines that join by themselves: those that do not work, and why.
    #[serde(default)]
    missing: Vec<String>,
    /// One whose machine was taken off the list by a person. It gets another instance.
    #[serde(default)]
    used_up: Option<String>,
    /// The template is in AWS as it is ordered now, and its status names that version.
    #[serde(default)]
    template: bool,
    #[serde(default)]
    joining: Option<Joining>,
}

/// Does this machine host a member of the core? A member and the node beside it have different keys, so
/// the addresses decide. `None`: nobody can tell, because no member or no address of the machine is known,
/// or because a member names only an address that every machine has.
pub(crate) fn hosts_core(cores: &[CoreAt], key: Option<&PublicKey>, hosts: &[IpAddr]) -> Option<bool> {
    // Without a key it came over the socket of a core.
    let Some(key) = key else { return Some(true) };
    let at = |c: &CoreAt| c.address.ip().to_canonical();
    if cores.iter().any(|c| c.key == *key || hosts.contains(&at(c))) {
        return Some(true);
    }
    let vague = |c: &CoreAt| at(c).is_loopback() || at(c).is_unspecified();
    (!cores.is_empty() && !hosts.is_empty() && !cores.iter().any(vague)).then_some(false)
}
/// Where the machine can be reached: what its agent says, and what AWS says about its instance.
pub(crate) fn hosts(v: &View, node: &Id, instance: Option<&Object>) -> Vec<IpAddr> {
    let own = v.row::<NodeRow>(node.as_str()).and_then(|n| n.hello.endpoint).map(|e| e.ip());
    let of = |k: &str| instance?.status.get(k)?.as_text()?.parse().ok();
    let all = own.into_iter().chain(["PrivateIp", "PublicIp"].into_iter().filter_map(of));
    all.map(|a: IpAddr| a.to_canonical()).filter(|a| !a.is_loopback() && !a.is_unspecified()).collect()
}
/// Another machine of the group is lost or barred, or somebody else empties it: nothing more goes now.
fn brake(all: &[MachineRow], m: Option<&Id>, o: &Object, now: u64) -> Option<String> {
    all.iter().filter(|x| m != Some(&x.node)).find_map(|x| {
        // Neither does any work: one is not heard, the other has to start again first.
        if x.state == NodeState::Lost || x.barred() {
            return Some(format!("{} is {}", x.name, x.word()));
        }
        let d = x.drain.as_ref().filter(|d| d.until > now && !ours(&d.by, o))?;
        Some(format!("{} is being emptied by {}", x.name, d.by))
    })
}
fn of_group(v: &View, o: &Object) -> Vec<MachineRow> {
    let mine = |m: &MachineRow| m.labels.get(GROUP).map(String::as_str) == Some(&o.name);
    nodes::machines(v).into_iter().filter(mine).collect()
}
pub fn by_instance(v: &View, instance: &str) -> Option<MachineRow> {
    let is = |m: &MachineRow| m.labels.get(super::volume::INSTANCE).map(String::as_str) == Some(instance);
    nodes::machines(v).into_iter().find(is)
}
/// `i-0abc`, from the handle that the engine's create gave. `None`: it was never made, as far as we know.
/// After the delete, the handle that went.
pub(crate) fn made(v: &View, o: &Object) -> Option<String> {
    let w = v.work(&o.id);
    let h = w.handle.or(w.removed)?;
    h.splitn(3, '/').nth(2).filter(|i| !i.is_empty()).map(str::to_owned)
}
fn ours(by: &str, o: &Object) -> bool {
    by == o.label()
}

/// Can this instance, which was ordered to go, be a machine of the group again? Not if its delete has begun, and not if
/// the machine has left the list: it joins only once.
pub fn can_stay(v: &View, c: &Object) -> bool {
    let w = v.work(&c.id);
    let begun = w.removed.is_some() || v.row::<crate::db::Intent>(c.id.as_str()).is_some();
    let left =
        made(v, c).is_none_or(|i| v.row::<GoneMachineRow>(&i).is_some()) || crate::proof::used_up(v, c);
    !begun && !left
}

fn look(c: &Context, s: &Subject) -> Seen {
    let (v, o, now) = (c.db.view(), &s.object, c.db.world.now());
    let all = of_group(&v, o);
    let mut seen = Seen { joined: all.iter().map(|m| m.name.clone()).collect(), ..Seen::default() };
    seen.joining = joining(c, &v, o);
    // Ready alone can still speak of the template before its last change.
    let settled = |c: &Object| c.is_ready() && v.work(&c.id).settled == c.spec_version;
    seen.template = child(s, TEMPLATE, &o.name).is_some_and(settled);
    if role(o).is_some() && !retiring(s) {
        let its = |c: &&Object| {
            let wanted = c.kind == INSTANCE && c.state == State::Wanted;
            wanted && number(&o.name, &c.name).is_some_and(|n| n <= count(o))
        };
        let mine: Vec<&Object> = s.children.iter().filter(its).collect();
        seen.missing = mine.iter().filter_map(|c| crate::proof::missing(&v, c, now)).collect();
        seen.used_up = mine.iter().find(|c| crate::proof::used_up(&v, c)).map(|c| c.name.clone());
    }
    // The last one first.
    let mut extra: Vec<(usize, &Object)> = s
        .children
        .iter()
        .filter(|c| c.kind == INSTANCE && c.state == State::Wanted)
        .filter_map(|c| Some((number(&o.name, &c.name)?, c)))
        .filter(|(n, _)| *n > count(o))
        .collect();
    extra.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
    let (back, going): (Vec<&Object>, Vec<&Object>) = s
        .children
        .iter()
        .filter(|c| c.kind == INSTANCE && c.state == State::Retiring && !retiring(s))
        .partition(|c| number(&o.name, &c.name).is_some_and(|n| n <= count(o)) && can_stay(&v, c));
    seen.back = back.into_iter().map(|c| c.name.clone()).collect();
    // One at a time: the last one is gone first.
    if let Some(c) = going.first() {
        seen.going = Some(c.name.clone());
        return seen;
    }
    let Some((_, victim)) = extra.first() else { return seen };
    seen.victim = Some(victim.name.clone());
    // From our record of its creation; the status may not show it yet.
    seen.instance = made(&v, victim).unwrap_or_default();
    seen.making = seen.instance.is_empty() && v.row::<crate::db::Intent>(victim.id.as_str()).is_some();
    seen.written_down = !seen.instance.is_empty() && v.row::<GoneMachineRow>(&seen.instance).is_some();
    let m = (!seen.instance.is_empty()).then(|| by_instance(&v, &seen.instance)).flatten();
    seen.brake = brake(&all, m.as_ref().map(|m| &m.node), o, now);
    if let Some(m) = m {
        let mut left: Vec<String> =
            nodes::on(&v, &m.node).iter().map(|c| format!("copy {}", c.id.short())).collect();
        let disks = v.rows::<VolumeRow>("").into_iter().filter(|r| r.node == m.node);
        left.extend(
            disks.map(|r| v.object(&r.volume).map_or_else(|| r.volume.short().into(), |x| x.label())),
        );
        seen.drained = m.draining(now);
        seen.member = hosts_core(&c.nodes.cores(), m.key.as_ref(), &hosts(&v, &m.node, Some(victim)));
        (seen.node, seen.machine, seen.left) = (Some(m.node.clone()), m.name, left);
    }
    seen
}

fn decide(s: &Subject, seen: &Seen) -> Step {
    let o = &s.object;
    if retiring(s) {
        // Not by the exception: every instance goes past the gate with its own signature.
        return retire(s);
    }
    if let Some(c) = seen.going.as_ref().filter(|_| seen.back.is_empty()) {
        return wait(
            30,
            match number(&o.name, c).is_some_and(|n| n <= count(o)) {
                true => {
                    format!("{c} gets a new machine once the old one is deleted, which needs a signature")
                }
                false => format!("{c} goes first"),
            },
        );
    }
    let j = seen.joining.clone().unwrap_or_default();
    if role(o).is_some()
        && (j.boundary.is_empty() || j.script.is_none() && child(s, TEMPLATE, &o.name).is_none())
    {
        return wait(30, "no member of the core is known yet, so its machines would have nobody to ask");
    }
    let mut want = parts(o, Some((s, seen)), &j);
    let waiting = want.iter().filter(|c| c.kind == INSTANCE).count() < count(o);
    if let Some(name) = &seen.used_up {
        // Its delete goes past the gate, and always with a signature, because the group does not shrink. When it has
        // gone, the part is missing and a new one is made.
        want.retain(|c| c.name != *name || c.kind != INSTANCE);
    }
    // Those beyond the number stay until their turn.
    let beyond = s.children.iter().filter(|c| c.kind == INSTANCE && c.state == State::Wanted);
    let beyond: Vec<Child> = beyond
        .filter(|c| number(&o.name, &c.name).is_some_and(|n| n > count(o)))
        .filter(|c| seen.victim.as_deref() != Some(c.name.as_str()))
        .map(|c| as_made(s, c))
        .collect();
    want.extend(beyond);
    let Some(victim) = &seen.victim else {
        if !super::have(s, &want) {
            return Step::Children(want);
        }
        if let (None, true) = (not_ready(s), waiting) {
            return wait(10, "waits for the launch template, whose version new machines are made with");
        }
        if let (None, false) = (not_ready(s), seen.missing.is_empty()) {
            return wait(30, seen.missing.join(". "));
        }
        return not_ready(s).unwrap_or(Step::Settled { recheck_seconds: 300 });
    };
    let keep = |mut want: Vec<Child>| {
        want.push(child(s, INSTANCE, victim).map_or(part(INSTANCE, victim, Value::Null), |c| as_made(s, c)));
        want
    };
    if !super::have(s, &keep(want.clone())) {
        return Step::Children(keep(want));
    }
    if seen.making {
        return wait(30, format!("{victim} goes when AWS has said which instance it is"));
    }
    let Some(node) = &seen.node else {
        // Taken off the list by us, or it never joined. Without our record the gate asks for a signature.
        return Step::Children(want);
    };
    let node = Value::text(node.as_str());
    match seen.member {
        Some(false) => {}
        Some(true) => {
            let why = "hosts a member of the core, and a group never removes such a machine";
            return wait(600, format!("{} {why}. Take the member out first", seen.machine));
        }
        None => {
            let why = "it cannot be told whether it hosts a member of the core";
            return wait(600, format!("{} stays: {why}", seen.machine));
        }
    }
    if let Some(why) = &seen.brake {
        return wait(60, format!("{} waits: {why}", seen.machine));
    }
    if !seen.drained {
        return change("drain", Value::map([("node", node)]));
    }
    if !seen.left.is_empty() {
        return wait(60, format!("{} is being emptied. Still there: {}", seen.machine, seen.left.join(", ")));
    }
    change("remove", Value::map([("node", node), ("instance", Value::text(&seen.instance))]))
}

pub struct Groups;
impl Controller for Groups {
    const KIND: &'static str = KIND;
    const CHILDREN: &'static [&'static str] = &[ROLE, PROFILE, TEMPLATE, INSTANCE];
    type Seen = Seen;
    fn look<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<Seen, Reading>> {
        Box::pin(async move { Ok(look(c, s)) })
    }
    fn next(&self, s: &Subject, seen: Seen) -> Next {
        let step = decide(s, &seen);
        let missing = seen.missing.iter().map(Value::text).collect();
        let mut n = next(s, step);
        let names = seen.joined.iter().map(Value::text);
        crate::builtin::set(&mut n.status, "machines", Value::List(names.collect()));
        if role(&s.object).is_some() {
            crate::builtin::set(&mut n.status, "notReady", Value::List(missing));
        }
        n
    }
    fn act<'a>(&'a self, c: &'a Context, p: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(act(c, p))
    }
}
async fn act(c: &Context, p: &Perform) -> Outcome {
    let o = &p.subject.object;
    let step = p.call.step.clone();
    let node = p.call.request.get("node").and_then(Value::as_text).and_then(Id::parse);
    let instance = p.call.request.get("instance").and_then(Value::as_text).unwrap_or_default().to_owned();
    let Some(node) = node else { return refused("Bug", "a step of a machine group without a machine") };
    write(c, |v, tx| {
        // Read again: it may have changed since it was decided.
        let Some(m) = v.row::<MachineRow>(node.as_str()) else { return Ok(()) };
        if m.labels.get(GROUP).map(String::as_str) != Some(&o.name) {
            return Err(refused("NotOurs", format!("{} is not a machine of {}", m.name, o.label())));
        }
        let part = v.children(&o.id).into_iter().find(|x| {
            x.kind == INSTANCE
                && m.labels.get(super::volume::INSTANCE).is_some_and(|i| made(v, x).as_ref() == Some(i))
        });
        let hosts = hosts(v, &m.node, part.as_ref());
        if hosts_core(&c.nodes.cores(), m.key.as_ref(), &hosts) != Some(false) {
            return Err(refused(
                "CoreMember",
                format!("{} hosts a member of the core, or may do so", m.name),
            ));
        }
        if let Some(why) = brake(&of_group(v, o), Some(&m.node), o, tx.now) {
            return Err(refused("NotNow", format!("{} waits: {why}", m.name)));
        }
        match step.as_str() {
            "drain" => {
                let reason = format!("{} has fewer machines", o.label());
                tx.audit(Some(o), "drain", Value::map([("node", m.name.as_str().into())]));
                tx.put(MachineRow { drain: Some(Drain { reason, by: o.label(), until: u64::MAX }), ..m });
                Ok(())
            }
            "remove" => {
                if m.labels.get(super::volume::INSTANCE) != Some(&instance) || instance.is_empty() {
                    return Err(refused("NotOurs", format!("{} is not the instance {instance}", m.name)));
                }
                if !m.draining(tx.now) {
                    return Err(refused("NotDrained", format!("{} takes programs again", m.name)));
                }
                nodes::remove(v, tx, &m.name).map_err(|f| Outcome::Refused { fault: f, permanent: false })?;
                tx.put(GoneMachineRow {
                    rev: 0,
                    instance: instance.clone(),
                    node: m.node.clone(),
                    name: m.name.clone(),
                    group: o.id.clone(),
                    drained: true,
                    key: m.key,
                    hosts,
                    at: tx.now,
                });
                Ok(())
            }
            s => Err(refused("Bug", format!("unknown step {s}"))),
        }
    })
    .await
}

/// The four conditions of the owner's decision of 2026-12-21, for the gate, read again from `v`. `None`:
/// this is no instance of a machine group, and nothing is waived.
///
/// `handle` is what the call is about. A stray or anything else than the instance that the record names
/// gets no exception.
pub fn facts(v: &View, cores: &[CoreAt], o: &Object, handle: Option<&str>) -> Option<MachineFacts> {
    if o.kind != INSTANCE {
        return None;
    }
    let group = v.object(o.owner.as_ref()?).filter(|g| g.kind == KIND)?;
    let made = made(v, o).unwrap_or_default();
    let instance = made.as_str();
    let same = handle.is_some_and(|h| !instance.is_empty() && h.splitn(3, '/').nth(2) == Some(instance));
    let record = (!instance.is_empty()).then(|| v.row::<GoneMachineRow>(instance)).flatten();
    let record = record.filter(|r| r.group == group.id);
    let marked = o.status.get("marked").and_then(Value::as_bool);
    let disks = o.status.get("attachedDisks").and_then(Value::as_int);
    let on_list = |r: &GoneMachineRow| {
        v.row::<MachineRow>(r.node.as_str()).is_some() || by_instance(v, instance).is_some()
    };
    // Local disks, those in the trash, and snapshots: they all stay on the node until a row says destroyed.
    let gone = |x: &VolumeRow| matches!(x.state, Some((_, kermanich_proto::node::VolumeIs::Destroyed)));
    let held = |x: &VolumeRow| !gone(x) || !x.snapshots.is_empty();
    let volumes = |r: &GoneMachineRow| v.rows::<VolumeRow>("").iter().any(|x| x.node == r.node && held(x));
    Some(MachineFacts {
        // Our record of the creation: a part of the group, which is never adopted, whose handle only the
        // engine's create gave, and the work row says it is that one. The tag is AWS's word on top.
        made_by_group: marked.map(|m| m && same && super::is_class(&group)),
        drained: record.as_ref().map(|r| r.drained),
        holds_nothing: record.as_ref().and_then(|r| disks.map(|d| d == 0 && !volumes(r))),
        off_the_list: record.as_ref().map(|r| !on_list(r)),
        core_member: record.as_ref().and_then(|r| hosts_core(cores, r.key.as_ref(), &r.hosts)),
        shrinks: Some(
            group.state == State::Wanted
                && o.state == State::Retiring
                && number(&group.name, &o.name).is_some_and(|n| n > count(&group)),
        ),
    })
}

/// The machine of an instance that a shrinking group deletes without a signature, so that the engine looks
/// once more before the call. `None` for every other object: that one is signed, or waits.
pub fn machine(v: &View, o: &Object) -> Option<kermanich_proto::engine::Machine> {
    // Who is a member of the core is for the gate. Here it is only about one more look at the disks.
    let f = facts(v, &[], o, Some(&v.work(&o.id).handle?))?;
    let f = MachineFacts { core_member: Some(false), ..f };
    let instance = made(v, o)?;
    let name = v.row::<GoneMachineRow>(&instance).map(|r| r.name).unwrap_or_default();
    f.all_hold().then_some(kermanich_proto::engine::Machine { name, instance, released: false, free: true })
}

/// Lines of the plan: new machines, and by name those that a smaller number removes.
pub fn lines(v: &View, old: Option<&Object>, new: &Object) -> Vec<kermanich_model::PlanLine> {
    use kermanich_model::{Action, PlanLine};
    let kids = old.map(|o| v.children(&o.id)).unwrap_or_default();
    // One that was ordered to go and is still there is taken back, and no new one is made.
    let stays = |c: &Object| c.state == State::Wanted || c.kind == INSTANCE && can_stay(v, c);
    let has = |label: &str| kids.iter().any(|c| c.label() == label && stays(c));
    let mut out = vec![];
    let all = parts(new, None, &Joining::default());
    // Its role, if the file does not name it any more.
    let of_it = |c: &&Object| {
        [ROLE, PROFILE].contains(&c.kind.as_str())
            && c.state == State::Wanted
            && !all.iter().any(|p| p.kind == c.kind && p.name == c.name)
    };
    for c in kids.iter().filter(of_it) {
        let mut l = PlanLine::new(c.label(), Action::Delete);
        l.why = format!("{} does not name this role any more", new.label());
        out.push(l);
    }
    for c in all {
        let label = format!("{}/{}", c.kind, c.name);
        if !has(&label) {
            let mut l = PlanLine::new(label, Action::Create);
            l.why = format!("part of {}", new.label());
            out.push(l);
        }
    }
    let mut gone: Vec<(usize, &Object)> = kids
        .iter()
        .filter(|c| c.kind == INSTANCE && c.state == State::Wanted)
        .filter_map(|c| Some((number(&new.name, &c.name)?, c)))
        .filter(|(n, _)| *n > count(new))
        .collect();
    gone.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
    for (_, c) in gone {
        let joined = c.status.get("identifier").and_then(Value::as_text).and_then(|i| by_instance(v, i));
        let mut l = PlanLine::new(c.label(), Action::Delete);
        l.why = match joined {
            Some(m) => format!(
                "{} has fewer machines: {} is emptied first, one machine at a time",
                new.label(),
                m.name
            ),
            None => format!("{} has fewer machines", new.label()),
        };
        out.push(l);
    }
    out
}
