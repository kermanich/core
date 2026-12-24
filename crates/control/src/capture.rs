//! What the disks of a namespace hold at one moment: `spec15-test-environments.md`, section 5.
//!
//! No clock is involved. All programs end, every machine says that nobody has the disks open, and from then on it opens
//! them for nobody. Only when all of them have said it are the copies made, and only when all copies are there does
//! anything start again. So whatever one disk holds, the others hold what belongs to it.
//!
//! A capture is an object of its own, so a core that dies is followed by one that goes on, and its delete goes past the
//! same gate as every other. It is in no file: nobody can order one away by a commit.
use crate::{
    api::{Api, not_found},
    builtin::{
        Context, Controller, call, change, is_workload, next, place, refused, retiring, set, volume, wait,
        write,
    },
    db::{CopyRow, Intent, NamespaceRow, Row, RunState, SourceRow, Tx, View, VolumeRow, new_object},
    driver,
    limits::{self, Amounts},
    mode, nodes,
    people::Rights,
    pool::{self, EnvRow},
    rollout::RolloutRow,
    runs::WorkflowRow,
};
use kermanich_model::{Id, Loss, Object, State, Value, object::Origin};
use kermanich_proto::{
    BoxFuture, Fault,
    cluster::{Counted, Role},
    disk::COPIES,
    engine::{Effect, Next, Outcome, Perform, Reading, Step, Subject},
    env::{CaptureView, CapturedDisk, Stage},
    node::{VolumeIs, VolumeWant},
    secrets::{Recipe, Request, VersionRef},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const KIND: &str = "Capture";
/// So long may each stage take. Then programs matter more.
const LONGEST_MS: u64 = 600_000;
/// A copy that fails is tried again by its machine, but not for long: programs wait for it.
const FAILING_MS: u64 = 60_000;
/// What a program ends with that did not end by itself.
const KILLED: i32 = 137;
const CONTENT: &str = "content";
/// What the objects of a capture were. `None`: nobody can say it.
pub fn content(v: &View, id: &Id) -> Option<Vec<Kept>> {
    v.kept(id, CONTENT)
}

/// Nothing starts in these namespaces, and nothing in them changes, until this row goes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClosedRow {
    #[serde(skip)]
    pub rev: u64,
    /// The capture that it is for.
    pub by: Id,
    pub why: String,
    pub namespaces: Vec<Id>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaptureRow {
    #[serde(skip)]
    pub rev: u64,
    pub id: Id,
    pub by: String,
    pub stage: Stage,
    /// When this stage began.
    pub since: u64,
    pub began: u64,
    pub ended: u64,
    /// The namespace and those below it.
    pub namespaces: Vec<Id>,
    pub target: Id,
    pub commit: String,
    pub disks: Vec<Disk>,
    /// The values that fit to the data. They are its own, so it does not matter what becomes of the others.
    pub secrets: Vec<KeptSecret>,
    pub without: Vec<String>,
    pub stops: Vec<String>,
    pub killed: Vec<String>,
    pub why: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Disk {
    /// The volume that it is a copy of.
    pub of: Id,
    /// As in `Kept`.
    pub at: String,
    pub label: String,
    /// Its own ID, under which it has a `VolumeRow`.
    pub is: Id,
    pub node: Id,
    pub bytes: u64,
    pub filesystem: String,
    pub key: Option<VersionRef>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeptSecret {
    /// As in `Kept`.
    pub at: String,
    pub label: String,
    pub of: VersionRef,
    pub is: VersionRef,
}
macro_rules! row {
    ($t:ty, $table:literal, $id:ident) => {
        impl Row for $t {
            const TABLE: kermanich_store::Table = $table;
            fn key(&self) -> String {
                self.$id.to_string()
            }
            fn rev(&mut self) -> &mut u64 {
                &mut self.rev
            }
        }
    };
}
row!(ClosedRow, "closed", by);
row!(CaptureRow, "captures", id);

/// An object as it was, without what only this core knows of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    pub id: Id,
    /// Path from the namespace of the capture. Empty: that one itself.
    pub at: String,
    pub kind: String,
    pub name: String,
    pub owner: Option<Id>,
    pub origin: Origin,
    pub spec: Value,
}

/// What they count against a limit: their full size, as any volume does.
fn takes(disks: &[Disk]) -> Amounts {
    Amounts::from([(Counted::Disk, disks.iter().map(|d| d.bytes).sum())])
}
/// The same for a capture that is there. One that was given up counts what is left of it.
pub(crate) fn taken(v: &View, id: &Id) -> Amounts {
    let Some(r) = v.row::<CaptureRow>(id.as_str()) else { return Amounts::new() };
    takes(&r.disks.iter().filter(|d| is_there(v, &r, d)).cloned().collect::<Vec<_>>())
}
fn is_there(v: &View, r: &CaptureRow, d: &Disk) -> bool {
    // The first `Ready` ends `first`. One that only ever failed was never made.
    let made = |x: VolumeRow| {
        let never = matches!(x.want, VolumeWant::Captured { first: true, .. });
        !(never && x.state.as_ref().is_some_and(|s| s.1 == VolumeIs::Failed))
    };
    is_open(r.stage) || v.row::<VolumeRow>(d.is.as_str()).is_some_and(made)
}
/// For the alert about a full machine: what lies there for nothing until somebody signs.
pub(crate) fn useless(v: &View, node: &Id) -> Option<String> {
    let one = |r: CaptureRow| {
        let mine = r.disks.iter().filter(|d| d.node == *node && is_there(v, &r, d));
        let bytes: u64 = mine.map(|d| d.bytes).sum();
        let o = v.object(&r.id).filter(|_| r.stage == Stage::GivenUp && bytes > 0)?;
        let room = crate::why::room(bytes);
        let drop = format!("`kermanich env drop {} --namespace {}`", o.name, v.path(&o.namespace));
        Some(format!("a capture that was given up holds up to {room}, until {drop} is signed"))
    };
    let all: Vec<String> = v.rows::<CaptureRow>("").into_iter().filter_map(one).collect();
    (!all.is_empty()).then(|| all.join(". "))
}

/// Why nothing happens to this object just now.
pub fn closed(v: &View, o: &Object) -> Option<String> {
    let all = v.rows::<ClosedRow>("");
    all.into_iter().find(|c| o.id != c.by && c.namespaces.contains(&o.namespace)).map(|c| c.why)
}
/// Whom it concerns when a namespace is closed or opened.
pub fn concerned(v: &View, by: &str) -> Vec<Id> {
    let spaces = v.row::<CaptureRow>(by).map(|r| r.namespaces);
    let spaces = spaces.or_else(|| Some(v.row::<EnvRow>(by)?.namespaces())).unwrap_or_default();
    spaces.iter().flat_map(|n| v.in_namespace(n)).map(|o| o.id).collect()
}

fn is_open(s: Stage) -> bool {
    matches!(s, Stage::Stopping | Stage::Closing | Stage::Copying)
}
fn alive(v: &View, namespaces: &[Id]) -> Vec<(Object, CopyRow)> {
    let all = namespaces.iter().flat_map(|n| v.in_namespace(n)).filter(|o| is_workload(&o.kind));
    all.flat_map(|o| v.copies(&o.id).into_iter().map(move |c| (o.clone(), c)))
        .filter(|(_, c)| !c.is_over() && !c.is_finished())
        .collect()
}
/// Everything that makes itself felt when this one stops: what uses it or its owner, and so on.
fn users(v: &View, of: &Object) -> BTreeSet<Id> {
    let mut seen = BTreeSet::new();
    let mut look = vec![of.clone()];
    while let Some(o) = look.pop() {
        let above = o.owner.iter().filter_map(|i| v.object(i));
        // A part does not use what it is a part of, but whoever uses the whole uses the part.
        for u in above.chain(v.users(&o)) {
            if u.id != of.id && seen.insert(u.id.clone()) {
                look.push(u);
            }
        }
    }
    // Those that only have something made of them run nothing, their parts do.
    let parts: Vec<Id> = seen.iter().filter(|i| !is_above(v, of, i)).flat_map(|i| v.child_ids(i)).collect();
    seen.extend(parts);
    seen.remove(&of.id);
    seen
}
fn is_above(v: &View, o: &Object, id: &Id) -> bool {
    let mut at = o.owner.clone();
    while let Some(i) = at {
        if i == *id {
            return true;
        }
        at = v.object(&i).and_then(|o| o.owner);
    }
    false
}
/// Those of `programs` that nobody else of them uses. If they use each other in a circle, all.
fn first(v: &View, programs: &[Object]) -> Vec<Id> {
    let used = |o: &&Object| {
        let by = users(v, o);
        programs.iter().any(|p| by.contains(&p.id))
    };
    let free: Vec<Id> = programs.iter().filter(|o| !used(o)).map(|o| o.id.clone()).collect();
    if free.is_empty() { programs.iter().map(|o| o.id.clone()).collect() } else { free }
}
fn in_order(v: &View, mut programs: Vec<Object>) -> Vec<String> {
    let mut out = vec![];
    while !programs.is_empty() {
        let now = first(v, &programs);
        out.extend(programs.iter().filter(|o| now.contains(&o.id)).map(Object::label));
        programs.retain(|o| !now.contains(&o.id));
    }
    out
}

/// Data that is not on disks which belong to us, or not on one machine: nobody can hold it at that moment.
pub(crate) fn elsewhere(o: &Object) -> Option<&'static str> {
    let text = |f: &str| o.spec.get(f).and_then(Value::as_text);
    match o.kind.as_str() {
        _ if crate::cloud::in_cloud(&o.kind) => Some("it is in a cloud"),
        "Volume" if volume::shared(&o.spec).is_some() => Some("its files are on a server of somebody else"),
        "Volume" if crate::builtin::aws::is_class(o) => Some("it is a disk of the cloud"),
        "Volume" if crate::builtin::ceph::is_class(o) => {
            Some("it is on Ceph, and captures are made only of local disks so far")
        }
        "Postgres" if text("class") == Some("production") => {
            Some("captures are made only of databases of the class dev so far")
        }
        "Postgres" if text("class").unwrap_or("dev") != "dev" => {
            Some("its data is on a server that kermanich does not run")
        }
        "Postgres" => None,
        "Domain" => Some("its name leads to one place, and every environment would want it"),
        "Entry" => Some("its addresses can be in one place only, and every environment would want them"),
        k if crate::builtin::KINDS.contains(&k) => None,
        _ => Some("an add-on takes care of it, and only that one knows where its data is"),
    }
}

/// What an environment never has: captures and pools themselves, and what speaks for the whole installation or for
/// other targets. A second one would wake people up, order machines or roll out targets.
pub(crate) fn is_left_out(kind: &str) -> bool {
    let all = ["Alert", "NodeGroup", "Promotion", "TargetSet", "Telemetry", "Upkeep"];
    [KIND, pool::POOL, pool::KIND].contains(&kind) || all.contains(&kind)
}

/// What a capture of this namespace is made of, or why there can be none now.
struct Found {
    row: CaptureRow,
    content: Vec<Kept>,
}
fn find(v: &View, c: &Context, path: &str, without: &[String]) -> Result<Found, Fault> {
    let no = |code: &str, text: String, fix: &str| Err(Fault::new(code, text).fix(fix));
    let top = v.namespace_at(path).ok_or_else(|| not_found(format!("there is no namespace {path}")))?;
    let below =
        |n: &NamespaceRow| n.path == path || n.path.starts_with(&format!("{}/", path.trim_end_matches('/')));
    if let Some(e) = pool::of_namespace(v, &top.id).filter(|e| !e.kept) {
        let text = format!("{} is an environment, and it is reset", e.path);
        return no("IsEnvironment", text, "capture the namespace that its pool was made from");
    }
    // The environments of a pool lie below it, and are no part of it.
    let trial = |n: &NamespaceRow| pool::of_namespace(v, &n.id).is_some_and(|e| !e.kept);
    let all = v.rows::<NamespaceRow>("").into_iter();
    let mut spaces: Vec<NamespaceRow> = all.filter(|n| below(n) && !trial(n)).collect();
    spaces.sort_by(|a, b| a.path.cmp(&b.path));
    if let Some(other) = spaces.iter().find(|n| n.target != top.target) {
        let text = format!("{} belongs to another target than {path}", other.path);
        return no("TwoTargets", text, "capture one of the namespaces of a target");
    }
    let namespaces: Vec<Id> = spaces.iter().map(|n| n.id.clone()).collect();
    if let Some(r) =
        v.rows::<ClosedRow>("").iter().find(|r| r.namespaces.iter().any(|n| namespaces.contains(n)))
    {
        return no("Busy", r.why.clone(), "wait until it is over: `kermanich env captures`");
    }
    let source = v.row::<SourceRow>(top.target.as_str());
    if source.as_ref().is_some_and(|s| !s.patches.is_empty()) {
        let text = "patches lie over it, so it is not what the files say".to_owned();
        return no("Patched", text, "kermanich patch drop");
    }
    if source.as_ref().is_some_and(|s| s.detached) {
        return no("Detached", "its folder is gone".into(), "bring the folder back");
    }
    let mut all: Vec<(String, Object)> = vec![];
    for n in &spaces {
        let at = n.path[path.len()..].trim_start_matches('/').to_owned();
        all.extend(
            v.in_namespace(&n.id).into_iter().filter(|o| !is_left_out(&o.kind)).map(|o| (at.clone(), o)),
        );
    }
    if let Some(l) = without.iter().find(|l| !all.iter().any(|(_, o)| o.label() == **l)) {
        return Err(not_found(format!("there is no {l} in {path}, so it cannot be left out")));
    }
    // With all of its parts.
    let left = |o: &Object| {
        let is = |o: &Object| without.contains(&o.label());
        is(o) || all.iter().any(|(_, x)| is(x) && is_above(v, o, &x.id))
    };
    for (_, o) in all.iter().filter(|(_, o)| !left(o)) {
        let label = o.label();
        if let Some(why) = elsewhere(o) {
            return no("NotCapturable", format!("{label}: {why}"), &format!("--without {label}"));
        }
        if o.state != State::Wanted {
            return no(
                "NotReady",
                format!("{label} is being deleted"),
                "wait, or leave it out with --without",
            );
        }
        let runs = v.runs(&o.id).iter().any(|r| r.state == RunState::Active);
        let runs = runs || v.rows::<WorkflowRow>("open/").iter().any(|r| r.object == o.id);
        if runs {
            return no("Running", format!("{label} is running"), "wait until it has ended");
        }
        if v.row::<RolloutRow>(o.id.as_str()).is_some_and(|r| r.run.is_some()) {
            return no("Running", format!("{label} gets a new version just now"), "wait until it has ended");
        }
        if v.row::<Intent>(o.id.as_str()).is_some() || !o.is_ready() {
            let why = o.condition("Ready").filter(|_| !o.is_ready()).map(|c| format!(": {}", c.text));
            let text = format!("{label} is not ready{}", why.unwrap_or_default());
            return no("NotReady", text, "a capture holds only what works. Wait, or repair it");
        }
    }
    let mut disks = vec![];
    for (at, o) in all.iter().filter(|(_, o)| o.kind == "Volume" && !left(o)) {
        let Some(r) = v.row::<VolumeRow>(o.id.as_str()) else {
            return no("NotReady", format!("{} has no disk yet", o.label()), "wait");
        };
        if !nodes::knows(v, &r.node, COPIES) {
            let text = format!("the agent on {} does not know captures", machine(v, &r.node));
            return no("TooOld", text, "kermanich upgrade");
        }
        let is = c.db.world.id();
        let key = r.key.as_ref().map(|k| VersionRef { secret: is.clone(), version: 1, ..k.clone() });
        disks.push(Disk {
            of: o.id.clone(),
            at: at.clone(),
            label: o.label(),
            is,
            node: r.node,
            bytes: volume::bytes(o),
            filesystem: volume::filesystem(o),
            key,
        });
    }
    if disks.is_empty() {
        let text = format!("nothing in {path} has a disk, so there is nothing to hold");
        return no("NoData", text, "a new environment needs no capture for this");
    }
    let mut need: BTreeMap<&Id, u64> = BTreeMap::new();
    disks.iter().for_each(|d| *need.entry(&d.node).or_default() += d.bytes);
    for (n, bytes) in need {
        if c.nodes.without_room(bytes, |n| volume::coming(v, n)).contains(n) {
            let text = format!("{} has no room for {} more", machine(v, n), crate::why::room(bytes));
            return no("NoRoom", text, "delete old captures or snapshots there");
        }
    }
    if let Some(full) = limits::full(v, &top.id, &takes(&disks), &[], c.db.world.now()) {
        let fix = format!("delete old captures there, or ask an owner for more: kermanich limit list {path}");
        return no("OverLimit", full.why, &fix);
    }
    let secrets = all.iter().filter(|(_, o)| o.kind == "Secret" && !left(o));
    let secrets = secrets.map(|(at, o)| (at, o, crate::builtin::secret::what(o, crate::courier::version(o))));
    let kept = |(at, o, of): (&String, &Object, VersionRef)| KeptSecret {
        at: at.clone(),
        label: o.label(),
        is: VersionRef { secret: c.db.world.id(), version: 1, namespace: top.id.clone() },
        of,
    };
    let secrets = secrets.filter(|s| s.2.version > 0).map(kept).collect();
    let programs = all.iter().map(|a| &a.1).filter(|o| is_workload(&o.kind) && !v.copies(&o.id).is_empty());
    let content = all.iter().filter(|(_, o)| !left(o)).map(|(at, o)| Kept {
        id: o.id.clone(),
        at: at.clone(),
        kind: o.kind.clone(),
        name: o.name.clone(),
        owner: o.owner.clone(),
        origin: o.origin.clone(),
        spec: o.spec.clone(),
    });
    let now = c.db.world.now();
    Ok(Found {
        content: content.collect(),
        row: CaptureRow {
            rev: 0,
            id: c.db.world.id(),
            by: String::new(),
            stage: Stage::Stopping,
            since: now,
            began: now,
            ended: 0,
            namespaces,
            target: top.target,
            commit: source.map(|s| s.commit).unwrap_or_default(),
            disks,
            secrets,
            without: without.to_vec(),
            stops: in_order(v, programs.cloned().collect()),
            killed: vec![],
            why: String::new(),
        },
    })
}
pub(crate) fn machine(v: &View, node: &Id) -> String {
    v.row::<nodes::MachineRow>(node.as_str()).map_or_else(|| node.short().into(), |m| m.name)
}

// ---- what people ask ----

fn view(v: &View, path: String, name: String, r: &CaptureRow, stage: Option<Stage>) -> CaptureView {
    let disk =
        |d: &Disk| CapturedDisk { label: d.label.clone(), machine: machine(v, &d.node), bytes: d.bytes };
    CaptureView {
        namespace: path,
        name,
        stage,
        by: r.by.clone(),
        began: r.began,
        ended: r.ended,
        commit: r.commit.clone(),
        // Of one that was given up only what is there of it.
        disks: r.disks.iter().filter(|d| stage.is_none() || is_there(v, r, d)).map(disk).collect(),
        stops: r.stops.clone(),
        without: r.without.clone(),
        killed: r.killed.clone(),
        why: r.why.clone(),
    }
}
pub(crate) fn list(v: &View) -> Vec<CaptureView> {
    let rows = v.rows::<CaptureRow>("").into_iter();
    let mut all: Vec<CaptureView> = rows
        .filter_map(|r| {
            let o = v.object(&r.id)?;
            Some(view(v, v.path(&o.namespace), o.name, &r, Some(r.stage)))
        })
        .collect();
    all.sort_by(|a, b| (&a.namespace, b.began).cmp(&(&b.namespace, a.began)));
    all
}
impl Api {
    pub(crate) async fn begin_capture(
        &self,
        who: &str,
        path: &str,
        name: &str,
        without: &[String],
        dry: bool,
    ) -> Result<CaptureView, Fault> {
        mode::look(&self.c).await.needed()?;
        Rights::of(&self.db().view(), who).need(Role::Operator, path)?;
        if !kermanich_file::valid_name(name) {
            return Err(Fault::new("BadName", format!("`{name}` is no name"))
                .fix("use up to 63 small letters, digits and `-`"));
        }
        crate::words::ready(&self.db().view(), 3, "captures")?;
        self.change(who, |v, tx| {
            let mut f = find(v, &self.c, path, without)?;
            f.row.by = who.into();
            let space = &f.row.namespaces[0];
            let label = format!("{KIND}/{name}");
            if v.named(space, &label).is_some() {
                return Err(Fault::new("Exists", format!("there is a capture {name} of {path} already"))
                    .fix(format!("take another name, or `kermanich env drop {name} --namespace {path}`")));
            }
            if dry {
                return Ok(view(v, path.into(), name.into(), &f.row, None));
            }
            limits::take(v, tx, space, &takes(&f.row.disks), 1).map_err(|o| match o {
                Outcome::Refused { fault, .. } => fault,
                o => Fault::new("OverLimit", format!("{o:?}")),
            })?;
            // Nobody else has begun something for this namespace since it was looked at.
            f.row.namespaces.iter().filter_map(|n| v.namespace(n)).for_each(|n| tx.put(n));
            let mut o = new_object(f.row.id.clone(), KIND, space.clone(), name, Value::Null, tx.now);
            o.origin.by = who.into();
            tx.save(None, &o);
            tx.put(ClosedRow {
                rev: 0,
                by: o.id.clone(),
                why: format!("{path} is captured as {name}, and everything waits until that is done"),
                namespaces: f.row.namespaces.clone(),
            });
            tx.keep(&o.id, CONTENT, &f.content);
            let disks = f.row.disks.iter().map(|d| Value::from(d.label.as_str())).collect();
            let left = without.iter().map(|w| Value::from(w.as_str())).collect();
            let detail = [("disks", Value::List(disks)), ("without", Value::List(left))];
            tx.audit(Some(&o), "capture ordered", Value::map(detail));
            tx.put(f.row.clone());
            Ok(view(v, path.into(), name.into(), &f.row, Some(f.row.stage)))
        })
        .await
    }
    /// Not only in test mode: whatever lies there must be able to go. The gate asks for the signature.
    pub(crate) async fn drop_capture(&self, who: &str, path: &str, name: &str) -> Result<String, Fault> {
        Rights::of(&self.db().view(), who).need(Role::Operator, path)?;
        self.change(who, |v, tx| {
            let o = self.find(v, path, &format!("{KIND}/{name}"))?;
            if let Some(who) = pool::needs(v, &o) {
                return Err(Fault::new("InUse", who).fix("name another capture in the pool first"));
            }
            let r = v.row::<CaptureRow>(o.id.as_str());
            driver::order_delete_alone(tx, v, &o, &format!("capture {}", o.id), false);
            let empty = r.is_none_or(|r| !v.rows::<VolumeRow>("").iter().any(|d| of_it(&r, d)));
            Ok(match empty {
                true => format!("{name} goes. It holds no disk"),
                false => {
                    format!("{name} waits for a signature, because its disks go with it: `kermanich approve`")
                }
            })
        })
        .await
    }
}
fn of_it(r: &CaptureRow, d: &VolumeRow) -> bool {
    r.disks.iter().any(|x| x.is == d.volume)
}

// ---- step by step ----

pub struct Captures;

#[derive(Debug, Serialize, Deserialize)]
pub struct Seen {
    /// `None`: nothing is known of it any more.
    stage: Option<Stage>,
    since: u64,
    /// Copies that have to end now. The others wait until these are gone.
    stop: Vec<Id>,
    /// Programs that still run.
    alive: Vec<String>,
    /// Disks of this stage that are not there yet, and why.
    open: Vec<String>,
    failed: bool,
    /// Disks of the capture that some machine has or was told to make.
    parts: Vec<String>,
    /// They were ordered to go.
    ordered: bool,
    keys: bool,
    why: String,
}
/// The copies to stop now, and all programs that still run.
pub(crate) fn ending(v: &View, namespaces: &[Id]) -> (Vec<Id>, Vec<String>) {
    let all = alive(v, namespaces);
    let mut programs: Vec<Object> = vec![];
    for (o, _) in &all {
        if !programs.iter().any(|p| p.id == o.id) {
            programs.push(o.clone());
        }
    }
    let now = first(v, &programs);
    let stop = all.iter().filter(|(o, c)| c.stop.is_none() && now.contains(&o.id));
    (stop.map(|a| a.1.id.clone()).collect(), programs.iter().map(Object::label).collect())
}
fn seen(v: &View, id: &Id) -> Seen {
    let mut s = Seen {
        stage: None,
        since: 0,
        stop: vec![],
        alive: vec![],
        open: vec![],
        failed: false,
        parts: vec![],
        ordered: false,
        keys: false,
        why: String::new(),
    };
    let Some(r) = v.row::<CaptureRow>(id.as_str()) else { return s };
    (s.stage, s.since, s.why) = (Some(r.stage), r.since, r.why.clone());
    s.keys = !r.secrets.is_empty() || r.disks.iter().any(|d| d.key.is_some());
    if r.stage == Stage::Stopping {
        (s.stop, s.alive) = ending(v, &r.namespaces);
    }
    for d in &r.disks {
        let own = v.row::<VolumeRow>(d.is.as_str());
        let state = own.as_ref().and_then(answer);
        let gone = own.as_ref().is_some_and(|r| {
            let dead = v.row::<nodes::MachineRow>(r.node.as_str()).is_some_and(|m| m.gone());
            r.want == VolumeWant::Destroyed
                && (matches!(state, Some(VolumeIs::Destroyed | VolumeIs::Missing)) || dead)
        });
        if let Some(r) = own.as_ref().filter(|_| !gone) {
            s.parts.push(format!("{} ({})", d.label, crate::why::room(d.bytes)));
            s.ordered |= r.want == VolumeWant::Destroyed;
        }
        let (there, text) = match r.stage {
            Stage::Closing => (closed_for(v, d, id), v.row::<VolumeRow>(d.of.as_str()).map(|r| r.text)),
            _ => (state == Some(VolumeIs::Ready), own.map(|r| r.text)),
        };
        s.failed |= r.stage == Stage::Copying && matches!(state, Some(VolumeIs::Failed | VolumeIs::Missing));
        if !there {
            let text = text.filter(|t| !t.is_empty()).map_or_else(String::new, |t| format!(": {t}"));
            s.open.push(format!("{} on {}{text}", d.label, machine(v, &d.node)));
        }
    }
    s
}
/// What the machine says to the last order, and to no earlier one.
fn answer(r: &VolumeRow) -> Option<VolumeIs> {
    r.state.filter(|(order, _)| *order == r.order).map(|s| s.1)
}
/// The machine of this disk has said that nobody has it open, and that it opens it for nobody.
fn closed_for(v: &View, d: &Disk, id: &Id) -> bool {
    v.row::<VolumeRow>(d.of.as_str()).is_some_and(|r| {
        r.node == d.node
            && r.closed_for.as_ref() == Some(id)
            && r.closed.as_ref() == Some(id)
            && answer(&r) == Some(VolumeIs::Ready)
    })
}
fn decide(s: &Subject, seen: &Seen) -> Step {
    let Some(stage) = seen.stage else { return Step::Gone };
    let late = s.now.saturating_sub(seen.since) > LONGEST_MS;
    let give_up = |why: String| change("give-up", Value::map([("why", why.into())]));
    if retiring(s) {
        return match () {
            () if is_open(stage) => give_up("somebody ended it".into()),
            () if seen.ordered => wait(2, format!("its disks go: {}", seen.parts.join(", "))),
            () if !seen.parts.is_empty() => {
                let what = format!("what was captured, for good: {}", seen.parts.join(", "));
                call("destroy", Effect::Delete, Loss::Named(what), Value::Null)
            }
            () if seen.keys && !s.done.iter().any(|d| d.step == "forget-keys") => {
                change("forget-keys", Value::Null)
            }
            () => Step::Gone,
        };
    }
    let open = seen.open.join(", ");
    match stage {
        Stage::Stopping if late => {
            give_up(format!("these did not end within 10 minutes: {}", seen.alive.join(", ")))
        }
        Stage::Stopping if seen.alive.is_empty() => change("close", Value::Null),
        Stage::Stopping if !seen.stop.is_empty() => {
            let which = seen.stop.iter().map(|i| i.as_str().into()).collect();
            change("stop", Value::map([("copies", Value::List(which))]))
        }
        Stage::Stopping => wait(1, format!("these are ending: {}", seen.alive.join(", "))),
        Stage::Closing | Stage::Copying if seen.open.is_empty() => {
            change(if stage == Stage::Closing { "copy" } else { "complete" }, Value::Null)
        }
        Stage::Closing if late => give_up(format!("these were not closed within 10 minutes: {open}")),
        Stage::Closing => wait(1, format!("these are being closed: {open}")),
        Stage::Copying if late || seen.failed && s.now.saturating_sub(seen.since) > FAILING_MS => {
            give_up(format!("these could not be copied: {open}"))
        }
        Stage::Copying => wait(1, format!("these are being copied: {open}")),
        Stage::Done => Step::Settled { recheck_seconds: 3600 },
        Stage::GivenUp => Step::Failed(
            Fault::new("GivenUp", format!("it was given up: {}", seen.why))
                .fix(format!("delete it and try again: `kermanich env drop {}`", s.object.name)),
        ),
    }
}
impl Controller for Captures {
    const KIND: &'static str = KIND;
    type Seen = Seen;
    fn look<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<Seen, Reading>> {
        Box::pin(async move { Ok(seen(&c.db.view(), &s.object.id)) })
    }
    fn next(&self, s: &Subject, seen: Seen) -> Next {
        let mut n = next(s, decide(s, &seen));
        if let Some(stage) = seen.stage {
            set(&mut n.status, "stage", format!("{stage:?}").as_str().into());
        }
        n
    }
    fn act<'a>(&'a self, c: &'a Context, p: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            let id = &p.subject.object.id;
            let gone = || refused("Changed", "the capture is gone");
            let step = p.call.step.as_str();
            match step {
                "stop" => {
                    let which = crate::builtin::ids(p.call.request.get("copies"));
                    write(c, |v, tx| {
                        place::stop(v, tx, &which, "a capture is made");
                        Ok(())
                    })
                    .await
                }
                "close" => write(c, |v, tx| close(v, tx, &v.row(id.as_str()).ok_or_else(gone)?)).await,
                "copy" => {
                    if let Err(fault) = mode::look(c).await.needed() {
                        return Outcome::Refused { fault, permanent: false };
                    }
                    let Some(r) = c.db.view().row::<CaptureRow>(id.as_str()) else { return gone() };
                    // The keys are there before anything names them. To ask again for the same one changes nothing.
                    for what in r.disks.iter().filter_map(|d| d.key.clone()) {
                        let keys = vec![("key".into(), Recipe::Bytes(volume::KEY_BYTES))];
                        if let Err(fault) = c.courier.ask(Request::Generate { what, keys }).await {
                            return Outcome::Refused { fault, permanent: false };
                        }
                    }
                    for s in &r.secrets {
                        let ask = Request::Copy { from: s.of.clone(), to: s.is.clone() };
                        if let Err(fault) = c.courier.ask(ask).await {
                            return Outcome::Refused { fault, permanent: false };
                        }
                    }
                    write(c, |v, tx| copy(v, tx, &v.row(id.as_str()).ok_or_else(gone)?)).await
                }
                "complete" => write(c, |v, tx| complete(v, tx, &v.row(id.as_str()).ok_or_else(gone)?)).await,
                "give-up" => {
                    let why = p.call.request.get("why").and_then(Value::as_text).unwrap_or("").to_owned();
                    write(c, |v, tx| {
                        let r: CaptureRow = v.row(id.as_str()).ok_or_else(gone)?;
                        if is_open(r.stage) {
                            tx.audit(
                                v.object(id).as_ref(),
                                "capture given up",
                                Value::map([("why", why.as_str().into())]),
                            );
                            open(v, tx, CaptureRow { stage: Stage::GivenUp, why: why.clone(), ..r });
                        }
                        Ok(())
                    })
                    .await
                }
                "destroy" => {
                    write(c, |v, tx| {
                        let r: CaptureRow = v.row(id.as_str()).ok_or_else(gone)?;
                        for d in r.disks.iter().filter_map(|d| v.row::<VolumeRow>(d.is.as_str())) {
                            if d.want != VolumeWant::Destroyed {
                                tx.put(VolumeRow { want: VolumeWant::Destroyed, order: d.order + 1, ..d });
                            }
                        }
                        Ok(())
                    })
                    .await
                }
                "forget-keys" => {
                    let r = c.db.view().row::<CaptureRow>(id.as_str());
                    let what = r.into_iter().flat_map(|r| {
                        let keys = r.disks.into_iter().filter_map(|d| d.key);
                        keys.chain(r.secrets.into_iter().map(|s| s.is)).collect::<Vec<_>>()
                    });
                    let what = what.collect();
                    match c.courier.ask(Request::Forget { what, permit: p.token.clone() }).await {
                        Ok(_) => crate::builtin::done(),
                        Err(fault) => Outcome::Refused { fault, permanent: false },
                    }
                }
                s => refused("Bug", format!("unknown step {s}")),
            }
        })
    }
}
fn stage(tx: &mut Tx, r: &CaptureRow, to: Stage) {
    tx.put(CaptureRow { stage: to, since: tx.now, ..r.clone() });
}
/// Nothing runs any more. Now every machine closes its disks and says so.
fn close(v: &View, tx: &mut Tx, r: &CaptureRow) -> Result<(), Outcome> {
    if r.stage != Stage::Stopping {
        return Ok(());
    }
    if let Some((o, _)) = alive(v, &r.namespaces).first() {
        return Err(refused("Changed", format!("{} still runs", o.label())));
    }
    let mut r = r.clone();
    for (o, c) in r
        .namespaces
        .iter()
        .flat_map(|n| v.in_namespace(n))
        .flat_map(|o| v.copies(&o.id).into_iter().map(move |c| (o.label(), c)))
    {
        // Those that ended long before have nothing to do with this moment.
        let hard = c.lost || c.exit_code == Some(KILLED);
        if c.stop.as_deref() == Some("a capture is made") && hard && !r.killed.contains(&o) {
            r.killed.push(o);
        }
    }
    for d in &r.disks {
        let Some(row) = v.row::<VolumeRow>(d.of.as_str()).filter(|x| x.node == d.node) else {
            return Err(refused("Changed", format!("{} is not where it was", d.label)));
        };
        tx.put(VolumeRow { closed_for: Some(r.id.clone()), closed: None, order: row.order + 1, ..row });
    }
    stage(tx, &r, Stage::Closing);
    Ok(())
}
/// All of them are closed, on all machines, in one picture of the store. From here on nothing can change on any of
/// them until `open`, so the copies hold the same moment, whenever each of them is made.
fn copy(v: &View, tx: &mut Tx, r: &CaptureRow) -> Result<(), Outcome> {
    if r.stage != Stage::Closing {
        return Ok(());
    }
    for d in &r.disks {
        if !closed_for(v, d, &r.id) {
            return Err(refused("NotClosed", format!("{} is not closed", d.label)));
        }
        let of = v.row::<VolumeRow>(d.of.as_str()).ok_or_else(|| refused("Changed", "a disk is gone"))?;
        tx.put(VolumeRow {
            rev: 0,
            volume: d.is.clone(),
            node: d.node.clone(),
            order: 1,
            want: VolumeWant::Captured {
                of: d.of.clone(),
                capture: r.id.clone(),
                first: true,
                key: d.key.clone(),
                key_of: of.key.filter(|_| d.key.is_some()),
            },
            state: None,
            text: String::new(),
            trashed_at: 0,
            holder: None,
            key: d.key.clone(),
            encrypted: None,
            snapshots: vec![],
            trim: None,
            cloud: None,
            closed_for: None,
            closed: None,
            copies: None,
        });
    }
    stage(tx, r, Stage::Copying);
    Ok(())
}
/// All copies are there, and no disk was opened meanwhile. Only now does the capture count.
fn complete(v: &View, tx: &mut Tx, r: &CaptureRow) -> Result<(), Outcome> {
    if r.stage != Stage::Copying {
        return Ok(());
    }
    for d in &r.disks {
        let there = v.row::<VolumeRow>(d.is.as_str()).is_some_and(|x| answer(&x) == Some(VolumeIs::Ready));
        if !there || !closed_for(v, d, &r.id) {
            return Err(refused("NotThere", format!("{} is not copied, or was opened meanwhile", d.label)));
        }
    }
    tx.audit(v.object(&r.id).as_ref(), "captured", Value::Null);
    open(v, tx, CaptureRow { stage: Stage::Done, ..r.clone() });
    Ok(())
}
/// The disks may be used again, and everything goes on.
fn open(v: &View, tx: &mut Tx, r: CaptureRow) {
    for d in r.disks.iter().filter_map(|d| v.row::<VolumeRow>(d.of.as_str())) {
        if d.closed_for.as_ref() == Some(&r.id) {
            tx.put(VolumeRow { closed_for: None, closed: None, order: d.order + 1, ..d });
        }
    }
    if let Some(c) = v.row::<ClosedRow>(r.id.as_str()) {
        tx.drop_row(c);
    }
    tx.put(CaptureRow { since: tx.now, ended: tx.now, ..r });
}
/// Its object is gone, past the gate, and its disks before it.
pub(crate) fn removed(v: &View, tx: &mut Tx, o: &Object, pass: &crate::gate::Pass) {
    let Some(r) = v.row::<CaptureRow>(o.id.as_str()) else { return };
    for d in r.disks.iter().filter_map(|d| v.row::<VolumeRow>(d.is.as_str())) {
        tx.remove_volume(d, pass);
    }
    tx.drop_row(r);
}
