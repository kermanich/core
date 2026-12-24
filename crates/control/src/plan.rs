//! From files to a list of changes, and from that list to the store.
//!
//! Planning writes nothing. Applying plans again on the newest state and commits exactly that plan,
//! with the condition that nothing it looked at has changed. So there is one code path, and what
//! is applied is what would have been shown.
use crate::{
    builtin::{aws, config, is_workload, job, policy, recipe, stateful},
    cloud,
    compile::{domain, may},
    db::{
        Db, DetachedRow, Leave, NamespaceRow, OpKind, OpRow, SourceRow, Tx, View, Work, WriteError,
        new_object, op_id, target_key,
    },
    driver::{BY_ITSELF, First, drop_stale, first_step, loses, order_delete, subject},
    engines::Engines,
    gate::{Declared, Verdict, gate},
    loads::{Spread, Survives},
    outside::{self, Shares},
    patch::Key,
    refs, routes, traffic,
};
use kermanich_file::{Desired, FileError, Loaded};
use kermanich_model::{
    Action, Answer, Certainty, Condition, Id, Loss, Object, OnChange, PlanLine, State, Value,
    definition::nearest, object::Origin, registry, units,
};
use kermanich_proto::{
    Fault,
    client::{Operation, Plan},
    engine::{PlanInput, Reading},
    node::lets_in,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};

/// Where files came from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct From {
    /// Empty for files that a person sent.
    pub repository: String,
    pub folder: String,
    pub commit: String,
    pub by: String,
}
/// The files are complete, but cannot be applied as they are.
#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    Files(Vec<FileError>),
    Other(Fault),
}
impl std::convert::From<WriteError> for Refusal {
    fn from(e: WriteError) -> Refusal {
        Refusal::Other(e.into())
    }
}
impl std::convert::From<Refusal> for Fault {
    fn from(r: Refusal) -> Fault {
        match r {
            Refusal::Other(f) => f,
            Refusal::Files(e) => {
                let all: Vec<String> = e.iter().map(ToString::to_string).collect();
                Fault::new("BadFiles", all.join("\n")).fix("correct the files. Nothing was changed")
            }
        }
    }
}

enum Act {
    /// With the outside identity of what is taken over.
    Create(Object, Option<String>),
    Change {
        old: Object,
        new: Object,
        lines: Vec<PlanLine>,
    },
    /// It has to wait for a permit or for others. With the step that needs a permit, what it loses, and why.
    Wait(Object, Option<(String, Loss, String)>),
    /// Detached or on its way out, and wanted again.
    Restore {
        old: Object,
        new: Object,
    },
    Delete(Object),
    /// Nothing changes but what is said about it.
    Note {
        old: Object,
        new: Object,
    },
}
/// What else changes in the same transaction.
type Also = Box<dyn Fn(&View, &mut Tx) + Send + Sync>;
/// What `Planner::part` applies: a complete target, and which of its objects count.
pub(crate) struct Part {
    pub loaded: Loaded,
    pub from: From,
    /// Where each of them comes from.
    pub touched: BTreeMap<Key, Origin>,
    /// What else belongs into the same transaction.
    pub write: Also,
}
fn patched(v: &View, l: &Loaded, now: u64) -> Option<(String, String)> {
    crate::patch::waits(v, &v.row::<SourceRow>(l.target.id.as_str())?, now)
}
struct Draft {
    view: View,
    plan: Plan,
    acts: Vec<Act>,
    spaces: Vec<NamespaceRow>,
    /// Why every delete of it needs a person, if they are too many.
    over: String,
}

pub struct Planner {
    pub db: Db,
    pub engines: Arc<Engines>,
    pub installation: String,
    /// One apply at a time, so that checks over all objects stay true.
    lock: tokio::sync::Mutex<()>,
    /// How many there were.
    applies: AtomicU64,
    /// Replaces and deletes of plans that somebody has seen, by hash.
    seen: Mutex<HashMap<String, BTreeSet<String>>>,
}

/// Whether its copies would ever get the tokens that they ask for.
fn tokens(v: &View, o: &Object, off: Option<&Offline>) -> Option<String> {
    let all = o.spec.get("pod")?.get("identity")?.get("tokens")?.as_list()?;
    let old = v.format() < 2;
    match all.is_empty() {
        false if old => Some("finish the upgrade first: `kermanich upgrade finish`".into()),
        false if off.is_some_and(|f| f.ask(o, "whether somebody signs the tokens")) => None,
        false if crate::issuer::signs(v).is_none() => {
            Some("nobody has said who signs tokens: `kermanich identity issuer https://…`".into())
        }
        _ => None,
    }
}
/// Environments exist only in installations for tests. What the store says is enough here: whoever makes one asks all
/// four places.
fn test_pool(v: &View, o: &Object, off: Option<&Offline>) -> Option<&'static str> {
    use kermanich_proto::mode::Says;
    if o.kind != crate::pool::POOL
        || off.is_some_and(|f| f.ask(o, "whether this installation is one for tests"))
    {
        return None;
    }
    if Says::of_identity(v.identity().as_deref()) == Says::Production {
        return Some("exists only in an installation for tests, and this is a production installation");
    }
    None
}
/// Whether `spread` and `requires` can hold at all.
fn apart(v: &View, o: &Object, off: Option<&Offline>) -> Option<(&'static str, String)> {
    // A core of the release before would lead and spread over machines only.
    let new = [("spec.spread", "spread", "zone"), ("spec.requires", "requires.survives", "process")];
    let said = |(_, k, usual): &&(&str, &str, &str)| {
        o.spec.get(k).is_some_and(|s| *s != Value::from(*usual)) && v.format() < 2
    };
    if let Some((path, ..)) = new.iter().find(said) {
        return Some((path, "finish the upgrade first: `kermanich upgrade finish`".into()));
    }
    let what = match Spread::of(o).survives {
        Survives::Process => return None,
        Survives::Machine => "machine",
        Survives::Zone => "zone",
    };
    let path = "spec.requires.survives";
    let copies = o.spec.get("copies").and_then(Value::as_int).unwrap_or(1);
    let least = crate::builtin::service::bounds(o).map_or(copies, |b| b.0.into());
    // None at all is somebody who switched it off.
    if least == 1 {
        return Some((path, format!("needs at least 2 copies, or nothing goes on without a {what}")));
    }
    if o.spec.get("spread") == Some(&"machine".into()) && what == "zone" {
        return Some((path, "contradicts `spread: machine`".into()));
    }
    if off.is_some_and(|f| f.ask(o, &format!("whether there are two {what}s"))) {
        return None;
    }
    // Whoever asked for it before does not have to hear about a zone that is lost at the moment.
    let before = v.named(&o.namespace, &o.label());
    if before.is_some_and(|b| b.spec.get("requires.survives") == o.spec.get("requires.survives")) {
        return None;
    }
    let machines = crate::nodes::machines(v);
    let there = machines.iter().filter(|m| m.dead.is_none() && m.closed.is_none());
    let places: BTreeSet<&str> = match what {
        "zone" => there.filter_map(|m| m.labels.get("zone")).map(String::as_str).collect(),
        _ => there.map(|m| m.name.as_str()).collect(),
    };
    let how =
        if what == "zone" { ": `kermanich node label <name> zone=<zone>` says where one is" } else { "" };
    let text = format!("needs machines in two {what}s, and there are {}{how}", places.len());
    let text =
        if what == "machine" { format!("needs two machines, and there are {}", places.len()) } else { text };
    (places.len() < 2).then_some((path, text))
}

/// What `kermanich check` says about a mistake, besides its place.
#[derive(Clone, Debug)]
pub(crate) struct Mistake {
    pub error: FileError,
    pub rule: &'static str,
    pub object: String,
    pub path: String,
}
/// What kind of mistake it is, next to the words of `kermanich_file::rule`.
pub(crate) mod rule {
    pub const KIND: &str = "kind";
    /// Something is missing, unknown, or of another type than its description says.
    pub const FIELD: &str = "field";
    /// It names something that is not there, or that lets nobody in.
    pub const REFERENCE: &str = "reference";
    /// Two values contradict each other, or one cannot work.
    pub const SENSE: &str = "sense";
}
/// Collects mistakes with the file and line of the object they belong to.
#[derive(Default)]
pub(crate) struct Mistakes(pub Vec<Mistake>);
impl Mistakes {
    fn at(&mut self, d: &Desired, path: &str, what: impl Into<String>) {
        self.of(rule::SENSE, d, path, what);
    }
    pub fn of(&mut self, rule: &'static str, d: &Desired, path: &str, what: impl Into<String>) {
        let (file, line) = d.source(path);
        let what = what.into();
        let field = path.strip_prefix("spec.").unwrap_or("");
        let object = format!("{}/{}", d.kind, d.name);
        let what =
            if field.is_empty() { format!("{object} {what}") } else { format!("{object}: `{field}` {what}") };
        // Whoever reads this has to correct the other place. A mistake of the whole object says nothing of one value.
        let what = if field.is_empty() { what } else { what + &d.set_in(path) };
        let error = FileError { file: file.into(), line, what };
        self.0.push(Mistake { error, rule, object, path: path.into() });
    }
    fn files(self) -> Vec<FileError> {
        self.0.into_iter().map(|m| m.error).collect()
    }
}
/// For somebody who has only the files. A core has none of this: it knows what exists.
#[derive(Default)]
pub(crate) struct Offline {
    /// Label of objects that are described, but have mistakes of their own.
    pub broken: BTreeSet<String>,
    /// Some file could not be read.
    pub partly: bool,
    /// Object, and what only a core can say about it.
    pub asks: std::cell::RefCell<BTreeSet<(String, String)>>,
}
impl Offline {
    /// Always true, so that it reads like the question that it replaces.
    pub fn ask(&self, o: &Object, what: &str) -> bool {
        self.asks.borrow_mut().insert((o.label(), what.into()));
        true
    }
    /// Whether an object that no file describes may exist all the same.
    fn maybe(&self, o: &Object, label: &str, wanted: &[(&Desired, Object)]) -> bool {
        if self.partly || self.broken.contains(label) {
            return true;
        }
        // An add-on names its parts after itself.
        let name = label.split_once('/').map_or(label, |l| l.1);
        let part = |x: &Object| {
            let own = name.strip_prefix(x.name.as_str()).is_some_and(|r| r.starts_with('-'));
            own && x.namespace == o.namespace && !crate::builtin::KINDS.contains(&x.kind.as_str())
        };
        wanted.iter().any(|w| part(&w.1)) && self.ask(o, &format!("whether {label} exists"))
    }
}

impl Planner {
    pub fn new(db: Db, engines: Arc<Engines>, installation: &str) -> Planner {
        Planner {
            db,
            engines,
            installation: installation.into(),
            lock: Default::default(),
            applies: AtomicU64::new(0),
            seen: Mutex::default(),
        }
    }

    /// Shows what would happen. Writes nothing.
    pub async fn plan(&self, l: &Loaded, from: &From) -> Result<Plan, Refusal> {
        let mut d = self.draft(self.db.view(), l, from, None).await?;
        if let Some(why) = patched(&d.view, l, self.db.world.now()) {
            d.plan.notes.push(format!("{}. This compares with what runs, patches included", why.0));
        }
        let risky = d.plan.lines.iter().filter(|l| risky(l)).map(|l| l.object.clone()).collect();
        let mut seen = self.seen.lock().unwrap();
        if seen.len() > 200 {
            seen.clear();
        }
        seen.insert(d.plan.hash.clone(), risky);
        Ok(d.plan)
    }

    /// The objects of the files with everything that their types fill in, and nothing else checked.
    pub fn wanted(&self, l: &Loaded) -> Result<Vec<Object>, Refusal> {
        let (now, nowhere, mut bad) = (self.db.world.now(), self.db.world.id(), Mistakes::default());
        let object = |d: &Desired| {
            let spec = check(d, &mut bad)?;
            Some(new_object(self.db.world.id(), &d.kind, nowhere.clone(), &d.name, spec, now))
        };
        let all = l.objects.iter().filter(|_| !l.target.retire).filter_map(object).collect();
        if bad.0.is_empty() { Ok(all) } else { Err(Refusal::Files(bad.files())) }
    }

    /// A plan that people saw before this core was started.
    pub fn remember(&self, hash: &str, risky: BTreeSet<String>) {
        self.seen.lock().unwrap().insert(hash.into(), risky);
    }

    pub async fn apply(&self, l: &Loaded, from: &From, expect: Option<&str>) -> Result<Plan, Refusal> {
        for n in 0..20 {
            // A cloud can take minutes to answer, and others go on meanwhile. Whoever was overtaken
            // again and again keeps them waiting.
            let early = if n < 3 { None } else { Some(self.lock.lock().await) };
            let before = self.applies.load(Relaxed);
            let d = self.draft(self.db.view(), l, from, None).await;
            let _one = match early {
                Some(g) => g,
                None => self.lock.lock().await,
            };
            // What was true for all objects may not be any more, also when it was a mistake.
            if self.applies.load(Relaxed) != before {
                continue;
            }
            let d = d?;
            if let Some((why, fix)) = patched(&d.view, l, self.db.world.now()) {
                return Err(Refusal::Other(Fault::new("Patched", why).fix(fix)));
            }
            // What nobody has seen waits for a person. An unknown hash means that nothing was seen.
            let expected = expect.map(|h| self.seen.lock().unwrap().get(h).cloned().unwrap_or_default());
            let known = expect == Some(d.plan.hash.as_str());
            let surprise = |label: &str| !known && expected.as_ref().is_some_and(|e| !e.contains(label));
            let tx = self.write(&d, l, from, &surprise);
            match self.db.commit(tx).await {
                Ok(_) => {
                    self.applies.fetch_add(1, Relaxed);
                    return Ok(d.plan);
                }
                Err(WriteError::Conflict(_)) => crate::world::sleep_ms(5).await,
                Err(e) => return Err(e.into()),
            }
        }
        Err(Refusal::Other(Fault::new("Busy", "the objects changed again and again while they were planned")))
    }

    /// The whole target folder has left the repository. Everything stays, and nothing is touched.
    pub async fn detach(&self, source: &SourceRow, commit: &str) -> Result<(), WriteError> {
        let _one = self.lock.lock().await;
        loop {
            let v = self.db.view();
            let Some(mut row) = v.row::<SourceRow>(source.target.as_str()) else { return Ok(()) };
            // First the patches go. The next look finds the folder gone again.
            if !row.patches.is_empty() {
                return Ok(());
            }
            let mut tx = self.db.tx("git");
            for old in v.of_target(&source.target).into_iter().filter(|o| o.state != State::Detached) {
                crate::leave::take_back(&mut tx, &v, &old);
                let mut o = old.clone();
                o.state = State::Detached;
                tx.save(Some(&old), &o);
                tx.forget_delete(&o);
                drop_stale(&mut tx, &v, &o.id);
                let since = tx.now;
                let old_row = v.row::<DetachedRow>(o.id.as_str()).map_or(0, |d| d.rev);
                tx.put(DetachedRow { rev: old_row, object: o.id.clone(), since, commit: commit.into() });
                tx.audit(Some(&o), "detached", Value::map([("commit", commit.into())]));
            }
            (row.detached, row.commit, row.at) = (true, commit.into(), tx.now);
            tx.put(row);
            match self.db.commit(tx).await {
                Ok(_) => {
                    self.applies.fetch_add(1, Relaxed);
                    return Ok(());
                }
                Err(WriteError::Conflict(_)) => crate::world::sleep_ms(5).await,
                Err(e) => return Err(e),
            }
        }
    }

    /// Changes only the objects that a patch names. The rest comes from the store itself, so that every check sees a
    /// complete target. What is missing there is never an order to delete.
    pub(crate) async fn part(
        &self,
        make: &(dyn Fn(&View, u64) -> Result<Part, Refusal> + Sync),
        dry: bool,
    ) -> Result<Plan, Refusal> {
        let _one = self.lock.lock().await;
        for _ in 0..20 {
            let view = self.db.view();
            let p = make(&view, self.db.world.now())?;
            let mut d = self.draft(view, &p.loaded, &p.from, Some(&p.touched)).await?;
            if dry {
                return Ok(d.plan);
            }
            for act in &mut d.acts {
                if let Act::Create(new, _) | Act::Change { new, .. } | Act::Restore { new, .. } = act {
                    let path = d.spaces.iter().find(|n| n.id == new.namespace).map(|n| n.path.clone());
                    let known = path.and_then(|path| p.touched.get(&(path, new.label())));
                    new.origin = known.cloned().unwrap_or_else(|| new.origin.clone());
                }
            }
            let mut tx = self.write(&d, &p.loaded, &p.from, &|_| false);
            (p.write)(&d.view, &mut tx);
            match self.db.commit(tx).await {
                Ok(_) => {
                    self.applies.fetch_add(1, Relaxed);
                    return Ok(d.plan);
                }
                Err(WriteError::Conflict(_)) => crate::world::sleep_ms(5).await,
                Err(e) => return Err(e.into()),
            }
        }
        Err(Refusal::Other(Fault::new("Busy", "the objects changed again and again while they were planned")))
    }

    /// `only`: a part of the target, and everything else is left as it is.
    async fn draft(
        &self,
        view: View,
        l: &Loaded,
        from: &From,
        only: Option<&BTreeMap<Key, Origin>>,
    ) -> Result<Draft, Refusal> {
        let v = &view;
        let now = self.db.world.now();
        let t = &l.target;
        let other = |text: String, fix: &str| Err(Refusal::Other(Fault::new("Refused", text).fix(fix)));
        if t.installation != self.installation {
            let text = format!(
                "this target is for the installation `{}`, and this is `{}`",
                t.installation, self.installation
            );
            return other(text, "correct `installation` in target.yaml");
        }
        if let Some(s) = v.row::<SourceRow>(t.id.as_str())
            && !s.detached
            && !from.repository.is_empty()
            && (s.repository.as_str(), s.folder.as_str()) != (from.repository.as_str(), from.folder.as_str())
        {
            let text = format!(
                "the target {} already comes from {} in {}. The first one keeps it",
                t.id, s.folder, s.repository
            );
            return other(text, "give a copied target a new ID: `kermanich id`");
        }
        let spaces = self.spaces(v, l)?;
        let space = |path: &str| &spaces.iter().find(|n| n.path == path).expect("checked by the loader").id;

        let mut bad = Mistakes::default();
        let mut wanted: Vec<(&Desired, Object)> = Vec::new();
        for d in l.objects.iter().filter(|_| !t.retire) {
            if let Some(spec) = check(d, &mut bad) {
                let mut o =
                    new_object(self.db.world.id(), &d.kind, space(&d.namespace).clone(), &d.name, spec, now);
                o.origin = Origin {
                    target: Some(t.id.clone()),
                    commit: from.commit.clone(),
                    file: d.file.clone(),
                    line: d.line,
                    by: from.by.clone(),
                };
                wanted.push((d, o));
            }
        }
        if !bad.0.is_empty() {
            return Err(Refusal::Files(bad.files())); // Later checks need complete objects.
        }
        between(v, t, &self.installation, &wanted, &mut bad, None);
        let all: Vec<&Object> = wanted.iter().map(|w| &w.1).collect();
        let limits = crate::limits::check(v, &t.id, &spaces, &all).map_err(Refusal::Other);
        in_cloud(t, &wanted, &mut bad);

        let account = cloud::row(v, t);
        if let Some(a) = &account {
            let shares = Shares::of(v);
            if let Some(n) = spaces.iter().find(|n| !shares.account(&n.path, &a.place.account, a.manage)) {
                let how = if a.manage { " --manage" } else { "" };
                let text = format!("{} has no share of the account {}", n.path, a.place.account);
                return Err(Refusal::Other(Fault::new("NotAllowed", text).fix(format!(
                    "an owner of / gives it: kermanich share account {} {}{how}",
                    a.place.account, n.path
                ))));
            }
        }
        let mut lines = cloud::plan(v, t).map_err(Refusal::Other)?;
        let mut notes = Vec::new();
        for o in wanted.iter().map(|(_, o)| o) {
            let of = kermanich_types::without_effect(&o.kind, &o.spec);
            notes.extend(of.iter().map(|p| format!("{}: `{}` {}", o.label(), p.path, p.what)));
        }
        let lost = taken_away(v, &wanted);
        notes.extend(lost.iter().map(|t| {
            format!(
                "{} loses `{}` of {l}, and still knows its password. `kermanich operate {l} rotate` makes a new \
                 one and locks the old login",
                t.who,
                t.role,
                l = t.label
            )
        }));
        // Mistakes in the files come first: whoever corrects them may ask for less.
        if bad.0.is_empty() {
            notes.extend(limits?);
        }
        if let Some(a) = account.as_ref().filter(|a| !a.manage) {
            notes.push(format!("{} is only observed: what is planned here changes nothing there", a.place));
        }
        // What is managed already, read once: 100,000 objects can be adopted in one plan.
        let mut taken: BTreeMap<String, Vec<Id>> = BTreeMap::new();
        if wanted.iter().any(|(d, _)| d.adopt.is_some()) {
            for w in v.rows::<Work>("") {
                if let Some(h) = w.handle {
                    taken.entry(h).or_default().push(w.object);
                }
            }
        }
        let shut = crate::network::closed(v);
        for (_, o) in &wanted {
            let policy = |w: &(&Desired, Object)| w.1.kind == "NetworkPolicy" && w.1.namespace == o.namespace;
            let closed = shut.covers(&v.path(&o.namespace)) || wanted.iter().any(policy);
            if !closed {
                continue;
            }
            let old = v.named(&o.namespace, &o.label());
            let near = |l: &str| wanted.iter().find(|w| w.1.namespace == o.namespace && w.1.label() == l);
            let from = crate::origin::source(o).and_then(|l| {
                let old = || crate::past::find(v, &o.namespace, l).map(|r| crate::past::object(&r, o));
                near(l).map(|w| w.1.clone()).or_else(|| v.named(&o.namespace, l)).or_else(old)
            });
            notes.extend(crate::network::new_way_out(v, old.as_ref(), o, from.as_ref()));
        }
        let mut acts = Vec::new();
        for n in &spaces {
            match v.namespace(&n.id) {
                None => lines.push(PlanLine::new(format!("Namespace{}", n.path), Action::Create)),
                Some(old) if old.path != n.path => {
                    let mut line = PlanLine::new(format!("Namespace{}", n.path), Action::Move);
                    (line.path, line.before, line.after) =
                        ("path".into(), old.path.into(), n.path.as_str().into());
                    lines.push(line);
                }
                _ => {}
            }
        }
        let near: Vec<(&str, &Object)> = wanted.iter().map(|(d, o)| (d.namespace.as_str(), o)).collect();
        notes.extend(routes::cut_off(v, &t.id, &near));
        notes.extend(crate::builtin::aws::volume::waiting(v, &self.engines.cores(), &near, now));
        for (_, o) in wanted.iter().filter(|w| w.1.kind == "Entry") {
            let there = v.rows::<NamespaceRow>("").into_iter().chain(spaces.iter().cloned());
            let there: Vec<String> = there.map(|n| n.path).collect();
            let nobody = |a: &String| !there.iter().any(|n| lets_in(std::slice::from_ref(a), n));
            let l = routes::allowed(o).unwrap_or_default().into_iter().filter(nobody);
            notes.extend(
                l.map(|a| format!("{}: `allow` names {a}, and there is no such namespace yet", o.label())),
            );
        }
        let names = named(&wanted);
        let mine = |key: &Key| only.is_none_or(|o| o.contains_key(key));
        // A list that would take many Routes out waits for a person, as if these were deleted.
        let mut asks: Option<(Object, String)> = None;
        let mut list = |o: &mut Object| {
            if o.kind == "Entry" {
                match routes::too_many(v, o, now) {
                    Some(why) => asks = Some((o.clone(), why)),
                    None => routes::put_in_force(o),
                }
            }
        };
        for (d, o) in &wanted {
            if !mine(&(d.namespace.clone(), o.label())) {
                continue;
            }
            let Some(old) = v.named(&o.namespace, &o.label()) else {
                if let (Some(name), Some(a)) = (&d.adopt, &account) {
                    let handle = a.place.handle(name);
                    // A role and a bucket can have the same name.
                    let by = taken.get(&handle).into_iter().flatten().find_map(|id| match v.object(id) {
                        Some(o) if o.kind != d.kind => None,
                        Some(o) => Some(o.label()),
                        None => Some(id.to_string()),
                    });
                    if let Some(by) = by {
                        bad.at(d, "spec", format!("adopts {name}, which is {by} already"));
                        continue;
                    }
                    match self.adopt(v, o, &handle, a, &wanted, &mut notes).await {
                        Ok(more) => lines.extend(more),
                        Err(why) => bad.at(d, "spec", format!("cannot adopt {name}: {why}")),
                    }
                    let mut o = o.clone();
                    list(&mut o);
                    acts.push(Act::Create(o, Some(handle)));
                    continue;
                }
                notes.extend(crate::builtin::volume::note(o));
                notes.extend(crate::builtin::ceph::note(o).filter(|_| o.kind == "Volume"));
                let mut line = PlanLine::new(o.label(), Action::Create);
                line.why = origin(&from.folder, d);
                let mut more = self.engine_lines(v, None, o, &mut notes).await;
                // What the engine adds to the same step belongs into the same line.
                let same =
                    |l: &PlanLine| l.action == Action::Create && l.path.is_empty() && l.object == o.label();
                if let Some(i) = more.iter().position(|l| same(l) && l.loss == Loss::Nothing) {
                    let l = more.remove(i);
                    line.why = format!("{}, {}", line.why, l.why);
                    line.certainty = l.certainty;
                }
                lines.push(line);
                lines.extend(self.waiting(v, o, &names));
                lines.extend(more);
                let mut o = o.clone();
                list(&mut o);
                acts.push(Act::Create(o, None));
                continue;
            };
            let handle = v.work(&old.id).handle;
            // Once an adopted object was changed it may have been replaced. Then `adopt` is history.
            if let (Some(name), Some(a), Some(h)) = (&d.adopt, &account, &handle)
                && *h != a.place.handle(name)
                && old.spec_version == 1
            {
                bad.at(d, "spec", format!("adopts {name}, and it is {h} already"));
                continue;
            }
            if old.owner.is_some() || old.origin.target.as_ref() != Some(&t.id) {
                bad.at(d, "spec", format!("exists already and belongs to {}", owner_of(v, &old)));
                continue;
            }
            let mut mine = changes(d, &old, o, &mut bad);
            // A list that waits for a person was applied already.
            let waits = v.work(&old.id).list.is_some() && routes::allowed(&old) == routes::allowed(o);
            if !waits && !mine.iter().any(|l| l.path == "allow") {
                mine.extend(routes::begins(&old, o));
            }
            let restored = old.state != State::Wanted || v.work(&old.id).waits.is_some();
            if mine.is_empty() && !restored {
                continue;
            }
            let mut new = old.clone();
            if !mine.is_empty() {
                let more = self.engine_lines(v, Some(&old), o, &mut notes).await;
                // The engine knows better, where it says something.
                mine.retain(|l| !more.iter().any(|m| m.path == l.path));
                mine.extend(more);
                (new.spec, new.definition, new.origin) =
                    (o.spec.clone(), o.definition.clone(), o.origin.clone());
                new.spec_version += 1;
                new.conditions.retain(|c| c.name != "PlanWasWrong");
                new.set_condition(Condition {
                    name: "Ready".into(),
                    answer: Answer::Unknown,
                    reason: "Changed".into(),
                    text: "it was just changed".into(),
                    fix: BY_ITSELF.into(),
                    since: now,
                });
            }
            new.state = State::Wanted;
            list(&mut new);
            if restored {
                let mut line = PlanLine::new(o.label(), Action::Change);
                line.path = "state".into();
                line.why =
                    if old.state == State::Detached { "attached again" } else { "its delete is taken back" }
                        .into();
                lines.push(line);
            }
            lines.extend(mine.iter().cloned());
            acts.push(if restored {
                Act::Restore { old, new }
            } else {
                Act::Change { old, new, lines: mine }
            });
        }
        if !bad.0.is_empty() {
            let mut all = bad.files();
            all.sort();
            return Err(Refusal::Files(all));
        }
        remember(v, &wanted, &lost, &mut acts, now);
        lines.extend(self.follow(v, &wanted, &acts));

        // Gone from a complete set of files: that is an order. Nothing else is.
        let mut deletes = Vec::new();
        for old in v.of_target(&t.id) {
            let stays = names.contains_key(&(&old.namespace, old.label()));
            // One that waits for a permit was ordered already.
            let ordered = old.state == State::Retiring || v.work(&old.id).waits.is_some();
            // No file ever has an environment. One that a person kept before 23 December 2026 still names the target.
            let kept = old.kind == crate::pool::KIND;
            if stays || old.owner.is_some() || ordered || kept {
                continue;
            }
            if !mine(&(v.path(&old.namespace), old.label())) {
                continue;
            }
            let first = self.first_step(v, &old).await;
            let mut line = PlanLine::new(old.label(), Action::Delete);
            line.loss = first.loss.clone();
            line.why = match only {
                Some(_) => "a patch, or the end of one",
                None if t.retire
                    && cloud::in_cloud(&old.kind)
                    && account.as_ref().is_some_and(|a| !a.manage) =>
                {
                    "the target is retired. It stays in the account and is only forgotten here"
                }
                None if t.retire => "the target is retired",
                None => "no longer in the files",
            }
            .into();
            lines.push(line);
            for c in aws::goes_too(v, &old) {
                let mut line = PlanLine::new(c.label(), Action::Delete);
                line.loss = self.first_step(v, &c).await.loss;
                line.why = format!("part of {}", old.label());
                lines.push(line);
            }
            deletes.push((old, first));
        }
        let hash = hash(&t.id, &lines);
        let mut waits_for: Vec<Operation> = Vec::new();
        let back = |a: &Act| match a {
            Act::Restore { old, .. } => Some(old.id.clone()),
            _ => None,
        };
        let back: BTreeSet<Id> = acts.iter().filter_map(back).collect();
        let mut recent = v.delete_counts_without(t.id.as_str(), now, &back);
        recent.deletes += deletes.len() as u64;
        if let Some((o, why)) = asks {
            // One that waits already has the question of the plan that brought it.
            let old = v.object(&o.id).filter(|_| v.work(&o.id).list.is_some());
            if old.is_none_or(|x| routes::allowed(&x) != routes::allowed(&o)) {
                waits_for.push(Operation {
                    id: op_id(&o.id, crate::leave::ALLOW, &hash),
                    object: o.label(),
                    step: crate::leave::ALLOW.into(),
                    plan_hash: hash.clone(),
                    loses: vec![why],
                    state: "Planned".into(),
                    question: String::new(),
                    answers: vec![],
                    details: Default::default(),
                });
            }
        }
        let mut leaving = vec![];
        let mut over = String::new();
        for (old, First { step, loss, known, .. }) in deletes {
            let mut ask = None;
            let d = Declared {
                object: &old.id,
                state: State::Retiring,
                step: &step,
                // Whatever its first step does.
                effect: kermanich_proto::engine::Effect::Delete,
                loss: &loss,
                plan: &hash,
                surprise: false,
                moves: false,
                machine: None,
                trial: None,
            };
            if let Verdict::NeedsPerson(why) = gate(&Declared { loss: &Loss::Nothing, ..d }, &[], recent, now)
            {
                over = why;
            }
            if let Verdict::NeedsPerson(why) = gate(&d, &[], recent, now) {
                let l = loses(&loss, &old);
                ask = Some((step.clone(), loss.clone(), why.clone(), known));
                waits_for.push(Operation {
                    id: op_id(&old.id, &step, &hash),
                    object: old.label(),
                    step,
                    plan_hash: hash.clone(),
                    loses: if l.is_empty() { vec![why] } else { l },
                    state: "Planned".into(),
                    question: String::new(),
                    answers: vec![],
                    details: Default::default(),
                });
            }
            leaving.push((old, ask));
        }
        // What somebody needs who stays for now stays as well, and what they need for that.
        let mut stays: BTreeSet<Id> =
            leaving.iter().filter(|l| l.1.is_some()).map(|l| l.0.id.clone()).collect();
        loop {
            let more = leaving.iter().map(|l| &l.0).filter(|o| !stays.contains(&o.id));
            let more: Vec<Id> =
                more.filter(|o| crate::leave::is_needed(v, o, &stays)).map(|o| o.id.clone()).collect();
            if more.is_empty() {
                break;
            }
            stays.extend(more);
        }
        for (old, ask) in leaving {
            // With users the first step is not certain yet, and one signature should be enough.
            let ask = ask.filter(|a| a.3 || v.users(&old).is_empty()).map(|a| (a.0, a.1, a.2));
            acts.push(match stays.contains(&old.id) {
                true => Act::Wait(old, ask),
                false => Act::Delete(old),
            });
        }
        for op in v.rows::<OpRow>("").into_iter().filter(|o| matches!(o.kind, OpKind::Permit { at: None })) {
            let mine = v.object(&op.object).is_some_and(|o| o.origin.target.as_ref() == Some(&t.id));
            if mine && !waits_for.iter().any(|w| w.id == op.id) {
                waits_for.push(crate::api::operation(&op));
            }
        }
        notes.sort();
        notes.dedup();
        let plan = Plan { hash, target: from.folder.clone(), lines, waits_for, notes };
        Ok(Draft { view, plan, acts, spaces, over })
    }

    /// Rows of all namespaces of this target, after checks against the others.
    fn spaces(&self, v: &View, l: &Loaded) -> Result<Vec<NamespaceRow>, Refusal> {
        let t = &l.target;
        let all: Vec<NamespaceRow> = v.rows("");
        let mut out = Vec::new();
        for (path, id) in [(&t.namespace, &t.id)].into_iter().chain(l.namespaces.iter().map(|(p, i)| (p, i)))
        {
            let problem = all.iter().find_map(|n| {
                if n.id == *id && n.target != t.id {
                    return Some(format!(
                        "the ID of the namespace {path} is used by {} of another target",
                        n.path
                    ));
                }
                let moves = l.namespaces.iter().any(|(p, i)| *i == n.id && p != path);
                (n.path == *path && n.id != *id && !moves && !n.leaving)
                    .then(|| format!("the namespace {path} exists already with another ID"))
            });
            if let Some(text) = problem {
                return Err(Refusal::Other(
                    Fault::new("Refused", text).fix("use an ID and a path of its own"),
                ));
            }
            let old = all.iter().find(|n| n.id == *id);
            let rev = old.map_or(0, |n| n.rev);
            let mut formerly = old.map(|n| n.formerly.clone()).unwrap_or_default();
            if let Some(n) = old.filter(|n| n.path != *path && !formerly.contains(&n.path)) {
                formerly.push(n.path.clone());
            }
            out.push(NamespaceRow {
                rev,
                id: id.clone(),
                path: path.clone(),
                target: t.id.clone(),
                leaving: false,
                formerly,
                made_at: old.map_or(v.revision() + 1, |n| n.made_at),
                since: old.map_or(self.db.world.now(), |n| n.since),
            });
        }
        Ok(out)
    }

    /// What a new object waits for, as a line of its own.
    fn waiting(&self, v: &View, o: &Object, wanted: &HashMap<(&Id, String), &Object>) -> Option<PlanLine> {
        let new = |label: &String| {
            let there = v.named(&o.namespace, label).is_some();
            !there && wanted.contains_key(&(&o.namespace, label.clone()))
        };
        let slow = |l: &String| !l.starts_with("Config/") && !l.starts_with("Entry/");
        let names: BTreeSet<String> =
            refs::uses(&o.kind, &o.spec).into_iter().map(|u| u.1).filter(|l| new(l) && slow(l)).collect();
        let names: Vec<String> = names.into_iter().collect();
        (!names.is_empty()).then(|| {
            let mut line = PlanLine::new(o.label(), Action::None);
            line.why = format!("waits for {}", names.join(", "));
            line.certainty = Certainty::UnknownUntil(format!("{} exists", names.join(", ")));
            line
        })
    }

    /// Workloads that start again because something they use changes.
    fn follow(&self, v: &View, wanted: &[(&Desired, Object)], acts: &[Act]) -> Vec<PlanLine> {
        let changed: BTreeMap<String, &Object> = acts
            .iter()
            .filter_map(|a| match a {
                Act::Change { new, .. } => Some((format!("{}/{}", new.namespace, new.label()), new)),
                _ => None,
            })
            .collect();
        let mut out = Vec::new();
        for (_, o) in wanted.iter().filter(|(_, o)| is_workload(&o.kind) && o.kind != "Job") {
            let mine = format!("{}/{}", o.namespace, o.label());
            if changed.contains_key(&mine) || v.named(&o.namespace, &o.label()).is_none() {
                continue;
            }
            let cause = refs::uses(&o.kind, &o.spec).into_iter().find(|(_, r)| {
                r.starts_with("Config/") && changed.contains_key(&format!("{}/{r}", o.namespace))
            });
            if let Some((_, r)) = cause {
                let mut line = PlanLine::new(o.label(), Action::Restart);
                line.why = format!("{r} changes. Copies are replaced in batches");
                out.push(line);
            }
        }
        out
    }

    /// What the engine says about a new or changed object, checked against what the user wrote.
    async fn engine_lines(
        &self,
        v: &View,
        old: Option<&Object>,
        new: &Object,
        notes: &mut Vec<String>,
    ) -> Vec<PlanLine> {
        let unchecked = |why: &str| {
            let mut l = PlanLine::new(new.label(), Action::None);
            l.certainty = Certainty::CannotCheck(why.into());
            vec![l]
        };
        let Ok(b) = self.engines.of(&new.kind) else { return unchecked("no engine is installed for it") };
        if b.local {
            return aws::lines(v, old, new);
        }
        let path = v.path(&new.namespace);
        let before = match old {
            None => None,
            Some(o) => {
                let mut s = subject(v, o, &v.work(&o.id), &self.installation, None, self.db.world.now());
                s.reading = Some(b.read(&s).await);
                // Also what only the new one names.
                s.used.extend(crate::origin::given(v, new));
                Some(s)
            }
        };
        match b.plan(&PlanInput { before, after: Some(new.clone()), namespace_path: path }).await {
            Err(f) => unchecked(&f.text),
            Ok(lines) => {
                for l in &lines {
                    let written = l.path.strip_prefix("spec.").and_then(|p| new.spec.get(p));
                    // The engine has put the meaning in place of a link.
                    let linked = |w: &Value| {
                        let mut all = vec![];
                        kermanich_model::cloud::links(w, "", &mut all);
                        !all.is_empty()
                    };
                    if written.is_some_and(|w| {
                        l.after.is_known() && l.after != Value::Null && l.after != *w && !linked(w)
                    }) {
                        notes.push(format!(
                            "{}: the engine plans another value for `{}` than the file says. Its plan is ignored",
                            new.label(),
                            l.path
                        ));
                        return unchecked("the engine contradicts the file");
                    }
                }
                lines
            }
        }
    }

    /// Lines for something that exists and that nobody here knew.
    async fn adopt(
        &self,
        v: &View,
        o: &Object,
        handle: &str,
        a: &cloud::AccountRow,
        wanted: &[(&Desired, Object)],
        notes: &mut Vec<String>,
    ) -> Result<Vec<PlanLine>, String> {
        let b = self.engines.of(&o.kind).map_err(|f| f.text)?;
        let mut s = subject(v, o, &Work::new(o.id.clone()), &self.installation, None, self.db.world.now());
        s.handle = Some(handle.into());
        s.cloud = Some(kermanich_proto::cloud::InCloud {
            place: a.place.clone(),
            target: a.target.to_string(),
            manage: a.manage,
            correct: false,
            credential: None,
            urgency: kermanich_proto::cloud::Urgency::PersonWaits,
        });
        match b.read(&s).await {
            Reading::NotFound => return Err("it does not exist in this account and region".into()),
            Reading::CannotTell { why } => return Err(why),
            r => s.reading = Some(r),
        }
        let mut line = PlanLine::new(o.label(), Action::None);
        line.why = if a.manage { "is taken over" } else { "is taken over and only observed" }.into();
        let mut out = vec![line];
        let news = refs::uses(&o.kind, &o.spec)
            .into_iter()
            .find(|(_, l)| !s.used.contains_key(l) && wanted.iter().any(|w| w.1.label() == *l));
        if let Some((_, l)) = news {
            out[0].certainty = Certainty::UnknownUntil(format!("{l} is known"));
            return Ok(out);
        }
        match b
            .plan(&PlanInput {
                before: Some(s),
                after: Some(o.clone()),
                namespace_path: v.path(&o.namespace),
            })
            .await
        {
            Ok(l) => out.extend(l.into_iter().filter(|l| l.action != Action::None)),
            Err(f) => notes.push(format!("{}: {}", o.label(), f.text)),
        }
        Ok(out)
    }

    /// The first call that a delete would make, so that the plan can name what is lost.
    async fn first_step(&self, v: &View, old: &Object) -> First {
        first_step(&self.engines, v, old, &self.installation, self.db.world.now()).await
    }

    fn write(&self, d: &Draft, l: &Loaded, from: &From, surprise: &dyn Fn(&str) -> bool) -> Tx {
        let (v, plan, t) = (&d.view, &d.plan.hash, &l.target);
        let mut tx = self.db.tx(if from.by.is_empty() { "git" } else { &from.by });
        let looks = |kind: &str| cloud::in_cloud(kind) && cloud::row(v, t).is_some_and(|a| !a.manage);
        for act in &d.acts {
            match act {
                Act::Create(o, handle) => {
                    tx.save(None, o);
                    let mut w = Work::new(o.id.clone());
                    w.restart(plan, false);
                    w.handle = handle.clone();
                    crate::leave::list(&mut tx, v, None, o, &mut w, plan);
                    tx.put(w);
                    tx.audit(Some(o), if handle.is_some() { "adopted" } else { "created" }, detail(o, plan));
                }
                Act::Change { old, new, lines } => {
                    tx.save(Some(old), new);
                    let mut w = v.work(&new.id);
                    w.restart(plan, lines.iter().any(risky) && surprise(&new.label()));
                    // Where we only look, nobody has promised that anything changes.
                    if !looks(&new.kind) {
                        w.expected =
                            lines.iter().filter(|l| l.certainty == Certainty::Exact).cloned().collect();
                    }
                    crate::leave::list(&mut tx, v, Some(old), new, &mut w, plan);
                    tx.put(w);
                    drop_stale(&mut tx, v, &new.id);
                    tx.audit(Some(new), "changed", detail(new, plan));
                }
                Act::Restore { old, new } => {
                    tx.save(Some(old), new);
                    let mut w = v.work(&new.id);
                    let waited = w.waits.take().is_some();
                    w.over.clear();
                    w.signed = None;
                    w.since = 0;
                    let again = old.state == State::Retiring || new.spec_version != old.spec_version;
                    if again {
                        w.restart(plan, false);
                    }
                    if old.state == State::Retiring {
                        crate::leave::parts_back(&mut tx, v, old);
                    }
                    crate::leave::list(&mut tx, v, Some(old), new, &mut w, plan);
                    if w != v.work(&new.id) {
                        tx.put(w);
                    }
                    if waited {
                        crate::leave::forget(&mut tx, v, old);
                    }
                    drop_stale(&mut tx, v, &new.id);
                    if let Some(r) = v.row::<DetachedRow>(new.id.as_str()) {
                        tx.drop_row(r);
                    }
                    tx.forget_delete(new);
                    tx.audit(Some(new), "restored", detail(new, plan));
                }
                Act::Delete(old) if !surprise(&old.label()) => order_delete(&mut tx, v, old, plan, false),
                // Nobody has seen this one in the plan that they agreed to. The gate says so, and asks.
                Act::Delete(old) => {
                    crate::leave::wait(
                        &mut tx,
                        v,
                        old,
                        Leave { plan: plan.clone(), surprise: true },
                        None,
                        "",
                    );
                }
                Act::Wait(old, ask) => {
                    let ask = ask.as_ref().map(|(step, loss, why)| (step.as_str(), loss, why.as_str()));
                    let surprise = surprise(&old.label());
                    crate::leave::wait(&mut tx, v, old, Leave { plan: plan.clone(), surprise }, ask, &d.over);
                }
                Act::Note { old, new } => tx.save(Some(old), new),
            }
        }
        // Parts of add-ons come back together with their target.
        for old in v.of_target(&t.id).iter().filter(|o| o.owner.is_some() && o.state == State::Detached) {
            tx.save(Some(old), &Object { state: State::Wanted, ..old.clone() });
            if let Some(r) = v.row::<DetachedRow>(old.id.as_str()) {
                tx.drop_row(r);
            }
        }
        tx.begin_closed(v);
        for n in &d.spaces {
            if v.namespace(&n.id).as_ref() != Some(n) {
                tx.put(n.clone());
            }
        }
        for mut n in v.rows::<NamespaceRow>("").into_iter().filter(|n| n.target == t.id && !n.leaving) {
            if !d.spaces.iter().any(|s| s.id == n.id) {
                if v.in_namespace(&n.id).is_empty() {
                    tx.drop_row(n);
                } else {
                    n.leaving = true;
                    tx.put(n);
                }
            }
        }
        cloud::write(&mut tx, v, t);
        let old = v.row::<SourceRow>(t.id.as_str());
        let new = SourceRow {
            rev: old.as_ref().map_or(0, |s| s.rev),
            target: t.id.clone(),
            repository: from.repository.clone(),
            folder: from.folder.clone(),
            commit: from.commit.clone(),
            detached: false,
            accept: None,
            at: old.as_ref().map_or(tx.now, |s| s.at),
            patches: old.as_ref().map(|s| s.patches.clone()).unwrap_or_default(),
            again: false,
        };
        if old.as_ref() != Some(&new) {
            let at = tx.now;
            tx.put(SourceRow { at, ..new });
            let what = [
                ("commit", from.commit.as_str().into()),
                ("plan", plan.as_str().into()),
                ("folder", from.folder.as_str().into()),
            ];
            tx.audit(None, "applied", Value::map(what));
        } else if !tx.is_empty() {
            tx.put(new);
        }
        tx
    }
}

/// The role that a workload asks for at this place in its spec, and whether it says so itself.
pub(crate) fn role_at<'a>(o: &'a Object, path: &str, kind: &str) -> (&'a str, bool) {
    let i = path.strip_prefix("spec.uses.").and_then(|p| p.split('.').next());
    let says = i.and_then(|i| o.spec.get(&format!("uses.{i}.access"))).and_then(Value::as_text);
    let usual = match kind {
        "Secret" if path.starts_with(refs::LOGINS) => "pull",
        "Secret" => "read",
        _ => "app",
    };
    (says.unwrap_or(usual), says.is_some())
}
/// A program that had a role of an object and may not have it any more.
struct Taken {
    /// The object with the logins.
    from: Id,
    label: String,
    who: String,
    role: String,
}
/// All programs with one role share its password, so taking the role away does not change what one knows.
fn taken_away(v: &View, wanted: &[(&Desired, Object)]) -> Vec<Taken> {
    let names = named(wanted);
    let mut out: Vec<Taken> = vec![];
    for (_, new) in wanted.iter().filter(|(_, o)| is_workload(&o.kind)) {
        let who = new.label();
        let Some(old) = v.named(&new.namespace, &who) else { continue };
        for (path, label) in refs::uses(&old.kind, &old.spec) {
            let Some(used) = names.get(&(&new.namespace, label.clone())) else { continue };
            let Some(from) = v.named(&new.namespace, &label).map(|o| o.id).filter(|_| rotates(&used.kind))
            else {
                continue;
            };
            let role = role_at(&old, &path, &used.kind).0.to_owned();
            let known = out.iter().any(|t| t.from == from && t.who == who && t.role == role);
            if !known && !may(used, &who, &role) {
                out.push(Taken { from, label, who: who.clone(), role });
            }
        }
    }
    out
}
fn rotates(kind: &str) -> bool {
    kermanich_types::get(kind).is_some_and(|d| d.operations.contains_key("rotate"))
}
/// Beginning of the name of a condition. The program and its role follow. It goes with a rotation, see
/// `Driver::answered`, or when the program may have the role again.
pub(crate) const OLD_PASSWORD: &str = "OldPassword ";
/// Notes at the objects with the logins who still knows a password of them, so that `status` goes on saying it.
fn remember(v: &View, wanted: &[(&Desired, Object)], taken: &[Taken], acts: &mut Vec<Act>, now: u64) {
    for (_, spec) in wanted.iter().filter(|(_, o)| rotates(&o.kind)) {
        let Some(old) = v.named(&spec.namespace, &spec.label()) else { continue };
        let at = acts.iter().position(
            |a| matches!(a, Act::Change { new, .. } | Act::Restore { new, .. } if new.id == old.id),
        );
        let mut new = match at.map(|i| &acts[i]) {
            Some(Act::Change { new, .. } | Act::Restore { new, .. }) => new.clone(),
            _ if old.state == State::Wanted => old.clone(),
            _ => continue,
        };
        let before = new.conditions.clone();
        new.conditions.retain(|c| {
            let is = c.name.strip_prefix(OLD_PASSWORD).and_then(|n| n.split_once(' '));
            is.is_none_or(|(who, role)| !may(spec, who, role))
        });
        for t in taken.iter().filter(|t| t.from == old.id) {
            new.set_condition(Condition {
                name: format!("{OLD_PASSWORD}{} {}", t.who, t.role),
                answer: Answer::Yes,
                reason: "TakenAway".into(),
                text: format!("{} still knows the password of `{}`", t.who, t.role),
                fix: format!("kermanich operate {} rotate", t.label),
                since: now,
            });
        }
        if new.conditions == before {
            continue;
        }
        match at.map(|i| &mut acts[i]) {
            Some(Act::Change { new: n, .. } | Act::Restore { new: n, .. }) => *n = new,
            _ => acts.push(Act::Note { old, new }),
        }
    }
}

/// The wanted objects by namespace and label.
/// Checks that need more than one object.
pub(crate) fn between(
    v: &View,
    t: &kermanich_file::Target,
    installation: &str,
    wanted: &[(&Desired, Object)],
    bad: &mut Mistakes,
    off: Option<&Offline>,
) {
    let names = named(wanted);
    let shares = Shares::of(v);
    let find = |ns: &Id, label: &str| names.get(&(ns, label.to_owned())).copied();
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    outside(v, t, wanted, bad, off);
    let alerts = |d: &Desired, o: &Object, bad: &mut Mistakes| {
        let near = |l: &str| find(&o.namespace, l).cloned().or_else(|| v.named(&o.namespace, l));
        for (path, text) in crate::alerts::check(o, &near) {
            bad.at(d, &path, text);
        }
    };
    let foreign_entry = v.of_kind("Entry").iter().any(|e| e.origin.target.as_ref() != Some(&t.id));
    let mut entries = usize::from(foreign_entry);
    let foreign = v.of_kind("Telemetry").iter().any(|e| e.origin.target.as_ref() != Some(&t.id));
    let mut telemetry = usize::from(foreign);
    let mut upkeep = v.of_kind("Upkeep").iter().filter(|e| e.origin.target.as_ref() != Some(&t.id)).count();
    for (d, o) in wanted {
        for (path, label) in refs::uses(&o.kind, &o.spec) {
            // Parts of an add-on can be used by name, although no file describes them.
            let stored =
                || v.named(&o.namespace, &label).filter(|s| s.owner.is_some() && s.state != State::Retiring);
            let Some(used) = find(&o.namespace, &label).cloned().or_else(stored) else {
                if off.is_some_and(|f| f.maybe(o, &label, wanted)) {
                    continue;
                }
                let there = wanted.iter().any(|w| w.1.label() == label);
                let near: Vec<String> =
                    wanted.iter().filter(|w| w.1.namespace == o.namespace).map(|w| w.1.label()).collect();
                let more = match nearest(&label, near.iter().filter(|l| **l != o.label())) {
                    _ if there => ". It is in another namespace, and that is not supported yet".into(),
                    Some(n) => format!(". Did you mean {n}?"),
                    None => String::new(),
                };
                let text = format!("names {label}, which does not exist here{more}");
                bad.of(rule::REFERENCE, d, &path, text);
                continue;
            };
            if is_workload(&o.kind) {
                let (role, asked) = role_at(o, &path, &used.kind);
                let me = o.label();
                if role == "restore" {
                    let text = format!("asks for {label} as `restore`, and that is no login for a program");
                    bad.of(rule::REFERENCE, d, &path, text);
                } else if !may(&used, &me, role) {
                    let has: Vec<_> =
                        refs::access(&used.spec).filter(|(to, _)| *to == me).map(|(_, r)| r).collect();
                    let text = match has.first() {
                        None => format!(
                            "needs {label} as `{role}`, and {label} does not list {me} in its `access`"
                        ),
                        Some(first) => format!(
                            "needs {label} as `{role}`{}, and `access` of {label} gives {me} only `{}`. Write \
                             `access: {first}` here, or add `{{to: {me}, role: {role}}}` there",
                            if !asked { ", because it names no role" } else { "" },
                            has.join("`, `")
                        ),
                    };
                    bad.of(rule::REFERENCE, d, &path, text);
                }
            }
        }
        if is_workload(&o.kind) {
            let find = |l: &str| {
                let stored = || v.named(&o.namespace, l).filter(|s| s.state != State::Retiring);
                find(&o.namespace, l).cloned().or_else(stored)
            };
            logins(o, v.format(), &find).into_iter().for_each(|(p, w)| bad.at(d, &p, w));
        }
        if let Some((path, why)) = crate::words::refused(v, o) {
            bad.at(d, &path, why);
        }
        if let Some(circle) = circle(o, &find) {
            bad.at(d, "spec", format!("waits for itself: {circle}"));
        }
        if let Some(text) = test_pool(v, o, off) {
            bad.at(d, "spec", text.to_owned());
        }
        if let Some(text) = tokens(v, o, off) {
            bad.at(d, "spec.pod.identity.tokens", text);
        }
        match o.kind.as_str() {
            "Service" => {
                let is_disk = |l: &str| {
                    let there = find(&o.namespace, l).cloned().or_else(|| v.named(&o.namespace, l));
                    there.is_none_or(|x| crate::builtin::volume::shared(&x.spec).is_none())
                };
                let writes = |u: &&Value| {
                    let label = u.get("ref").and_then(Value::as_text).unwrap_or_default();
                    let writes = u.get("readOnly") != Some(&Value::Bool(true));
                    label.starts_with("Volume/") && writes && is_disk(label)
                };
                let uses = o.spec.get("uses").and_then(Value::as_list).unwrap_or_default();
                let copies = o.spec.get("copies").and_then(Value::as_int).unwrap_or(1);
                if copies > 1 && uses.iter().any(|u| writes(&u)) {
                    bad.at(d, "spec.copies", "must be 1, because only one copy can write to a Volume");
                }
                if let Some((path, text)) = apart(v, o, off) {
                    bad.at(d, path, text);
                }
            }
            "StatefulService" => {
                if v.format() < 2 && o.spec.get("spread").is_some_and(|s| *s != "machine".into()) {
                    bad.at(d, "spec.spread", "finish the upgrade first: `kermanich upgrade finish`");
                }
                for (path, text) in stateful::check(o) {
                    bad.at(d, &path, text);
                }
                for (name, disk) in stateful::disks(o) {
                    for (path, text) in ceph(v, None, &disk, o, off) {
                        bad.at(d, &path.replacen("spec", &format!("spec.volumes.{name}"), 1), text);
                    }
                }
            }
            "NetworkPolicy" => {
                for (path, text) in policy::check(&o.spec, &d.namespace) {
                    bad.at(d, &path, text);
                }
            }
            "Domain" => {
                let old = v.named(&o.namespace, &o.label());
                let account = t.account.as_ref().map(|a| a.cloud.as_str());
                let to = o.spec.get("to").and_then(Value::as_text).unwrap_or_default();
                let mut found = aws::check(v, old.as_ref(), o, account);
                found.extend(aws::domain::leads(o, find(&o.namespace, to)));
                let near = |l: &str| find(&o.namespace, l).cloned().or_else(|| v.named(&o.namespace, l));
                found.extend(crate::builtin::certificate::check(o, &near));
                if aws::is_class(o)
                    && let Some(n) = crate::builtin::domain::name(o)
                    && let Some(by) = names.insert(n, o.label())
                {
                    found.push(("spec.dnsName".into(), format!("already belongs to {by}")));
                }
                for (path, text) in found {
                    bad.at(d, &path, text);
                }
                let n = o.spec.get("dnsName").and_then(Value::as_text).unwrap_or_default();
                if crate::builtin::domain::name(o).is_none() {
                    bad.at(d, "spec.dnsName", "is no full name such as orders.internal.example");
                }
                let n = n.trim_end_matches('.').to_ascii_lowercase();
                if outside::of_services(&n, installation) {
                    bad.at(d, "spec.dnsName", "belongs to the services of this installation");
                } else if off.is_none_or(|f| !f.ask(o, "whether its namespace may use the name"))
                    && !shares.zone(&d.namespace, &n)
                {
                    let text = format!(
                        "is in no zone of {}. An owner of / gives it: kermanich share zone <zone> {}",
                        d.namespace, d.namespace
                    );
                    bad.at(d, "spec.dnsName", text);
                }
            }
            "Zone" => {
                // Cores of the release before do not know this kind.
                if v.format() < 2 {
                    bad.at(d, "kind", "finish the upgrade first: `kermanich upgrade finish`");
                }
                let near = |l: &str| find(&o.namespace, l).cloned().or_else(|| v.named(&o.namespace, l));
                for (path, text) in crate::builtin::zone::check(o, &near) {
                    bad.at(d, &path, text);
                }
            }
            "Authority" => {
                // Cores of the release before do not know this kind.
                if v.format() < 2 {
                    bad.at(d, "kind", "finish the upgrade first: `kermanich upgrade finish`");
                }
                let near = |l: &str| find(&o.namespace, l).cloned().or_else(|| v.named(&o.namespace, l));
                for (path, text) in crate::builtin::certificate::check_authority(o, &near) {
                    bad.at(d, &path, text);
                }
            }
            "Route" => {
                route(d, o, &find, bad);
            }
            "Entry" => {
                entries += 1;
                let old = v.named(&o.namespace, &o.label());
                let account = t.account.as_ref().map(|a| a.cloud.as_str());
                for (path, text) in aws::check(v, old.as_ref(), o, account) {
                    bad.at(d, &path, text);
                }
                for (path, text) in crate::builtin::moving::check(v, o) {
                    bad.at(d, &path, text);
                }
                namespaces(d, o, "allow", bad);
                if let Some(f) = off.filter(|_| o.spec.get("addresses").is_some()) {
                    f.ask(o, "whether a machine has one of the addresses itself");
                }
                if entries > 1 {
                    bad.at(d, "spec", "is the second Entry. Build 1 has one for the whole installation");
                }
            }
            "Postgres" => {
                let find = |l: &str| find(&o.namespace, l).cloned();
                let has = |k: &str| o.spec.get(k).is_some_and(|f| *f != Value::Null);
                crate::origin::check_logins(o, &find).into_iter().for_each(|(p, w)| bad.at(d, p, w));
                match off {
                    Some(f) if has("from") || has("movedTo") => {
                        f.ask(o, "whether the other database fits");
                    }
                    Some(_) => {}
                    None => {
                        let from = crate::origin::check(v, o, &find).map(|w| ("spec.from", w));
                        let to = crate::origin::check_moved(v, o).map(|w| ("spec.movedTo", w));
                        let on = crate::nodes::no_machine_for(v, o).map(|w| ("spec.class", w));
                        from.into_iter().chain(to).chain(on).for_each(|(p, w)| bad.at(d, p, w));
                    }
                }
            }
            "Volume" => {
                for (path, what) in disk(v, o, d.namespace.as_str(), off) {
                    bad.at(d, path, what);
                }
                let old = v.named(&o.namespace, &o.label());
                for (path, text) in ceph(v, old.as_ref(), o, o, off) {
                    bad.at(d, &path, text);
                }
                let account = t.account.as_ref().map(|a| a.cloud.as_str());
                for (path, text) in aws::check(v, old.as_ref(), o, account) {
                    bad.at(d, &path, text);
                }
            }
            "NodeGroup" => {
                let old = v.named(&o.namespace, &o.label());
                let account = t.account.as_ref().map(|a| a.cloud.as_str());
                for (path, text) in aws::check(v, old.as_ref(), o, account) {
                    bad.at(d, &path, text);
                }
            }
            "Bucket" => {
                let old = v.named(&o.namespace, &o.label());
                let account = t.account.as_ref().map(|a| a.cloud.as_str());
                for (path, text) in aws::check(v, old.as_ref(), o, account) {
                    bad.at(d, &path, text);
                }
            }
            "Telemetry" => {
                telemetry += 1;
                // Cores of the release before do not know this kind.
                if v.format() < 2 {
                    bad.at(d, "kind", "finish the upgrade first: `kermanich upgrade finish`");
                }
                if telemetry > 1 {
                    bad.at(d, "spec", "is the second Telemetry. For now one is for the whole installation");
                }
                if let Err((path, text)) = traffic::tracing(&o.spec) {
                    bad.at(d, path, text);
                }
                alerts(d, o, bad);
            }
            "Upkeep" => {
                upkeep += 1;
                if v.format() < 2 {
                    bad.at(d, "kind", "finish the upgrade first: `kermanich upgrade finish`");
                }
                if upkeep > 1 {
                    bad.at(d, "spec", "is the second Upkeep. One is for the whole installation");
                }
                if let Err((path, text)) = crate::upkeep::settings(&o.spec) {
                    bad.at(d, &path, text);
                }
            }
            "Alert" => {
                if v.format() < 2 {
                    bad.at(d, "kind", "finish the upgrade first: `kermanich upgrade finish`");
                }
                alerts(d, o, bad);
            }
            _ => {}
        }
    }
}
fn namespaces(d: &Desired, o: &Object, field: &str, bad: &mut Mistakes) {
    for (i, a) in o.spec.get(field).and_then(Value::as_list).unwrap_or_default().iter().enumerate() {
        let a = a.as_text().unwrap_or_default();
        if !routes::is_namespace(a) {
            bad.at(d, &format!("spec.{field}.{i}"), format!("`{a}` is no namespace, such as /shop"));
        }
    }
}
/// Who is let in, and who has which host: `spec4.md`, section 22.
fn outside(
    v: &View,
    t: &kermanich_file::Target,
    wanted: &[(&Desired, Object)],
    bad: &mut Mistakes,
    off: Option<&Offline>,
) {
    let (entry, allow) = routes::afterwards(v, &t.id, wanted.iter().map(|w| &w.1));
    let closed = |ns: &str| allow.as_ref().is_some_and(|l| !lets_in(l, ns));
    // For a new route the list counts as soon as it is stored: nobody loses anything by that.
    let listed = entry.as_ref().and_then(routes::allowed);
    let closed_to_new = |ns: &str| listed.as_ref().is_some_and(|l| !lets_in(l, ns));
    // What is there, the oldest first. Of a route of this target: what it keeps.
    let mine: BTreeMap<Id, (&Desired, &Object)> = wanted
        .iter()
        .filter(|w| w.1.kind == "Route")
        .filter_map(|(d, o)| Some((v.named(&o.namespace, &o.label())?.id, (*d, o))))
        .collect();
    let mut there: Vec<Object> =
        v.of_kind("Route").into_iter().filter(|r| r.state != State::Retiring).collect();
    there.sort_by(|a, b| (a.created, &a.id).cmp(&(b.created, &b.id)));
    let mut kept: Vec<(Object, String, Vec<String>, Vec<String>)> = vec![];
    for r in there {
        let ns = v.path(&r.namespace);
        let (mut hosts, mut paths) = (routes::hosts(&r), routes::paths(&r));
        let now = match mine.get(&r.id) {
            Some((_, o)) => {
                hosts.retain(|h| routes::hosts(o).contains(h));
                paths.retain(|p| routes::paths(o).contains(p));
                (*o).clone()
            }
            None if r.origin.target.as_ref() == Some(&t.id) => continue,
            None => r,
        };
        if !closed(&ns) {
            kept.push((now, ns, hosts, paths));
        }
    }
    let mut claims = routes::Claims::default();
    kept.iter().for_each(|(r, ns, hosts, _)| claims.own(r, ns, hosts));
    for (r, ns, hosts, paths) in &kept {
        for h in hosts {
            if claims.closed(h, ns).is_none() {
                claims.serve(r, ns, h, paths);
            }
        }
    }
    for (d, o) in wanted.iter().filter(|w| w.1.kind == "Route") {
        namespaces(d, o, "share", bad);
        if let Some(f) = off {
            f.ask(o, "whether the Entry lets its namespace in, and whether its hosts are free");
        }
        // One that is on its way out has given up its hosts.
        let old = v.named(&o.namespace, &o.label()).filter(|x| x.state != State::Retiring);
        // What was there before a rule never stops the other changes of a team.
        if old.as_ref().is_some_and(|x| x.spec == o.spec) {
            continue;
        }
        let ns = d.namespace.as_str();
        if let Some(e) = entry.as_ref().filter(|_| if old.is_some() { closed(ns) } else { closed_to_new(ns) })
        {
            let l = if old.is_some() { &allow } else { &listed };
            let why = routes::not_let_in(e, l.as_deref().unwrap_or_default(), ns);
            bad.at(d, "spec", format!("cannot attach: {why}. Whoever owns the Entry can add it"));
            continue;
        }
        for (path, why) in routes::wrong(o) {
            bad.at(d, path, why);
        }
        let had = old.as_ref().map(|x| (routes::hosts(x), routes::paths(x))).unwrap_or_default();
        let paths = routes::paths(o);
        // A name that stands there twice is one mistake.
        for h in routes::hosts(o).into_iter().collect::<BTreeSet<_>>() {
            let old = had.0.contains(&h);
            let taken = claims.closed(&h, ns).or_else(|| claims.below(&h, ns));
            if let Some(why) = taken.filter(|_| !old) {
                bad.at(d, "spec.hosts", why);
                continue;
            }
            let new: BTreeSet<&String> = paths.iter().filter(|p| !old || !had.1.contains(p)).collect();
            for why in new.iter().filter_map(|p| claims.served(&h, p)) {
                bad.at(d, "spec.hosts", why);
            }
            if let Some(why) = claims.other_http(&h, o) {
                bad.at(d, "spec.http", why);
            }
            claims.own(o, ns, [&h]);
            claims.serve(o, ns, &h, new);
        }
    }
}
fn route<'a>(d: &Desired, o: &Object, find: &impl Fn(&Id, &str) -> Option<&'a Object>, bad: &mut Mistakes) {
    let rules = o.spec.get("rules").and_then(Value::as_list).unwrap_or_default();
    let short = o.spec.get("to").map(|_| ("spec".to_owned(), &o.spec));
    if rules.is_empty() == short.is_none() {
        bad.at(d, "spec", "needs either `to` or `rules`");
    }
    let all = rules.iter().enumerate().map(|(i, r)| (format!("spec.rules.{i}"), r)).chain(short);
    for (path, r) in all {
        let to = r.get("to").and_then(Value::as_text).unwrap_or_default();
        let Some(s) = find(&o.namespace, to) else { continue };
        let ports = traffic::ports(s);
        match r.get("port").and_then(Value::as_text) {
            Some(p) if !ports.iter().any(|x| x.0 == p) => {
                let names: Vec<String> = ports.iter().map(|x| x.0.clone()).collect();
                let more = nearest(p, names.iter()).map(|n| format!(". Did you mean `{n}`?"));
                let more = more.unwrap_or_else(|| format!(". It has {}", names.join(", ")));
                bad.of(rule::REFERENCE, d, &format!("{path}.port"), format!("is no port of {to}{more}"));
            }
            None if ports.len() != 1 => {
                bad.at(d, &path, format!("must name a `port`, because {to} has {}", ports.len()));
            }
            _ => {}
        }
    }
}
/// What lives in a cloud needs an account, and only that can be adopted.
pub(crate) fn in_cloud(t: &kermanich_file::Target, wanted: &[(&Desired, Object)], bad: &mut Mistakes) {
    let mut adopted = BTreeSet::new();
    for (d, _) in wanted {
        if cloud::in_cloud(&d.kind) && t.account.is_none() {
            bad.at(d, "spec", "lives in a cloud, and target.yaml does not say in which account");
        }
        if let Some(name) = &d.adopt {
            if !cloud::in_cloud(&d.kind) {
                bad.at(d, "spec", "cannot be adopted, because it does not live in a cloud");
            } else if !adopted.insert((d.kind.as_str(), name.as_str())) {
                bad.at(d, "spec", format!("adopts {name}, and so does another object"));
            }
        }
    }
}
/// `me` is the object in the files: a disk of a `StatefulService` is described inside of it.
fn ceph(
    v: &View,
    old: Option<&Object>,
    disk: &Object,
    me: &Object,
    off: Option<&Offline>,
) -> Vec<(String, String)> {
    let mut all = crate::builtin::ceph::check(v, old, disk);
    let cluster = "spec.ceph.cluster";
    if let Some(f) = off.filter(|_| all.iter().any(|x| x.0 == cluster)) {
        f.ask(me, "whether its Ceph cluster is known and has a login");
        all.retain(|x| x.0 != cluster);
    }
    all
}
fn named<'a>(wanted: &'a [(&Desired, Object)]) -> HashMap<(&'a Id, String), &'a Object> {
    wanted.iter().map(|(_, o)| ((&o.namespace, o.label()), o)).collect()
}
fn detail(o: &Object, plan: &str) -> Value {
    let (f, p) = (format!("{}:{}", o.origin.file, o.origin.line), plan);
    Value::map([("from", f.into()), ("commit", o.origin.commit.as_str().into()), ("plan", p.into())])
}
pub fn risky(l: &PlanLine) -> bool {
    matches!(l.action, Action::Delete | Action::Replace) || l.loss.is_loss()
}
/// Equal plans for equal states have equal hashes, whoever makes them and from which commit.
fn hash(target: &Id, lines: &[PlanLine]) -> String {
    let line = |l: &PlanLine| {
        Value::List(vec![
            l.object.as_str().into(),
            format!("{:?}", l.action).into(),
            l.path.as_str().into(),
            l.before.clone(),
            l.after.clone(),
            format!("{:?}", l.loss).into(),
        ])
    };
    let mut all: Vec<Value> = lines.iter().map(line).collect();
    all.sort();
    all.push(target.as_str().into());
    Value::List(all).digest()
}
fn owner_of(v: &View, o: &Object) -> String {
    match &o.owner {
        Some(p) => v.object(p).map_or_else(|| "an add-on".into(), |p| p.label()),
        None => format!("the target {}", target_key(o)),
    }
}
fn circle<'a>(start: &Object, find: &impl Fn(&Id, &str) -> Option<&'a Object>) -> Option<String> {
    let me = start.label();
    let mut open = vec![(me.clone(), refs::uses(&start.kind, &start.spec))];
    let mut seen = BTreeSet::new();
    while let Some((way, uses)) = open.pop() {
        for (_, r) in uses {
            let way = format!("{way} -> {r}");
            if r == me {
                return Some(way);
            }
            if seen.insert(r.clone())
                && let Some(o) = find(&start.namespace, &r)
            {
                open.push((way, refs::uses(&o.kind, &o.spec)));
            }
        }
    }
    None
}

/// Snapshots of a volume, and the one that it begins with.
fn disk(v: &View, o: &Object, path: &str, off: Option<&Offline>) -> Vec<(&'static str, String)> {
    use crate::builtin::volume::{find_backup, find_snapshot, shared, source, wrong_mode, wrong_rule};
    let mut out = wrong_mode(&o.spec);
    out.extend(wrong_rule(&o.spec));
    out.extend(crate::histories::wrong(v, o));
    let has = |f: &str| o.spec.get(f).is_some_and(|x| *x != Value::Null);
    for (word, path) in [("snapshots", "spec.snapshots"), ("from", "spec.from")] {
        if has(word) && v.format() < 2 {
            out.push((path, "finish the upgrade first: `kermanich upgrade finish`".into()));
        }
    }
    if shared(&o.spec).is_some() {
        if v.format() < 2 {
            out.push(("spec.mode", "finish the upgrade first: `kermanich upgrade finish`".into()));
        }
        return out;
    }
    let old = v.named(&o.namespace, &o.label());
    let made = old.as_ref().filter(|x| v.row::<crate::db::VolumeRow>(x.id.as_str()).is_some());
    match (source(&o.spec), made) {
        (None, _) => {}
        (Some(Err(why)), _) => out.push(("spec.from", why)),
        // It has done its work, and may stay in the file.
        (Some(Ok(_)), Some(x)) if x.spec.get("from") == o.spec.get("from") => {}
        (Some(Ok(s)), Some(_)) if s.label == o.label() => {
            let why = "names the volume itself. Nothing is written over a volume: make a new one \
                       with this `from`, and let the program use that";
            out.push(("spec.from", why.into()));
        }
        (Some(Ok(_)), Some(_)) => {
            let why = "comes too late: this volume has its content already. Make a new one with this `from`";
            out.push(("spec.from", why.into()));
        }
        (Some(Ok(_)), None) if off.is_some_and(|f| f.ask(o, "whether what it begins with exists")) => {}
        (Some(Ok(s)), None) if s.backup => {
            out.extend(find_backup(v, o, path, &s).err().map(|why| ("spec.from", why)));
        }
        (Some(Ok(s)), None) => match find_snapshot(v, &o.namespace, &s.label, s.at) {
            Err(why) => out.push(("spec.from", why)),
            Ok(r) if crate::builtin::ceph::has(&r) != crate::builtin::ceph::is_class(o) => {
                let why = "names a snapshot of a volume with another `class`. Only one of the same class can \
                               begin with it";
                out.push(("spec.from", why.into()));
            }
            Ok(_) => {}
        },
    }
    out
}

/// A login goes only to the registry that its secret names. One that fits no image is a mistake, and it would
/// give a password to machines that have no use for it.
fn logins(o: &Object, format: u32, find: &impl Fn(&str) -> Option<Object>) -> Vec<(String, String)> {
    use kermanich_types::pod;
    let Ok((p, _)) = pod::read(&o.spec) else { return vec![] };
    let mut out = vec![];
    // Cores of the release before read a user in quotes only together with its group.
    let alone = |c: &&pod::Container| matches!(&c.user, Some(pod::User::Both(u)) if !u.contains(':'));
    if format < 2 && p.containers.values().any(|c| alone(&c)) {
        out.push((
            "spec.pod.containers".into(),
            "write a `user` without quotes until the upgrade is finished".into(),
        ));
    }
    let images: Vec<(String, String)> =
        p.containers.values().map(|c| registry::repository(&c.image)).collect();
    let mut seen: BTreeMap<String, &String> = BTreeMap::new();
    for (i, label) in p.logins.iter().enumerate() {
        let mut bad = |what: String| out.push((format!("{}{i}", refs::LOGINS), what));
        // Cores of the release before refuse a pod with a word that they do not know.
        if format < 2 {
            bad("finish the upgrade first: `kermanich upgrade finish`".into());
        }
        let Some(s) = find(label) else { continue };
        let Some(host) = s.spec.get("registry").and_then(Value::as_text) else {
            bad(format!("{label} has no `registry`, so it is no login for one"));
            continue;
        };
        if !images.iter().any(|i| registry::fits(host, i).is_some()) {
            let all: BTreeSet<String> = images.iter().map(|(h, r)| format!("{h}/{r}")).collect();
            let all = all.into_iter().collect::<Vec<_>>().join(", ");
            bad(format!("{label} is a login for {host}, and no image comes from there: {all}"));
        }
        if let Some(other) = seen.insert(host.to_owned(), label) {
            bad(format!("{other} is already a login for {host}"));
        }
    }
    out
}

/// Everything that can be said about one object alone. Gives the complete spec.
pub(crate) fn check(d: &Desired, bad: &mut Mistakes) -> Option<Value> {
    let before = bad.0.len();
    let Some(def) = kermanich_types::get(&d.kind) else {
        let all = kermanich_types::all().values().filter(|d| !kermanich_types::explain::is_hidden(d));
        let all: Vec<String> = all.map(|d| d.kind().to_owned()).collect();
        let more = nearest(&d.kind, all.iter()).map(|n| format!("Did you mean {n}?"));
        let more = more.unwrap_or_else(|| format!("Known are {}", all.join(", ")));
        // The line of the object, not that of its spec.
        bad.of(rule::KIND, d, "", format!("has an unknown kind. {more}"));
        return None;
    };
    if d.name.len() > def.name_max {
        bad.at(d, "spec", format!("has a name longer than {} characters", def.name_max));
    }
    let spec = match def.check(&d.spec) {
        Ok(s) => s,
        Err(p) => {
            let mut seen: BTreeSet<String> = p.iter().map(|p| p.path.clone()).collect();
            p.into_iter().for_each(|p| bad.of(rule::FIELD, d, &p.path, p.what));
            // The rest needs a complete spec. What a definition does not look into can be read all the same.
            let more = if is_workload(&d.kind) { kermanich_types::pod::read(&d.spec).err() } else { None };
            for p in more.into_iter().flatten().filter(|p| seen.insert(p.path.clone())) {
                bad.of(rule::FIELD, d, &p.path, p.what);
            }
            return None;
        }
    };
    let zero = Id::from_parts(0, 0);
    let o = new_object(zero.clone(), &d.kind, zero, &d.name, spec.clone(), 0);
    let text = |p: &str| spec.get(p).and_then(Value::as_text);
    if is_workload(&d.kind) {
        match kermanich_types::pod::read(&spec) {
            Err(p) => p.into_iter().for_each(|p| bad.of(rule::FIELD, d, &p.path, p.what)),
            Ok((pod, _)) => {
                let main = pod.containers.values().find(|c| c.role == kermanich_types::pod::Role::Main);
                let mut names = BTreeSet::new();
                for (i, (name, _, to, _)) in traffic::ports(&o).iter().enumerate() {
                    if main.is_some_and(|m| !m.ports.contains_key(to)) {
                        bad.at(
                            d,
                            &format!("spec.ports.{i}.to"),
                            format!("names `{to}`, which is no port of the main container"),
                        );
                    }
                    if !names.insert(name.clone()) {
                        bad.at(
                            d,
                            &format!("spec.ports.{i}"),
                            format!("needs a `name`, because two ports are called `{name}`"),
                        );
                    }
                }
            }
        }
    }
    match d.kind.as_str() {
        "Workflow" | "TargetSet" | "Service" => {
            recipe::problems(&o, &d.spec).into_iter().for_each(|(p, w)| bad.at(d, &p, w));
        }
        "Config" => config::problems(&o).into_iter().for_each(|(p, w)| bad.at(d, &p, w)),
        "Job" => {
            if let Some(Err(why)) = job::schedule(&o) {
                bad.at(d, "spec.schedule.cron", why);
            }
        }
        "Secret" => {
            let ways = spec.get("source").and_then(Value::as_map).map_or(0, BTreeMap::len);
            if ways != 1 {
                bad.at(d, "spec.source", "needs exactly one of generate and import");
            }
            if let Some(r) = text("registry") {
                if let Some(why) = registry::problem(r) {
                    bad.at(d, "spec.registry", why);
                }
                let keys = spec.get("source.import.keys").and_then(Value::as_list).unwrap_or_default();
                let mut keys: Vec<&str> = keys.iter().filter_map(Value::as_text).collect();
                keys.sort_unstable();
                if keys != ["password", "username"] {
                    bad.at(d, "spec.source", "of a login is `import: {keys: [username, password]}`");
                }
            }
            if let Some(h) = text("loginAt") {
                if text("registry").is_none() {
                    bad.at(d, "spec.loginAt", "has no meaning without `registry`");
                } else if h.contains('/') || registry::problem(h).is_some() {
                    bad.at(d, "spec.loginAt", "is no host like gitlab.com");
                }
            }
            for (k, r) in spec.get("source.generate.keys").and_then(Value::as_map).into_iter().flatten() {
                if r.as_map().is_none_or(|m| m.len() != 1) {
                    bad.at(
                        d,
                        &format!("spec.source.generate.keys.{k}"),
                        "needs exactly one of bytes and password",
                    );
                }
            }
        }
        "Volume" if text("size").and_then(units::size).is_some_and(|s| s < 16 << 20) => {
            bad.at(d, "spec.size", "must be at least 16Mi");
        }
        _ => {}
    }
    (bad.0.len() == before).then_some(spec)
}

/// Lines for one changed object, from its definition alone.
fn changes(d: &Desired, old: &Object, new: &Object, bad: &mut Mistakes) -> Vec<PlanLine> {
    let Some(def) = kermanich_types::get(&new.kind) else { return vec![] };
    let mut out = Vec::new();
    for c in def.changes(&old.spec, &new.spec) {
        if c.on_change == OnChange::Refused {
            let hint = "cannot be changed. Create a second object and move over";
            bad.at(d, &c.path, format!("{hint}, or take the change back"));
            continue;
        }
        let mut parts = Vec::new();
        differences(&c.path, &c.before, &c.after, &mut parts);
        for (path, before, after) in parts {
            let action = match c.on_change {
                OnChange::NewVersion | OnChange::Restart => Action::Restart,
                OnChange::Replace => Action::Replace,
                _ => Action::Change,
            };
            let mut l = PlanLine::new(new.label(), action);
            let (file, line) = d.source(&path);
            let at = if line == 0 { file.into() } else { format!("{file}:{line}") };
            l.why = format!("{at}{}", d.set_in(&path));
            (l.path, l.before, l.after, l.loss) = (path, before, after, c.loss.clone());
            if !c.readable {
                l.certainty = Certainty::CannotCheck("the present value cannot be read back".into());
            } else if matches!(c.on_change, OnChange::TryInPlace | OnChange::Migrate) {
                l.certainty = Certainty::Estimated;
            }
            out.push(l);
        }
    }
    out
}
/// Goes into plain data, so that one changed setting gives one line.
fn differences(at: &str, a: &Value, b: &Value, out: &mut Vec<(String, Value, Value)>) {
    match (a, b) {
        _ if a == b => {}
        (Value::Map(x), Value::Map(y)) => {
            for k in x.keys().chain(y.keys()).collect::<BTreeSet<_>>() {
                let null = Value::Null;
                let (p, q) = (x.get(k).unwrap_or(&null), y.get(k).unwrap_or(&null));
                differences(&format!("{at}.{k}"), p, q, out);
            }
        }
        (Value::List(x), Value::List(y)) if x.len() == y.len() => {
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                differences(&format!("{at}.{i}"), p, q, out);
            }
        }
        _ => out.push((at.into(), a.clone(), b.clone())),
    }
}

/// Drops a namespace that left the files, together with its last object.
pub fn forget_empty(tx: &mut Tx, v: &View, last: &Object) {
    if let Some(n) = v.namespace(&last.namespace).filter(|n| n.leaving)
        && v.in_namespace(&n.id).iter().all(|o| o.id == last.id)
    {
        tx.drop_row(n);
    }
}
/// Full names under which a service is found, for `explain` and messages.
/// Where a new object comes from, and what the target does to one from a package.
fn origin(folder: &str, d: &Desired) -> String {
    let own = |f: &str| f.strip_prefix(folder).is_some_and(|r| r.starts_with('/'));
    let at = format!("{}:{}", d.file, d.line);
    if own(&d.file) {
        return at;
    }
    let mut all: Vec<&str> = d.sources.iter().filter(|s| own(&s.1.0)).map(|s| s.0.as_str()).collect();
    // Only the ends of the paths: `spec.copies` and not also `spec`.
    let ends = all.clone();
    all.retain(|p| !ends.iter().any(|e| e.strip_prefix(p).is_some_and(|r| r.starts_with('.'))));
    let names: Vec<&str> = all.iter().map(|p| p.strip_prefix("spec.").unwrap_or(p)).take(5).collect();
    match all.len() {
        0 => at,
        n if n > 5 => format!("{at}, the target sets {} and {} more", names.join(", "), n - 5),
        _ => format!("{at}, the target sets {}", names.join(", ")),
    }
}
pub fn name_of(v: &View, o: &Object, installation: &str) -> String {
    format!("{}.{}", o.name, domain(&v.path(&o.namespace), installation))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_new_object_says_what_the_target_does_to_it() {
        let at = |f: &str, l| (f.to_owned(), l);
        let mut d = Desired {
            namespace: "/shop".into(),
            kind: "Service".into(),
            name: "shop".into(),
            spec: Value::Null,
            file: "p/a.yaml".into(),
            line: 1,
            adopt: None,
            sources: BTreeMap::from([
                ("spec".into(), at("t/x.yaml", 3)),
                ("spec.copies".into(), at("t/x.yaml", 4)),
                ("spec.ports".into(), at("p/a.yaml", 4)),
            ]),
            given: BTreeMap::new(),
        };
        assert_eq!(origin("t", &d), "p/a.yaml:1, the target sets copies");
        d.sources.clear();
        assert_eq!(origin("t", &d), "p/a.yaml:1");
        d.file = "t/x.yaml".into();
        assert_eq!(origin("t", &d), "t/x.yaml:1");
    }
}
