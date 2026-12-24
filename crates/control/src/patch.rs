//! Patches: other values than Git says, for a while, in an installation for tests
//! (`core/spec15-test-environments.md`, section 4).
//!
//! A patch is a list of changes to finished objects. What the objects were without any patch is kept next to it, so
//! taking one away needs no repository. Objects, patches and the list of their numbers change in one transaction.
use crate::{
    api::Api,
    builtin::is_workload,
    cloud::{self, AccountRow},
    db::{NamespaceRow, Row, SourceRow, Tx, View},
    mode,
    people::Rights,
    plan::{Mistakes, Part, Planner, Refusal, check},
    refs,
    world::sleep_ms,
};
use kermanich_file::{Account, Desired, Loaded, Target};
use kermanich_model::{Id, Object, State, Value, object::Origin};
use kermanich_proto::{
    Fault,
    client::Reply,
    cluster::Role,
    env::{ChangeView, EnvReply, EnvRequest, PATCH_MAX_MS, PATCH_MS, PatchOf, PatchView, Patched, What},
    wire,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Path of the namespace, and `Kind/name`.
pub(crate) type Key = (String, String);
pub(crate) type Objects = BTreeMap<Key, Raw>;

/// These count for the whole installation, or reach other ones.
const NEVER: [&str; 8] =
    ["Entry", "Telemetry", "Upkeep", "NodeService", "Domain", "Promotion", "TargetSet", "TestPool"];
/// Fields of the main container that need no long path: `image=…`.
const SHORT: [&str; 4] = ["image", "command", "args", "env"];
const TICK_MS: u64 = 5_000;

/// An object without everything that the core adds while it runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Raw {
    pub(crate) kind: String,
    pub(crate) name: String,
    /// Complete, with defaults.
    pub(crate) spec: Value,
    origin: Origin,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum Change {
    Set(Vec<String>, Value),
    Unset(Vec<String>),
    Add(Raw),
    Remove,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Patch {
    number: u32,
    files: bool,
    at: u64,
    until: u64,
    changes: Vec<(Key, Change)>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Layer {
    pub owner: String,
    patches: Vec<Patch>,
    /// What the changed objects are without any patch. `None`: there is none.
    under: Vec<(Key, Option<Raw>)>,
}
/// The content is bytes with a sum, so that a damaged one, or one from a newer release, holds the target instead of
/// stopping the core.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PatchRow {
    #[serde(skip)]
    pub rev: u64,
    pub target: Id,
    /// Numbers are never used twice.
    last: u32,
    sum: String,
    content: Vec<u8>,
    /// Why the last one could not end when its time was over.
    #[serde(default)]
    stuck: String,
}
impl Row for PatchRow {
    const TABLE: kermanich_store::Table = "patches";
    fn key(&self) -> String {
        self.target.to_string()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}

fn sum(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|b| format!("{b:02x}")).collect()
}

impl Layer {
    /// `None`: nothing lies over this target. An error: something does, and nobody can say what.
    pub fn read(v: &View, s: &SourceRow) -> Result<Option<Layer>, String> {
        if s.patches.is_empty() {
            return Ok(None);
        }
        let row = v.row::<PatchRow>(s.target.as_str()).ok_or("the patches are gone from the store")?;
        if sum(&row.content) != row.sum {
            return Err("the patches are damaged".into());
        }
        let l: Layer = wire::decode(&row.content)
            .map_err(|_| "the patches are from another release, which wrote them in another way")?;
        let there: Vec<u32> = l.patches.iter().map(|p| p.number).collect();
        if there != s.patches {
            return Err(format!("there should be the patches {:?}, and there are {there:?}", s.patches));
        }
        Ok(Some(l))
    }
    /// The end of the one that ends last.
    pub fn until(&self) -> u64 {
        self.patches.iter().map(|p| p.until).max().unwrap_or(0)
    }
    fn touched(&self) -> BTreeSet<Key> {
        self.patches.iter().flat_map(|p| p.changes.iter().map(|c| c.0.clone())).collect()
    }
    /// All objects as they are without any patch.
    fn beneath(&self, running: &Objects) -> Objects {
        let mut all = running.clone();
        for (k, o) in &self.under {
            match o {
                Some(o) => drop(all.insert(k.clone(), o.clone())),
                None => drop(all.remove(k)),
            }
        }
        all
    }
    fn remember(&mut self, beneath: &Objects) {
        self.under = self.touched().into_iter().map(|k| (k.clone(), beneath.get(&k).cloned())).collect();
    }
    fn covered(&self, patch: usize, key: &Key, c: &Change) -> bool {
        let path = |c: &Change| match c {
            Change::Set(p, _) | Change::Unset(p) => p.clone(),
            _ => vec![],
        };
        let mine = path(c);
        let later = self.patches[patch + 1..].iter().flat_map(|p| &p.changes);
        later.filter(|c| c.0 == *key).any(|c| mine.starts_with(&path(&c.1)))
    }
}

/// The patches over the objects, one after the other. A change to an object that is not there has no effect.
fn laid(beneath: &Objects, patches: &[Patch]) -> Result<Objects, String> {
    let mut all = beneath.clone();
    for (k, c) in patches.iter().flat_map(|p| &p.changes) {
        match c {
            Change::Add(o) => drop(all.insert(k.clone(), o.clone())),
            Change::Remove => drop(all.remove(k)),
            Change::Set(path, to) => {
                if let Some(o) = all.get_mut(k) {
                    put(&mut o.spec, path, Some(to)).map_err(|e| format!("{}: {e}", k.1))?;
                }
            }
            Change::Unset(path) => {
                if let Some(o) = all.get_mut(k) {
                    put(&mut o.spec, path, None).map_err(|e| format!("{}: {e}", k.1))?;
                }
            }
        }
    }
    Ok(all)
}
/// `None` takes the last part of the path away.
fn put(v: &mut Value, path: &[String], to: Option<&Value>) -> Result<(), String> {
    let Some((first, rest)) = path.split_first() else {
        *v = to.cloned().unwrap_or(Value::Null);
        return Ok(());
    };
    if matches!(v, Value::Null) {
        if to.is_none() {
            return Ok(());
        }
        *v = Value::Map(Default::default());
    }
    let Value::Map(m) = v else {
        let what =
            if v.as_list().is_some() { "a list, and lists are replaced as a whole" } else { "one value" };
        return Err(format!("nothing is below `{first}`, because it would be in {what}"));
    };
    match (rest, to) {
        ([], None) => drop(m.remove(first)),
        ([], Some(to)) => drop(m.insert(first.clone(), to.clone())),
        (_, None) if !m.contains_key(first) => {}
        _ => put(m.entry(first.clone()).or_default(), rest, to)?,
    }
    Ok(())
}
fn difference(at: &mut Vec<String>, a: &Value, b: &Value, out: &mut Vec<Change>) {
    let (Value::Map(x), Value::Map(y)) = (a, b) else {
        if a != b {
            out.push(Change::Set(at.clone(), b.clone()));
        }
        return;
    };
    for k in x.keys().chain(y.keys()).collect::<BTreeSet<_>>() {
        at.push(k.clone());
        match (x.get(k), y.get(k)) {
            (Some(p), Some(q)) => difference(at, p, q, out),
            (None, Some(q)) => out.push(Change::Set(at.clone(), q.clone())),
            _ => out.push(Change::Unset(at.clone())),
        }
        at.pop();
    }
}
/// What makes the second out of the first.
fn between(a: &Objects, b: &Objects) -> Vec<(Key, Change)> {
    let mut out = Vec::new();
    for k in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
        match (a.get(k), b.get(k)) {
            (Some(x), Some(y)) => {
                let mut c = Vec::new();
                difference(&mut vec![], &x.spec, &y.spec, &mut c);
                out.extend(c.into_iter().map(|c| (k.clone(), c)));
            }
            (None, Some(y)) => out.push((k.clone(), Change::Add(y.clone()))),
            _ => out.push((k.clone(), Change::Remove)),
        }
    }
    out
}

/// The objects of a target that somebody wants, without those that a controller made. One whose delete waits for a
/// permit goes on working, but no file names it any more.
fn running(v: &View, target: &Id) -> Objects {
    let named = |o: &Object| o.state == State::Wanted && v.work(&o.id).waits.is_none();
    let all = v.of_target(target).into_iter().filter(|o| o.owner.is_none() && named(o));
    let raw = |o: Object| {
        let key = (v.path(&o.namespace), o.label());
        (key, Raw { kind: o.kind, name: o.name, spec: o.spec, origin: o.origin })
    };
    all.map(raw).collect()
}
fn source_of(v: &View, target: &Id) -> Result<SourceRow, Fault> {
    let s = v.row::<SourceRow>(target.as_str()).ok_or_else(|| {
        Fault::new("NotFound", format!("the target {target} was never applied here"))
            .fix("a patch lies over something that runs. Apply the target first")
    })?;
    match s.detached {
        true => Err(Fault::new("Detached", format!("the folder {} has left its repository", s.folder))
            .fix("bring the folder back first")),
        false => Ok(s),
    }
}
/// The target as its files describe it, from the store.
fn whole(
    v: &View,
    installation: &str,
    s: &SourceRow,
    objects: &Objects,
    patches: &Layer,
) -> Result<Loaded, Fault> {
    let mut spaces: Vec<(String, Id)> = v
        .rows::<NamespaceRow>("")
        .into_iter()
        .filter(|n| n.target == s.target && !n.leaving)
        .map(|n| (n.path, n.id))
        .collect();
    let root = spaces.iter().position(|n| n.1 == s.target);
    let root = root.ok_or_else(|| Fault::new("NotFound", "the target has no namespace any more"))?;
    let namespace = spaces.remove(root).0;
    let account = v.row::<AccountRow>(s.target.as_str()).map(|a| Account {
        cloud: a.place.cloud,
        account: a.place.account,
        region: a.place.region,
        manage: a.manage,
        correct: a.on_drift == kermanich_proto::cloud::OnDrift::Correct,
    });
    let one = |((path, label), o): (&Key, &Raw)| {
        let mut sources = BTreeMap::new();
        for p in &patches.patches {
            for (_, c) in p.changes.iter().filter(|c| c.0.0 == *path && c.0.1 == *label) {
                if let Change::Set(at, _) | Change::Unset(at) = c {
                    let who = format!("patch {} of {}", p.number, patches.owner);
                    sources.insert(format!("spec.{}", at.join(".")), (who, 0));
                }
            }
        }
        Desired {
            namespace: path.clone(),
            kind: o.kind.clone(),
            name: o.name.clone(),
            spec: o.spec.clone(),
            file: o.origin.file.clone(),
            line: o.origin.line,
            adopt: None,
            sources,
            // From the store, where the values of parameters stand already.
            given: BTreeMap::new(),
        }
    };
    Ok(Loaded {
        target: Target {
            id: s.target.clone(),
            installation: installation.into(),
            namespace,
            retire: false,
            account,
        },
        namespaces: spaces,
        objects: objects.iter().map(one).collect(),
    })
}

/// What becomes of the patches of one target.
enum Wish {
    Fields(Key, Vec<(Vec<String>, Value)>),
    /// Checked, with defaults.
    Files(Objects),
    /// Nothing named: all of them.
    Drop(BTreeSet<u32>),
}

impl Planner {
    async fn over(
        &self,
        who: &str,
        target: &Id,
        wish: &Wish,
        for_ms: u64,
        dry: bool,
    ) -> Result<kermanich_proto::client::Plan, Refusal> {
        let make = |v: &View, now: u64| -> Result<Part, Refusal> {
            let other = |e: String| Refusal::Other(Fault::new("BadPatch", e));
            let s = source_of(v, target).map_err(Refusal::Other)?;
            let row = v.row::<PatchRow>(target.as_str());
            let old = Layer::read(v, &s).map_err(|why| Refusal::Other(unreadable(&s, &why)))?;
            let present = running(v, target);
            let mut new = old.clone().unwrap_or_default();
            let beneath = new.beneath(&present);
            let before = laid(&beneath, &new.patches).map_err(other)?;
            let mut last = row.as_ref().map_or(0, |r| r.last);
            let changes = match wish {
                Wish::Drop(which) => {
                    new.patches.retain(|p| !which.is_empty() && !which.contains(&p.number));
                    None
                }
                Wish::Files(files) => {
                    // Whoever saves a file again means this one, and not both.
                    new.patches.retain(|p| !p.files);
                    Some(between(&beneath, files))
                }
                Wish::Fields(key, set) => {
                    let o = before.get(key).ok_or_else(|| other(format!("there is no {}", key.1)))?;
                    let one = |(path, to): &(Vec<String>, Value)| {
                        let path = long(&o.kind, path);
                        let c = if *to == Value::Null {
                            Change::Unset(path)
                        } else {
                            Change::Set(path, to.clone())
                        };
                        (key.clone(), c)
                    };
                    Some(set.iter().map(one).collect())
                }
            };
            if let Some(changes) = changes.filter(|c| !c.is_empty()) {
                refuse(&changes)?;
                if !new.owner.is_empty() && new.owner != who {
                    let text = format!(
                        "a patch of {} lies over this target, for another {}",
                        new.owner,
                        crate::why::duration(new.until().saturating_sub(now))
                    );
                    return Err(Refusal::Other(Fault::new("PatchedByOther", text).fix(
                        "wait, or ask them for `kermanich patch drop`. Two people need two environments",
                    )));
                }
                last += 1;
                let files = matches!(wish, Wish::Files(_));
                new.owner = who.into();
                new.patches.push(Patch { number: last, files, at: now, until: now + for_ms, changes });
            }
            let after = laid(&beneath, &new.patches).map_err(other)?;
            crate::pool::may_patch(v, target, who, &beneath, &after).map_err(Refusal::Other)?;
            if matches!(wish, Wish::Fields(..)) && after == before {
                return Err(Refusal::Other(Fault::new("NothingChanges", "it has these values already")));
            }
            let mut touched = old.as_ref().map(Layer::touched).unwrap_or_default();
            touched.extend(new.touched());
            new.remember(&beneath);
            let patched = new.touched();
            let origin = |k: &Key| {
                let from = after.get(k).map(|o| o.origin.clone()).unwrap_or_default();
                let by = if patched.contains(k) { new.owner.clone() } else { from.by.clone() };
                (k.clone(), Origin { target: Some(target.clone()), by, ..from })
            };
            let loaded = whole(v, &self.installation, &s, &after, &new).map_err(Refusal::Other)?;
            let touched = touched.iter().map(origin).collect();
            let from = crate::plan::From {
                repository: s.repository.clone(),
                folder: s.folder.clone(),
                commit: s.commit.clone(),
                by: who.into(),
            };
            let content = wire::encode(&new).map_err(|e| other(e.to_string()))?;
            let row = PatchRow {
                rev: row.as_ref().map_or(0, |r| r.rev),
                target: target.clone(),
                last,
                sum: sum(&content),
                content,
                stuck: String::new(),
            };
            let s = SourceRow { patches: new.patches.iter().map(|p| p.number).collect(), ..s };
            let write = move |v: &View, tx: &mut Tx| note(v, tx, old.as_ref(), &new, &s, &row);
            Ok(Part { loaded, from, touched, write: Box::new(write) })
        };
        self.part(&make, dry).await
    }
}
/// List, patches and the log, together with the objects.
fn note(v: &View, tx: &mut Tx, old: Option<&Layer>, new: &Layer, s: &SourceRow, row: &PatchRow) {
    tx.put(row.clone());
    tx.put(s.clone());
    let none = Layer::default();
    let old = old.unwrap_or(&none);
    let mut say = |p: &Patch, what: &str| {
        let detail = Value::map([
            ("patch", Value::Int(p.number.into())),
            ("folder", s.folder.as_str().into()),
            ("until", Value::Int(p.until as i64)),
            ("changes", Value::List(p.changes.iter().map(|c| in_words(&c.0, &c.1).into()).collect())),
        ]);
        let of: BTreeSet<&Key> = p.changes.iter().map(|c| &c.0).collect();
        let there = |k: &Key| v.named(&v.namespace_at(&k.0)?.id, &k.1);
        let objects: Vec<Object> = of.into_iter().filter_map(there).collect();
        for o in &objects {
            tx.audit(Some(o), what, detail.clone());
        }
        if objects.is_empty() {
            tx.audit(None, what, detail);
        }
    };
    let is_in = |l: &Layer, n: u32| l.patches.iter().any(|p| p.number == n);
    old.patches.iter().filter(|p| !is_in(new, p.number)).for_each(|p| say(p, "patch ended"));
    new.patches.iter().filter(|p| !is_in(old, p.number)).for_each(|p| say(p, "patched"));
}
fn in_words(k: &Key, c: &Change) -> String {
    match c {
        Change::Set(p, to) => format!("{} {} = {}", k.1, p.join("."), short(to)),
        Change::Unset(p) => format!("{} without {}", k.1, p.join(".")),
        Change::Add(_) => format!("{} is new", k.1),
        Change::Remove => format!("{} is gone", k.1),
    }
}
fn short(v: &Value) -> String {
    let t = v.as_text().map(str::to_owned);
    let t = t.or_else(|| v.to_json().ok().map(|j| j.to_string())).unwrap_or_default();
    if t.chars().count() > 80 { t.chars().take(79).chain(['…']).collect() } else { t }
}
/// `image` and the like mean the main container, where the kind itself has no such field.
fn long(kind: &str, path: &[String]) -> Vec<String> {
    let first = path.first().map(String::as_str).unwrap_or_default();
    let to = path.strip_prefix(&["spec".to_owned()]).unwrap_or(path);
    if is_workload(kind) && SHORT.contains(&first) {
        return ["pod", "containers", "main"]
            .map(String::from)
            .into_iter()
            .chain(to.iter().cloned())
            .collect();
    }
    to.to_vec()
}
fn refuse(changes: &[(Key, Change)]) -> Result<(), Refusal> {
    let no = |text: String, fix: &str| Err(Refusal::Other(Fault::new("NotPatchable", text).fix(fix)));
    for (k, c) in changes {
        let kind = k.1.split('/').next().unwrap_or_default();
        if NEVER.contains(&kind) {
            return no(
                format!("{}: a {kind} counts for the whole installation, or for others", k.1),
                "change it in the files of the target",
            );
        }
        if cloud::in_cloud(kind) {
            return no(
                format!("{} lies in an account of a cloud, and no patch goes there", k.1),
                "change it in the files of the target",
            );
        }
        if let Change::Set(p, _) | Change::Unset(p) = c
            && p.iter().any(String::is_empty)
        {
            return no(format!("{}: a path has names with dots between them", k.1), "for example copies=3");
        }
    }
    Ok(())
}
pub(crate) fn unreadable(s: &SourceRow, why: &str) -> Fault {
    Fault::new("PatchUnreadable", format!("{}: {why}. The target stays as it is", s.folder))
        .fix("`kermanich patch drop` goes back to what the files say")
}

/// Takes away what is over, and tries again if that fails. Only the leader runs this.
pub async fn run(p: Arc<Planner>) {
    loop {
        sleep_ms(TICK_MS).await;
        end(&p).await;
    }
}
pub async fn end(p: &Planner) {
    let v = p.db.view();
    let now = p.db.world.now();
    for s in v.rows::<SourceRow>("").into_iter().filter(|s| !s.patches.is_empty() && !s.detached) {
        // Unreadable: `status` says so, and a person decides.
        let Ok(Some(l)) = Layer::read(&v, &s) else { continue };
        let over: BTreeSet<u32> = l.patches.iter().filter(|p| p.until <= now).map(|p| p.number).collect();
        if over.is_empty() {
            continue;
        }
        let Err(why) = p.over("core", &s.target, &Wish::Drop(over), 0, false).await else { continue };
        let why = Fault::from(why).text;
        let Some(row) = v.row::<PatchRow>(s.target.as_str()).filter(|r| r.stuck != why) else { continue };
        let mut tx = p.db.tx("core");
        tx.put(PatchRow { stuck: why, ..row });
        // Whoever was faster has changed something, and the next look sees that.
        let _ = p.db.commit(tx).await;
    }
}

/// What lies over each target. Reads only.
pub(crate) fn list(v: &View) -> Vec<Patched> {
    let mut out = Vec::new();
    for s in v.rows::<SourceRow>("").into_iter().filter(|s| !s.patches.is_empty()) {
        let mut one = Patched {
            namespace: v.path(&s.target),
            folder: s.folder.clone(),
            repository: s.repository.clone(),
            owner: String::new(),
            patches: vec![],
            unreadable: String::new(),
            stuck: v.row::<PatchRow>(s.target.as_str()).map_or_else(String::new, |r| r.stuck),
        };
        match Layer::read(v, &s) {
            Ok(None) => continue,
            Err(why) => one.unreadable = why,
            Ok(Some(l)) => {
                one.owner = l.owner.clone();
                let under: Objects =
                    l.under.iter().filter_map(|(k, o)| Some((k.clone(), o.clone()?))).collect();
                one.patches = l.patches.iter().enumerate().map(|(i, p)| view(&l, &under, i, p)).collect();
            }
        }
        out.push(one);
    }
    out
}
fn view(l: &Layer, under: &Objects, i: usize, p: &Patch) -> PatchView {
    let change = |(k, c): &(Key, Change)| {
        let (what, path, after) = match c {
            Change::Set(p, to) => (What::Set, p.clone(), to.clone()),
            Change::Unset(p) => (What::Unset, p.clone(), Value::Null),
            Change::Add(o) => (What::Add, vec![], o.spec.clone()),
            Change::Remove => (What::Remove, vec![], Value::Null),
        };
        // Not with dots: a name in the path can have some itself.
        let step = |v: Option<&Value>, k: &String| v.and_then(Value::as_map).and_then(|m| m.get(k)).cloned();
        let before = under.get(k).map(|o| o.spec.clone());
        let before = path.iter().fold(before, |v, k| step(v.as_ref(), k)).filter(|_| !path.is_empty());
        ChangeView {
            namespace: k.0.clone(),
            object: k.1.clone(),
            what,
            path: path.join("."),
            before: before.unwrap_or_default(),
            after,
            covered: l.covered(i, k, c),
        }
    };
    PatchView {
        number: p.number,
        from_files: p.files,
        at: p.at,
        until: p.until,
        changes: p.changes.iter().map(change).collect(),
    }
}
/// For `why`: this object, or something that it uses, is not what Git says.
pub(crate) fn over_object(v: &View, o: &Object) -> Option<(String, String)> {
    let s = v.row::<SourceRow>(o.origin.target.as_ref()?.as_str())?;
    let fix = "`kermanich patch list` shows it, and `kermanich patch drop` ends it";
    let l = match Layer::read(v, &s) {
        Ok(l) => l?,
        Err(why) => return Some((format!("patches lie over its target, and {why}"), fix.into())),
    };
    let path = v.path(&o.namespace);
    let is = |label: &str| l.touched().contains(&(path.clone(), label.to_owned()));
    if is(&o.label()) {
        return Some((format!("it runs a patch of {} and not what the files say", l.owner), fix.into()));
    }
    let used = refs::uses(&o.kind, &o.spec).into_iter().map(|u| u.1).find(|r| is(r))?;
    Some((format!("it uses {used}, which has a patch of {}", l.owner), fix.into()))
}
/// For the state of a target whose repository has something new.
pub(crate) fn waits(v: &View, s: &SourceRow, now: u64) -> Option<(String, String)> {
    let fix = "it goes on by itself when the last one has ended, or after `kermanich patch drop`";
    match Layer::read(v, s) {
        Ok(l) => {
            let l = l?;
            let left = crate::why::duration(l.until().saturating_sub(now));
            Some((format!("patches of {} lie over it for another {left}", l.owner), fix.into()))
        }
        Err(why) => {
            let f = unreadable(s, &why);
            Some((f.text, f.fix))
        }
    }
}

impl Api {
    /// The target of an object that a person names.
    fn target_at(&self, v: &View, namespace: &str, label: &str) -> Result<Id, Fault> {
        let o = self.find(v, namespace, label)?;
        if let Some(owner) = o.owner.as_ref().and_then(|i| v.object(i)) {
            return Err(Fault::new("NotPatchable", format!("{label} is made by {}", owner.label()))
                .fix(format!("patch {}", owner.label())));
        }
        o.origin.target.ok_or_else(|| Fault::new("NotPatchable", format!("{label} belongs to no target")))
    }
    pub(crate) async fn env(&self, v: &View, who: &str, q: EnvRequest) -> Result<Reply, Fault> {
        let rights = Rights::of(v, who);
        // Commits of the whole target wait for a patch, so the right has to reach all of it.
        let whole = |target: &Id| {
            // What somebody has for a test is theirs, and nobody else's.
            if let Some(e) = crate::pool::of_namespace(v, target).filter(|e| !e.kept) {
                return crate::pool::held(v, who, &e.path).map(drop);
            }
            let its = v.rows::<NamespaceRow>("").into_iter().filter(|n| n.target == *target);
            its.map(|n| n.path).try_for_each(|p| rights.need(Role::Developer, &p))
        };
        match q {
            EnvRequest::Patches { namespace } => {
                let mut all = list(v);
                all.retain(|p| rights.may(Role::Viewer, &p.namespace));
                all.retain(|p| namespace.as_ref().is_none_or(|n| within(n, &p.namespace)));
                Ok(Reply::Env(EnvReply::Patches(all)))
            }
            EnvRequest::Patch { what, for_ms, plan } => {
                mode::look(&self.c).await.needed()?;
                crate::nodes::finished(v, "patches")?;
                let for_ms = if for_ms == 0 { PATCH_MS } else { for_ms };
                if for_ms > PATCH_MAX_MS {
                    return Err(Fault::new("TooLong", "a patch lasts 7 days at most. It can be laid again"));
                }
                let (target, wish) = match what {
                    PatchOf::Fields { namespace, label, set } => {
                        let t = self.target_at(v, &namespace, &label)?;
                        if set.is_empty() {
                            return Err(Fault::new("BadPatch", "nothing is named that should change")
                                .fix("for example copies=3"));
                        }
                        (t, Wish::Fields((namespace, label), set))
                    }
                    PatchOf::Files { files, target } => {
                        let l = self.load(files, &target, who, |r, p| r.need(Role::Developer, p))?.0;
                        (l.target.id.clone(), Wish::Files(from_files(v, &l)?))
                    }
                    PatchOf::Into { files, target, environment } => {
                        let l = self.load(files, &target, who, |r, p| r.need(Role::Viewer, p))?.0;
                        let (to, all) =
                            crate::pool::of_files(v, &environment, &l.target.id, from_files(v, &l)?)?;
                        (to, Wish::Files(all))
                    }
                };
                whole(&target)?;
                Ok(Reply::Plan(self.planner.over(who, &target, &wish, for_ms, plan).await?))
            }
            EnvRequest::Serves { target, objects } => {
                let its = v.rows::<SourceRow>("").into_iter().filter(|s| s.folder == target && !s.detached);
                let mut all: Vec<_> =
                    its.flat_map(|s| crate::serves::waits(&self.c, v, &s, &objects)).collect();
                all.retain(|n| rights.may(Role::Viewer, &n.namespace));
                Ok(Reply::Env(EnvReply::Serves(all)))
            }
            EnvRequest::Capture { namespace, name, without, plan } => {
                let c = self.begin_capture(who, &namespace, &name, &without, plan).await?;
                Ok(Reply::Env(EnvReply::Captures(vec![c])))
            }
            EnvRequest::Captures { namespace } => {
                let mut all = crate::capture::list(v);
                all.retain(|c| rights.may(Role::Viewer, &c.namespace));
                all.retain(|c| namespace.as_ref().is_none_or(|n| within(n, &c.namespace)));
                Ok(Reply::Env(EnvReply::Captures(all)))
            }
            EnvRequest::DropCapture { namespace, name } => {
                Ok(Reply::Done(self.drop_capture(who, &namespace, &name).await?))
            }
            EnvRequest::Pools { namespace } => {
                let all = crate::pool::list(v, &rights, namespace.as_deref(), self.db().world.now());
                if all.is_empty() {
                    // "There is none" would send people in production to look for one.
                    mode::look(&self.c).await.needed()?;
                }
                Ok(Reply::Env(EnvReply::Pools(all)))
            }
            EnvRequest::Take { namespace, pool, request, for_ms } => {
                let wish =
                    crate::pool::Wish { namespace: &namespace, pool: &pool, request: &request, for_ms };
                Ok(Reply::Env(self.take(who, wish).await?))
            }
            EnvRequest::Renew { environment, for_ms } => {
                Ok(Reply::Env(self.renew(who, &environment, for_ms).await?))
            }
            EnvRequest::Reset { environment, give } => {
                Ok(Reply::Env(self.reset(who, &environment, give).await?))
            }
            EnvRequest::DropEnvironment { environment } => {
                Ok(Reply::Done(self.drop_env(who, &environment).await?))
            }
            EnvRequest::Secret { namespace, label, key } => {
                Ok(Reply::Env(self.show_secret(who, &namespace, &label, &key).await?))
            }
            EnvRequest::Keep { environment, why } => {
                Ok(Reply::Env(self.keep_env(who, &environment, &why).await?))
            }
            // Not only in test mode: whatever lies there must be able to go.
            EnvRequest::DropPatch { namespace, number, plan } => {
                let row = v.namespace_at(&namespace);
                let row =
                    row.ok_or_else(|| Fault::new("NotFound", format!("there is no namespace {namespace}")))?;
                whole(&row.target)?;
                let s = source_of(v, &row.target)?;
                if number.map_or(s.patches.is_empty(), |n| !s.patches.contains(&n)) {
                    let which = number.map_or("no patch".into(), |n| format!("no patch {n}"));
                    return Err(Fault::new("NotFound", format!("{which} lies over {namespace}"))
                        .fix("kermanich patch list"));
                }
                match Layer::read(v, &s) {
                    Err(why) => return self.forget(who, &s.target, &why, plan).await,
                    Ok(Some(l)) if l.owner != who => {
                        rights.need(Role::Operator, &namespace).map_err(|f| {
                            Fault::new(
                                "NotAllowed",
                                format!("this is a patch of {}, and {}", l.owner, f.text),
                            )
                            .fix(format!("ask {} to end it", l.owner))
                        })?
                    }
                    Ok(_) => {}
                }
                let which = number.into_iter().collect();
                Ok(Reply::Plan(self.planner.over(who, &s.target, &Wish::Drop(which), 0, plan).await?))
            }
        }
    }
    /// A person ends patches that nobody can read. Nothing changes until the files are read again: only they still
    /// know what belongs there.
    async fn forget(&self, who: &str, target: &Id, why: &str, dry: bool) -> Result<Reply, Fault> {
        let s = source_of(&self.db().view(), target)?;
        let next = match s.repository.is_empty() {
            false => "the files of the repository are applied again within 30 seconds".to_owned(),
            true => format!("now apply its files again: `kermanich apply {}`", s.folder),
        };
        if !dry {
            self.change(who, |v, tx| {
                let s = source_of(v, target)?;
                // Meanwhile somebody may have ended them, and laid others.
                if Layer::read(v, &s).is_ok() {
                    return Err(Fault::new("Changed", "the patches can be read again").fix("ask again"));
                }
                tx.audit(
                    None,
                    "unreadable patches ended",
                    Value::map([("folder", s.folder.as_str().into()), ("why", why.into())]),
                );
                tx.put(SourceRow { patches: vec![], again: true, ..s });
                Ok(())
            })
            .await?;
        }
        Ok(Reply::Done(format!("nobody could read these patches: {why}. They are forgotten, and {next}")))
    }
}
pub(crate) fn within(outer: &str, path: &str) -> bool {
    outer == "/" || path == outer || path.strip_prefix(outer).is_some_and(|r| r.starts_with('/'))
}
/// The objects of local files, complete, after the checks that need no other object.
fn from_files(v: &View, l: &Loaded) -> Result<Objects, Fault> {
    let no = |text: String| {
        Err(Fault::new("NotPatchable", text)
            .fix("bring target.yaml and namespace.yaml back to what was applied"))
    };
    let s = source_of(v, &l.target.id)?;
    let now = whole(v, &l.target.installation, &s, &Objects::new(), &Layer::default())?;
    let spaces = |l: &Loaded| l.namespaces.iter().cloned().collect::<BTreeSet<_>>();
    if now.target != l.target {
        return no("a patch cannot change what target.yaml says".into());
    }
    if spaces(&now) != spaces(l) {
        return no("a patch cannot make, move or remove namespaces".into());
    }
    let mut bad = Mistakes::default();
    let mut out = Objects::new();
    for d in &l.objects {
        if d.adopt.is_some() {
            return no(format!("{}/{} is adopted, and a patch adopts nothing", d.kind, d.name));
        }
        if let Some(spec) = check(d, &mut bad) {
            let origin = Origin { file: d.file.clone(), line: d.line, ..Origin::default() };
            let key = (d.namespace.clone(), format!("{}/{}", d.kind, d.name));
            out.insert(key, Raw { kind: d.kind.clone(), name: d.name.clone(), spec, origin });
        }
    }
    let errors: Vec<_> = bad.0.into_iter().map(|m| m.error).collect();
    if errors.is_empty() { Ok(out) } else { Err(Refusal::Files(errors).into()) }
}

#[cfg(test)]
impl PatchRow {
    pub fn damaged(mut self) -> PatchRow {
        // It can still be read, and says something else.
        let mut l: Layer = wire::decode(&self.content).unwrap();
        l.owner = "eve".into();
        self.content = wire::encode(&l).unwrap();
        self
    }
    pub fn from_a_newer_release(mut self) -> PatchRow {
        self.content = wire::encode(&Value::map([("other", Value::Int(1))])).unwrap();
        self.sum = sum(&self.content);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Small numbers in a row that is the same in every run.
    struct Dice(u64);
    impl Dice {
        fn roll(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }
        fn value(&mut self, deep: u64) -> Value {
            match self.roll(if deep == 0 { 3 } else { 5 }) {
                0 => Value::Int(self.roll(3) as i64),
                1 => Value::text(["a", "b", ""][self.roll(3) as usize]),
                2 => Value::List((0..self.roll(3)).map(|i| Value::Int(i as i64)).collect()),
                _ => {
                    let n = self.roll(4);
                    Value::map(
                        (0..n).map(|_| (["x", "y", "a.b"][self.roll(3) as usize], self.value(deep - 1))),
                    )
                }
            }
        }
        fn objects(&mut self) -> Objects {
            let mut all = Objects::new();
            for n in 0..4 {
                if self.roll(4) == 0 {
                    continue;
                }
                let name = format!("o{n}");
                let spec = Value::map([("s", self.value(3)), ("t", self.value(2))]);
                let raw = Raw { kind: "Config".into(), name: name.clone(), spec, origin: Origin::default() };
                all.insert(("/x".to_owned(), format!("Config/{name}")), raw);
            }
            all
        }
    }

    #[test]
    fn a_difference_laid_over_the_first_gives_the_second() {
        let mut d = Dice(7);
        for _ in 0..3_000 {
            let (a, b) = (d.objects(), d.objects());
            let p = Patch { number: 1, files: true, at: 0, until: 1, changes: between(&a, &b) };
            assert_eq!(laid(&a, &[p]).unwrap(), b);
            assert_eq!(between(&a, &a), vec![]);
        }
    }
    /// Laid and taken away in any order, the last one leaves exactly what was there before the first.
    #[test]
    fn when_all_are_gone_everything_is_as_before() {
        let mut d = Dice(11);
        let mut kept = 0;
        for _ in 0..2_000 {
            let start = d.objects();
            let (mut l, mut running) = (Layer::default(), start.clone());
            for n in 1..=8 {
                let beneath = l.beneath(&running);
                assert_eq!(beneath, start);
                let mut next = l.clone();
                if d.roll(3) > 0 || l.patches.is_empty() {
                    let changes = between(&beneath, &d.objects());
                    next.patches.push(Patch { number: n, files: false, at: 0, until: 1, changes });
                } else {
                    next.patches.remove(d.roll(l.patches.len() as u64) as usize);
                }
                // Two patches can contradict each other. Then this step is refused, and nothing has happened.
                let Ok(now) = laid(&beneath, &next.patches) else { continue };
                next.remember(&beneath);
                kept += 1;
                (l, running) = (next, now);
            }
            assert_eq!(l.beneath(&running), start);
        }
        assert!(kept > 5_000, "{kept}");
    }
    #[test]
    fn a_path_ends_at_lists_and_at_values() {
        let path = |t: &str| t.split('.').map(String::from).collect::<Vec<_>>();
        let list = Value::List(vec![Value::Int(1)]);
        let mut v = Value::map([("a", list), ("b", Value::Int(1)), ("c", Value::Null)]);
        assert!(put(&mut v, &path("a.0"), Some(&Value::Int(2))).unwrap_err().contains("as a whole"));
        assert!(put(&mut v, &path("b.x"), Some(&Value::Int(2))).is_err());
        put(&mut v, &path("c.x.y"), Some(&Value::Int(2))).unwrap();
        put(&mut v, &path("c.no.y"), None).unwrap();
        assert_eq!(v.get("c"), Some(&Value::map([("x", Value::map([("y", Value::Int(2))]))])));
    }
    #[test]
    fn short_names_mean_the_main_container() {
        let p = |k: &str, t: &[&str]| long(k, &t.iter().map(|s| s.to_string()).collect::<Vec<_>>()).join("/");
        assert_eq!(p("Service", &["env", "LOG.LEVEL"]), "pod/containers/main/env/LOG.LEVEL");
        assert_eq!(p("Service", &["copies"]), "copies");
        assert_eq!(p("Service", &["spec", "copies"]), "copies");
        assert_eq!(p("Config", &["image"]), "image");
    }
}
