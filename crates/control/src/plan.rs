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
        Db, DetachedRow, NamespaceRow, OpKind, OpRow, SourceRow, Tx, View, Work, WriteError, new_object,
        op_id, target_key,
    },
    driver::{BY_ITSELF, drop_stale, loses, order_delete, subject},
    engines::Engines,
    gate::{Declared, Verdict, gate},
    loads::{Spread, Survives},
    outside::{self, Shares},
    refs, traffic,
};
use kermanich_file::{Desired, FileError, Loaded};
use kermanich_model::{
    Action, Answer, Certainty, Condition, Id, Loss, Object, OnChange, PlanLine, State, Value, object::Origin,
    registry, units,
};
use kermanich_proto::{
    Fault,
    client::{Operation, Plan},
    engine::{Effect, PlanInput, Reading, Step},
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
    /// Detached or on its way out, and wanted again.
    Restore {
        old: Object,
        new: Object,
    },
    Delete(Object),
}
struct Draft {
    view: View,
    plan: Plan,
    acts: Vec<Act>,
    spaces: Vec<NamespaceRow>,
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
fn tokens(v: &View, o: &Object) -> Option<String> {
    let all = o.spec.get("pod")?.get("identity")?.get("tokens")?.as_list()?;
    let old = v.format() < 2;
    match all.is_empty() {
        false if old => Some("finish the upgrade first: `kermanich upgrade finish`".into()),
        false if crate::issuer::signs(v).is_none() => {
            Some("nobody has said who signs tokens: `kermanich identity issuer https://…`".into())
        }
        _ => None,
    }
}
/// Whether `spread` and `requires` can hold at all.
fn apart(v: &View, o: &Object) -> Option<(&'static str, String)> {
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

/// Collects mistakes with the file and line of the object they belong to.
#[derive(Default)]
struct Mistakes(Vec<FileError>);
impl Mistakes {
    fn at(&mut self, d: &Desired, path: &str, what: impl Into<String>) {
        let (file, line) = d.source(path);
        let what = what.into();
        let field = path.strip_prefix("spec.").unwrap_or("");
        let label = format!("{}/{}", d.kind, d.name);
        let what =
            if field.is_empty() { format!("{label} {what}") } else { format!("{label}: `{field}` {what}") };
        self.0.push(FileError { file: file.into(), line, what });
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
        let d = self.draft(l, from).await?;
        let risky = d.plan.lines.iter().filter(|l| risky(l)).map(|l| l.object.clone()).collect();
        let mut seen = self.seen.lock().unwrap();
        if seen.len() > 200 {
            seen.clear();
        }
        seen.insert(d.plan.hash.clone(), risky);
        Ok(d.plan)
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
            let d = self.draft(l, from).await;
            let _one = match early {
                Some(g) => g,
                None => self.lock.lock().await,
            };
            // What was true for all objects may not be any more, also when it was a mistake.
            if self.applies.load(Relaxed) != before {
                continue;
            }
            let d = d?;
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
            let mut tx = self.db.tx("git");
            for old in v.of_target(&source.target).into_iter().filter(|o| o.state != State::Detached) {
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

    async fn draft(&self, l: &Loaded, from: &From) -> Result<Draft, Refusal> {
        let view = self.db.view();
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
            return Err(Refusal::Files(bad.0)); // Later checks need complete objects.
        }
        self.between(v, t, &wanted, &mut bad);
        let all: Vec<&Object> = wanted.iter().map(|w| &w.1).collect();
        let limits = crate::limits::check(v, &t.id, &spaces, &all).map_err(Refusal::Other);
        let mut adopted = BTreeSet::new();
        for (d, _) in &wanted {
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
        let names = named(&wanted);
        for (d, o) in &wanted {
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
                    acts.push(Act::Create(o.clone(), Some(handle)));
                    continue;
                }
                notes.extend(crate::builtin::volume::note(o));
                notes.extend(crate::builtin::ceph::note(o).filter(|_| o.kind == "Volume"));
                let mut line = PlanLine::new(o.label(), Action::Create);
                line.why = format!("{}:{}", d.file, d.line);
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
                acts.push(Act::Create(o.clone(), None));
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
            let restored = old.state != State::Wanted;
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
            bad.0.sort();
            return Err(Refusal::Files(bad.0));
        }
        lines.extend(self.follow(v, &wanted, &acts));

        // Gone from a complete set of files: that is an order. Nothing else is.
        let mut deletes = Vec::new();
        for old in v.of_target(&t.id) {
            let stays = names.contains_key(&(&old.namespace, old.label()));
            if stays || old.owner.is_some() || old.state == State::Retiring {
                continue;
            }
            let first = self.first_step(v, &old).await;
            let mut line = PlanLine::new(old.label(), Action::Delete);
            line.loss = first.2.clone();
            line.why = if t.retire { "the target is retired" } else { "no longer in the files" }.into();
            lines.push(line);
            for c in aws::goes_too(v, &old) {
                let mut line = PlanLine::new(c.label(), Action::Delete);
                line.loss = self.first_step(v, &c).await.2;
                line.why = format!("part of {}", old.label());
                lines.push(line);
            }
            deletes.push((old, first));
        }
        let hash = hash(&t.id, &lines);
        let mut waits_for: Vec<Operation> = Vec::new();
        let mut recent = v.delete_counts(t.id.as_str(), now);
        recent.deletes += deletes.len() as u64;
        for (old, (step, effect, loss)) in deletes {
            let d = Declared {
                object: &old.id,
                state: State::Retiring,
                step: &step,
                effect,
                loss: &loss,
                plan: &hash,
                surprise: false,
                moves: false,
                machine: None,
            };
            if let Verdict::NeedsPerson(why) = gate(&d, &[], recent, now) {
                let l = loses(&loss, &old);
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
            acts.push(Act::Delete(old));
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
        Ok(Draft { view, plan, acts, spaces })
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
            });
        }
        Ok(out)
    }

    /// Checks that need more than one object.
    fn between(
        &self,
        v: &View,
        t: &kermanich_file::Target,
        wanted: &[(&Desired, Object)],
        bad: &mut Mistakes,
    ) {
        let names = named(wanted);
        let shares = Shares::of(v);
        let find = |ns: &Id, label: &str| names.get(&(ns, label.to_owned())).copied();
        let mut hosts: BTreeMap<(String, String), String> = BTreeMap::new();
        let mut names: BTreeMap<String, String> = BTreeMap::new();
        for r in v.of_kind("Route").iter().filter(|r| r.origin.target.as_ref() != Some(&t.id)) {
            for h in claims(r) {
                hosts.insert(h, format!("{} in {}", r.label(), v.path(&r.namespace)));
            }
        }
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
        let mut upkeep =
            v.of_kind("Upkeep").iter().filter(|e| e.origin.target.as_ref() != Some(&t.id)).count();
        for (d, o) in wanted {
            for (path, label) in refs::uses(&o.kind, &o.spec) {
                // Parts of an add-on can be used by name, although no file describes them.
                let stored = || {
                    v.named(&o.namespace, &label).filter(|s| s.owner.is_some() && s.state != State::Retiring)
                };
                let Some(used) = find(&o.namespace, &label).cloned().or_else(stored) else {
                    let there = wanted.iter().any(|w| w.1.label() == label);
                    let more = if there {
                        ". It is in another namespace, and that is not supported yet"
                    } else {
                        ""
                    };
                    bad.at(d, &path, format!("names {label}, which does not exist here{more}"));
                    continue;
                };
                if is_workload(&o.kind) {
                    let i = path.strip_prefix("spec.uses.").and_then(|p| p.split('.').next());
                    let role =
                        i.and_then(|i| o.spec.get(&format!("uses.{i}.access"))).and_then(Value::as_text);
                    let login = path.starts_with(refs::LOGINS);
                    let role = role.unwrap_or(match used.kind.as_str() {
                        "Secret" if login => "pull",
                        "Secret" => "read",
                        _ => "app",
                    });
                    if !may(&used, &o.label(), role) {
                        let text = format!(
                            "needs {label} as `{role}`, and {label} does not list {} in its `access`",
                            o.label()
                        );
                        bad.at(d, &path, text);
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
            if let Some(circle) = circle(o, &find) {
                bad.at(d, "spec", format!("waits for itself: {circle}"));
            }
            if let Some(text) = tokens(v, o) {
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
                    if let Some((path, text)) = apart(v, o) {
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
                    if !crate::builtin::domain::valid(n.trim_end_matches('.')) {
                        bad.at(d, "spec.dnsName", "is no full name such as orders.internal.example");
                    }
                    let n = n.trim_end_matches('.').to_ascii_lowercase();
                    if outside::of_services(&n, &self.installation) {
                        bad.at(d, "spec.dnsName", "belongs to the services of this installation");
                    } else if !shares.zone(&d.namespace, &n) {
                        let text = format!(
                            "is in no zone of {}. An owner of / gives it: kermanich share zone <zone> {}",
                            d.namespace, d.namespace
                        );
                        bad.at(d, "spec.dnsName", text);
                    }
                }
                "Route" => {
                    for c in claims(o) {
                        if let Some(by) = hosts.get(&c) {
                            bad.at(d, "spec.hosts", format!("{}{} is already served by {by}", c.0, c.1));
                        }
                        hosts.insert(c, o.label());
                    }
                    self.route(d, o, &find, bad);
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
                    if entries > 1 {
                        bad.at(d, "spec", "is the second Entry. Build 1 has one for the whole installation");
                    }
                }
                "Volume" => {
                    for (path, what) in disk(v, o) {
                        bad.at(d, path, what);
                    }
                    let old = v.named(&o.namespace, &o.label());
                    for (path, text) in crate::builtin::ceph::check(v, old.as_ref(), o) {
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
                        bad.at(
                            d,
                            "spec",
                            "is the second Telemetry. For now one is for the whole installation",
                        );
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
    fn route<'a>(
        &self,
        d: &Desired,
        o: &Object,
        find: &impl Fn(&Id, &str) -> Option<&'a Object>,
        bad: &mut Mistakes,
    ) {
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
                    bad.at(d, &format!("{path}.port"), format!("is no port of {to}"));
                }
                None if ports.len() != 1 => {
                    bad.at(d, &path, format!("must name a `port`, because {to} has {}", ports.len()));
                }
                _ => {}
            }
        }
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
    async fn first_step(&self, v: &View, old: &Object) -> (String, Effect, Loss) {
        let unknown = |loss| ("remove".to_owned(), Effect::Delete, loss);
        let data = kermanich_types::get(&old.kind).is_none_or(|d| d.holds_data);
        let fallback = if data { Loss::Data } else { Loss::Nothing };
        let Ok(b) = self.engines.of(&old.kind) else { return unknown(fallback) };
        let mut o = old.clone();
        o.state = State::Retiring;
        let mut work = v.work(&o.id);
        work.done.clear();
        let mut s = subject(v, &o, &work, &self.installation, None, self.db.world.now());
        s.reading = Some(b.read(&s).await);
        match b.next(s).await.map(|n| n.step) {
            Ok(Step::Call(c)) => (c.step, c.effect, c.loss),
            Ok(Step::Gone) => unknown(Loss::Nothing),
            _ => unknown(fallback),
        }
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
                    tx.put(w);
                    drop_stale(&mut tx, v, &new.id);
                    tx.audit(Some(new), "changed", detail(new, plan));
                }
                Act::Restore { old, new } => {
                    tx.save(Some(old), new);
                    if old.state == State::Retiring || new.spec_version != old.spec_version {
                        let mut w = v.work(&new.id);
                        w.restart(plan, false);
                        tx.put(w);
                    }
                    drop_stale(&mut tx, v, &new.id);
                    if let Some(r) = v.row::<DetachedRow>(new.id.as_str()) {
                        tx.drop_row(r);
                    }
                    tx.forget_delete(new);
                    tx.audit(Some(new), "restored", detail(new, plan));
                }
                Act::Delete(old) => order_delete(&mut tx, v, old, plan, surprise(&old.label())),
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

/// The wanted objects by namespace and label.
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
/// Host and path of each rule: only one route may have each.
fn claims(o: &Object) -> Vec<(String, String)> {
    let hosts = o.spec.get("hosts").and_then(Value::as_list).unwrap_or_default();
    let rules = o.spec.get("rules").and_then(Value::as_list).unwrap_or_default();
    let mut paths: Vec<&str> =
        rules.iter().map(|r| r.get("match.path").and_then(Value::as_text).unwrap_or("/")).collect();
    if o.spec.get("to").is_some() {
        paths.push("/");
    }
    let hosts: Vec<&str> = hosts.iter().filter_map(Value::as_text).collect();
    hosts.iter().flat_map(|h| paths.iter().map(|p| (h.to_lowercase(), (*p).to_owned()))).collect()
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
fn disk(v: &View, o: &Object) -> Vec<(&'static str, String)> {
    use crate::builtin::volume::{find_snapshot, shared, source, wrong_mode, wrong_rule};
    let mut out = wrong_mode(&o.spec);
    out.extend(wrong_rule(&o.spec));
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
        (Some(Ok((label, _))), Some(_)) if label == o.label() => {
            let why = "names a snapshot of the volume itself. Nothing is written over a volume: make a new one \
                       with this `from`, and let the program use that";
            out.push(("spec.from", why.into()));
        }
        (Some(Ok(_)), Some(_)) => {
            let why = "comes too late: this volume has its content already. Make a new one with this `from`";
            out.push(("spec.from", why.into()));
        }
        (Some(Ok((label, at))), None) => {
            if let Err(why) = find_snapshot(v, &o.namespace, &label, at) {
                out.push(("spec.from", why));
            }
        }
    }
    out
}

/// A login goes only to the registry that its secret names. One that fits no image is a mistake, and it would
/// give a password to machines that have no use for it.
fn logins(o: &Object, format: u32, find: &impl Fn(&str) -> Option<Object>) -> Vec<(String, String)> {
    use kermanich_types::pod;
    let Ok((p, _)) = pod::read(&o.spec) else { return vec![] };
    let mut out = vec![];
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
fn check(d: &Desired, bad: &mut Mistakes) -> Option<Value> {
    let before = bad.0.len();
    let Some(def) = kermanich_types::get(&d.kind) else {
        let all: Vec<&str> = kermanich_types::all().keys().map(String::as_str).collect();
        bad.at(d, "spec", format!("has an unknown kind. Known are {}", all.join(", ")));
        return None;
    };
    if d.name.len() > def.name_max {
        bad.at(d, "spec", format!("has a name longer than {} characters", def.name_max));
    }
    let spec = match def.check(&d.spec) {
        Ok(s) => s,
        Err(p) => {
            p.into_iter().for_each(|p| bad.at(d, &p.path, p.what));
            return None;
        }
    };
    let zero = Id::from_parts(0, 0);
    let o = new_object(zero.clone(), &d.kind, zero, &d.name, spec.clone(), 0);
    let text = |p: &str| spec.get(p).and_then(Value::as_text);
    if is_workload(&d.kind) {
        match kermanich_types::pod::read(&spec) {
            Err(p) => p.into_iter().for_each(|p| bad.at(d, &p.path, p.what)),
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
            l.why = format!("{file}:{line}");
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
pub fn name_of(v: &View, o: &Object, installation: &str) -> String {
    format!("{}.{}", o.name, domain(&v.path(&o.namespace), installation))
}
