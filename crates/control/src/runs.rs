//! Runs of a `Workflow`. Each is one row with its steps written out, and each step that ends is one
//! commit. What a step does outside has a name made of run and step, so it is found again after a
//! crash and never done twice.
use crate::{
    api::{Api, not_found},
    builtin::{Context, job},
    db::{DoneRow, OpKind, OpRow, RunRow, RunState, Tx, View, WriteError},
    operations::{self, ask_with_id},
    promote::Promoter,
    world::sleep_ms,
};
use kermanich_model::{Id, Object, State, Value, units};
use kermanich_proto::{
    Fault,
    change::{Asked, AskedFrom, ClaimKind, Phase, RunView, Step as StepView},
    client::Reply,
    engine::Outcome,
    exchange::{Ask, RunFile},
};
use kermanich_types::workflow::{self, Step, What};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Runs that are over and kept, per workflow.
const KEPT: usize = 50;
const ALIVE_MS: u64 = 60_000;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StepNow {
    pub phase: Phase,
    pub started: u64,
    pub ended: u64,
    pub deadline: u64,
    pub result: String,
    /// For checks: since when it is healthy.
    pub since: u64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowRow {
    #[serde(skip)]
    pub rev: u64,
    pub id: String,
    pub object: Id,
    pub namespace: Id,
    pub label: String,
    pub steps: Vec<Step>,
    pub now: BTreeMap<String, StepNow>,
    pub phase: Phase,
    pub text: String,
    pub inputs: BTreeMap<String, String>,
    pub asked: Asked,
    pub started: u64,
    pub ended: u64,
}
impl WorkflowRow {
    fn over(&self, id: &str) -> bool {
        self.now.get(id).is_some_and(|s| stopped(s.phase))
    }
    /// Steps that may begin: everything before them has ended well, or may fail.
    fn next(&self) -> Vec<&Step> {
        let fine = |a: &String| {
            let goes_on = self.steps.iter().any(|s| s.id == *a && s.go_on);
            self.now.get(a).is_some_and(|s| s.phase == Phase::Done || (goes_on && stopped(s.phase)))
        };
        let free = |s: &&Step| !self.now.contains_key(&s.id) && s.after.iter().all(fine);
        self.steps.iter().filter(free).collect()
    }
    /// `$step:x` becomes the result of `x`.
    fn say(&self, v: &Value) -> String {
        let t = v.as_text().unwrap_or_default();
        let of = t.strip_prefix("$step:").and_then(|s| self.now.get(s));
        of.map_or_else(|| t.to_owned(), |s| s.result.clone())
    }
}
fn stopped(p: Phase) -> bool {
    p.is_over() || p == Phase::Unknown
}

/// What one look at one step found.
enum Found {
    NotYet,
    Over(Phase, String),
    /// The check is healthy since then, or 0.
    Since(u64),
}

#[derive(Default)]
pub struct Runs {
    /// The time in which this program did not run has been added to the deadlines.
    caught_up: bool,
    alive: u64,
}

impl Runs {
    pub async fn tick(&mut self, c: &Context, p: Option<&Promoter>) {
        let v = c.db.view();
        let now = c.db.world.now();
        let open: Vec<WorkflowRow> = v.rows("open/");
        if open.is_empty() {
            self.caught_up = true;
            return;
        }
        if !self.caught_up {
            self.caught_up = catch_up(c, &v, &open, now).await;
            return;
        }
        if now >= self.alive + ALIVE_MS {
            // A quiet installation writes nothing. One with a run says once a minute that it lives.
            let mut tx = c.db.tx("core");
            tx.alive();
            if c.db.commit(tx).await.is_ok() {
                self.alive = now;
            }
        }
        let many = open.len() > 10;
        for r in open {
            if many && now < c.up_since + crowd(&r.id) {
                continue;
            }
            step(c, p, r).await;
        }
    }
}
/// After a start, at most a tenth of the runs go on within one minute.
fn crowd(id: &str) -> u64 {
    let n: u64 = id.bytes().fold(7, |n, b| n.wrapping_mul(31).wrapping_add(b.into()));
    n % 10 * 60_000
}
async fn catch_up(c: &Context, v: &View, open: &[WorkflowRow], now: u64) -> bool {
    let alive: u64 = v.plain("meta", "alive").unwrap_or(now);
    let away = c.up_since.saturating_sub(alive);
    let mut tx = c.db.tx("core");
    tx.alive();
    if away > 2 * ALIVE_MS {
        for r in open {
            let mut r = r.clone();
            for s in r.now.values_mut().filter(|s| !stopped(s.phase)) {
                s.deadline += away;
                // Nobody watched meanwhile.
                s.since = 0;
            }
            tx.put(r);
        }
    }
    c.db.commit(tx).await.is_ok()
}

/// Looks at every running step and starts the next ones. What has changed is one commit.
async fn step(c: &Context, p: Option<&Promoter>, mut r: WorkflowRow) {
    let old = r.clone();
    let now = c.db.world.now();
    let v = c.db.view();
    let paused = v.claims(&r.object, now).iter().any(|c| matches!(c.0, ClaimKind::Pause | ClaimKind::Freeze));
    if !paused {
        for s in r.next().into_iter().cloned().collect::<Vec<_>>() {
            let s_now = StepNow {
                phase: Phase::Running,
                started: now,
                deadline: now + s.deadline_ms,
                ..StepNow::default()
            };
            r.now.insert(s.id.clone(), s_now);
        }
    }
    // First written that it begins, then done.
    if r != old {
        save(c, r, &old).await;
        return;
    }
    let running: Vec<Step> =
        r.steps.iter().filter(|s| r.now.contains_key(&s.id) && !r.over(&s.id)).cloned().collect();
    for s in running {
        let found = look(c, p, &v, &r, &s, now).await;
        let deadline = r.now[&s.id].deadline;
        let n = r.now.get_mut(&s.id).expect("it is running");
        match found {
            Found::Over(phase, text) => (n.phase, n.result, n.ended) = (phase, text, now),
            _ if now > deadline => {
                (n.phase, n.result, n.ended) = (Phase::Failed, "its deadline has passed".into(), now);
            }
            Found::Since(t) => n.since = t,
            Found::NotYet => {}
        }
        if r.over(&s.id) {
            // One step, one commit.
            break;
        }
    }
    let failed = r
        .steps
        .iter()
        .find(|s| !s.go_on && r.now.get(&s.id).is_some_and(|n| stopped(n.phase) && n.phase != Phase::Done));
    if let Some(s) = failed {
        let n = &r.now[&s.id];
        (r.phase, r.ended) = (n.phase, now);
        r.text = format!("stopped at `{}`: {}", s.id, n.result);
    } else if r.steps.iter().all(|s| r.over(&s.id)) {
        (r.phase, r.ended) = (Phase::Done, now);
    }
    if r != old {
        if stopped(r.phase)
            && let Some(p) = p
        {
            p.close(&r.id, r.phase, &r.text).await;
        }
        save(c, r, &old).await;
    }
}
/// A conflict means that somebody cancelled it. The next look reads that.
async fn save(c: &Context, r: WorkflowRow, old: &WorkflowRow) {
    let v = c.db.view();
    let mut tx = c.db.tx("core");
    let o = v.object(&r.object);
    for (k, s) in &r.now {
        if old.now.get(k).map(|x| x.phase) != Some(s.phase) {
            let d = [("step", k.as_str().into()), ("result", s.result.as_str().into())];
            tx.audit(o.as_ref(), &format!("run {}: `{k}` {:?}", r.id, s.phase), Value::map(d));
        }
        if stopped(s.phase)
            && let Some(q) =
                v.row::<OpRow>(&op_name(&r.id, k)).filter(|q| matches!(q.kind, OpKind::Question { .. }))
        {
            tx.drop_row(q);
        }
    }
    if stopped(r.phase) {
        tx.drop_row(old.clone());
        let before = v.rows::<WorkflowRow>(&format!("done/{}/", r.object));
        let many = (before.len() + 1).saturating_sub(KEPT);
        before.into_iter().take(many).for_each(|x| tx.drop_row(x));
        // Questions of steps that nobody needs any more.
        for s in &r.steps {
            v.row::<OpRow>(&op_name(&r.id, &s.id))
                .into_iter()
                .filter(|q| matches!(q.kind, OpKind::Question { .. }))
                .for_each(|q| tx.drop_row(q));
        }
        tx.put(WorkflowRow { rev: 0, ..r });
    } else {
        tx.put(r);
    }
    let _ = c.db.commit(tx).await;
}
/// The same for every try.
fn op_name(run: &str, step: &str) -> String {
    format!("op-{}", &Value::text(format!("{run}/{step}")).digest()[..8])
}

async fn look(c: &Context, p: Option<&Promoter>, v: &View, r: &WorkflowRow, s: &Step, now: u64) -> Found {
    let failed = |t: String| Found::Over(Phase::Failed, t);
    let n = &r.now[&s.id];
    let named = |label: &str| v.named(&r.namespace, label);
    match &s.what {
        What::Wait(d) => match units::duration(&r.say(d)) {
            Some(d) if now >= n.started + d => Found::Over(Phase::Done, String::new()),
            Some(_) => Found::NotYet,
            None => failed(format!("`{}` is no time", r.say(d))),
        },
        What::Ask(question) => {
            let id = op_name(&r.id, &s.id);
            let Some(q) = v.row::<OpRow>(&id) else {
                let Some(o) = v.object(&r.object) else { return failed("its workflow is gone".into()) };
                let question = r.say(question);
                let text = format!("run {} asks", r.id);
                let made = commit(c, |_, tx| {
                    let asked = Asked { by: r.id.clone(), from: AskedFrom::Run, reason: text.clone() };
                    let kind = OpKind::Question {
                        code: "Ask".into(),
                        question: question.clone(),
                        answers: vec!["yes".into(), "no".into()],
                        answer: None,
                    };
                    tx.put(operations::row(tx, id.clone(), &o, &s.id, kind, asked));
                    Ok(())
                });
                let _ = made.await;
                return Found::NotYet;
            };
            match q.kind {
                OpKind::Question { answer: Some(a), .. } if a == "yes" => Found::Over(Phase::Done, a),
                OpKind::Question { answer: Some(a), .. } => failed(format!("the answer was {a}")),
                _ => Found::NotYet,
            }
        }
        What::Run { job, parameters } => {
            let label = r.say(job);
            let cause = format!("run:{}:{}", r.id, s.id);
            let Some(j) = named(&label).filter(|j| j.kind == "Job") else {
                return failed(format!("{label} does not exist"));
            };
            if let Some(run) = v.run_of(&j.id, &cause) {
                let row = v.row::<RunRow>(&format!("{}/{run}", j.id));
                return match row.as_ref().map(|r| r.state) {
                    Some(RunState::Active) => Found::NotYet,
                    Some(RunState::Succeeded) => Found::Over(Phase::Done, String::new()),
                    Some(RunState::Failed | RunState::Skipped) => {
                        failed(format!("{label}: {}", row.map_or_else(String::new, |r| r.text)))
                    }
                    // Its row was cleared away, or nobody knows how it ended.
                    Some(RunState::Unknown) | None => {
                        Found::Over(Phase::Unknown, format!("nobody knows how {label} ended"))
                    }
                };
            }
            let id = c.db.world.id();
            let given: Vec<(String, String)> =
                parameters.iter().map(|(k, x)| (k.clone(), r.say(x))).collect();
            let begun = commit(c, |v, tx| {
                let j = v.object(&j.id).filter(|j| j.state == State::Wanted);
                let Some(j) = j else { return Err(Fault::new("NotFound", "the job is gone")) };
                match job::begin(v, tx, &j, &id, &cause, given.clone()) {
                    Ok(_) => Ok(()),
                    Err(Outcome::Refused { fault, .. }) => Err(fault),
                    Err(_) => Err(Fault::new("Bug", "the run could not be recorded")),
                }
            });
            match begun.await {
                // Another run of the job goes first.
                Err(f) if f.code != "StillRunning" && f.code != "Busy" => failed(f.text),
                _ => Found::NotYet,
            }
        }
        What::Operation { on, name } => {
            let (label, name, id) = (r.say(on), r.say(name), op_name(&r.id, &s.id));
            if let Some(d) = v.rows::<DoneRow>("").into_iter().rev().find(|d| d.op.id == id) {
                return Found::Over(d.op.phase, d.op.result);
            }
            if v.row::<OpRow>(&id).is_some() {
                return Found::NotYet;
            }
            let Some(o) = named(&label) else { return failed(format!("{label} does not exist")) };
            let asked = || Asked { by: r.id.clone(), from: AskedFrom::Run, reason: format!("step {}", s.id) };
            let done = commit(c, |v, tx| {
                // Between the look above and now it may have ended.
                if v.rows::<DoneRow>("").iter().any(|d| d.op.id == id) {
                    return Ok(());
                }
                ask_with_id(v, tx, &o, &name, asked(), Some(id.clone())).map(drop)
            });
            match done.await {
                Err(f) if f.code != "Busy" => failed(f.text),
                _ => Found::NotYet,
            }
        }
        What::Check { targets, health, for_ms, at } => {
            let label = r.say(health);
            let Some(time) = units::duration(&r.say(for_ms)) else {
                return failed("`for` is no time".into());
            };
            if let Some(g) = label.strip_prefix("group/") {
                return group(c, p, v, r, s, &r.say(targets), g, |package, repository, all| Ask::Healthy {
                    repository,
                    package,
                    commit: r.say(at),
                    targets: all,
                    for_ms: time,
                })
                .await;
            }
            let Some(o) = named(&label) else { return failed(format!("{label} does not exist")) };
            let since = n.since.max(c.up_since);
            match (o.is_ready(), n.since) {
                (false, _) => Found::Since(0),
                (true, 0) => Found::Since(now),
                (true, _) if now >= since + time => Found::Over(Phase::Done, String::new()),
                (true, x) => Found::Since(x),
            }
        }
        What::RaisePin { targets, group: g, to } => {
            let commit = r.say(to);
            group(c, p, v, r, s, &r.say(targets), &r.say(g), |package, repository, targets| Ask::RaisePin {
                repository,
                package,
                commit,
                targets,
                policy: String::new(),
            })
            .await
        }
    }
}

/// Asks the installations of one group, in the same way as a `Promotion`.
#[allow(clippy::too_many_arguments)]
async fn group(
    _: &Context,
    p: Option<&Promoter>,
    v: &View,
    r: &WorkflowRow,
    s: &Step,
    set: &str,
    name: &str,
    ask: impl FnOnce(String, String, Vec<String>) -> Ask,
) -> Found {
    let failed = |t: String| Found::Over(Phase::Failed, t);
    // Nothing about other installations is known while `state.yaml` cannot be read.
    let Some(p) = p else { return Found::NotYet };
    let sets: Vec<Object> =
        v.in_namespace(&r.namespace).into_iter().filter(|o| o.kind == "TargetSet").collect();
    let set = match sets.as_slice() {
        [one] if set.is_empty() => one,
        all => match all.iter().find(|o| o.label() == set) {
            Some(o) => o,
            None => {
                return failed(format!(
                    "there is no TargetSet `{set}`, or `targets` has to name one of several"
                ));
            }
        },
    };
    // Not found out is not the same as wrong: it is tried again until the deadline.
    let Ok(recipe) = p.recipe(v, set, set).await else { return Found::NotYet };
    let Some(g) = recipe.groups.iter().find(|g| g.name == name) else {
        return failed(format!("{} has no group `{name}`", set.label()));
    };
    let to: Vec<String> =
        g.targets.values().cloned().collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    let mut q = ask(recipe.package.clone(), recipe.repository.clone(), g.targets.keys().cloned().collect());
    if let Ask::RaisePin { policy, .. } = &mut q {
        policy.clone_from(&g.policy);
    }
    let file = RunFile {
        id: r.id.clone(),
        what: format!("{} {}", v.path(&r.namespace), r.label),
        definition: Value::Null,
        inputs: Value::Null,
        home: p.c.installation.clone(),
        term: 1,
        phase: Phase::Running,
        text: String::new(),
        number: 0,
        requests: vec![],
        started: r.started,
    };
    match p.ask(&file, &s.id, to, q, r.now[&s.id].deadline).await {
        Ok(Some((phase, text))) => Found::Over(phase, text),
        _ => Found::NotYet,
    }
}

async fn commit(c: &Context, mut f: impl FnMut(&View, &mut Tx) -> Result<(), Fault>) -> Result<(), Fault> {
    for _ in 0..20 {
        let mut tx = c.db.tx("core");
        f(&c.db.view(), &mut tx)?;
        match c.db.commit(tx).await {
            Ok(_) => return Ok(()),
            Err(WriteError::Conflict(_)) => sleep_ms(5).await,
            Err(_) => break,
        }
    }
    Err(Fault::new("Busy", "it could not be written"))
}

/// Writes a new run. Its definition is copied, so a later change of the files does not reach it.
pub fn start(
    v: &View,
    tx: &mut Tx,
    o: &Object,
    given: &BTreeMap<String, String>,
    asked: Asked,
) -> Result<String, Fault> {
    if o.state != State::Wanted {
        return Err(Fault::new("NotActive", format!("{} is detached or being deleted", o.label())));
    }
    let inputs = workflow::inputs(&o.spec, given).map_err(|e| Fault::new("BadInput", e))?;
    let find = |label: &str| v.named(&o.namespace, label).map(|w| w.spec);
    let steps = workflow::plan(&o.spec, &inputs, &find).map_err(|p| {
        let all: Vec<String> = p.iter().map(|p| format!("{}: {}", p.path, p.what)).collect();
        Fault::new("BadWorkflow", all.join("; "))
    })?;
    tx.expect_object(o);
    let id = format!("w{}", &Value::text(format!("{}/{}/{}", o.id, tx.now, tx.number())).digest()[..11]);
    tx.audit(
        Some(o),
        &format!("run {id} started"),
        Value::map(inputs.iter().map(|(k, x)| (k.as_str(), x.as_str().into()))),
    );
    tx.put(WorkflowRow {
        rev: 0,
        id: id.clone(),
        object: o.id.clone(),
        namespace: o.namespace.clone(),
        label: o.label(),
        steps,
        now: BTreeMap::new(),
        phase: Phase::Running,
        text: String::new(),
        inputs,
        asked,
        started: tx.now,
        ended: 0,
    });
    Ok(id)
}
/// Ends a run at once. What its steps have begun goes on, and the answer says so.
pub fn cancel(v: &View, tx: &mut Tx, id: &str, who: &str) -> Result<(), Fault> {
    let r = v
        .row::<WorkflowRow>(&format!("open/{id}"))
        .ok_or_else(|| not_found(format!("there is no open run {id}")))?;
    tx.drop_row(r.clone());
    for s in &r.steps {
        if let Some(op) = v.row::<OpRow>(&op_name(id, &s.id)) {
            if op.phase == Phase::Running {
                continue;
            }
            if matches!(op.kind, OpKind::Question { .. }) {
                tx.drop_row(op);
            } else {
                operations::finish(tx, op, Phase::Cancelled, "its run was cancelled");
            }
        }
    }
    tx.audit(v.object(&r.object).as_ref(), &format!("run {id} cancelled"), Value::Null);
    let text = format!("ended by {who}");
    tx.put(WorkflowRow { rev: 0, phase: Phase::Cancelled, ended: tx.now, text, ..r });
    Ok(())
}

pub fn views(v: &View, of: Option<&Id>) -> Vec<RunView> {
    let mut all = v.rows::<WorkflowRow>("done/");
    all.extend(v.rows::<WorkflowRow>("open/"));
    all.retain(|r| of.is_none_or(|o| r.object == *o));
    all.sort_by_key(|r| r.started);
    let one = |r: WorkflowRow| RunView {
        id: r.id.clone(),
        namespace: v.path(&r.namespace),
        object: r.label.clone(),
        phase: r.phase,
        inputs: Value::map(r.inputs.iter().map(|(k, x)| (k.as_str(), x.as_str().into()))),
        steps: r.steps.iter().map(|s| view(&r, s)).collect(),
        text: r.text.clone(),
        started: r.started,
        ended: r.ended,
        asked: r.asked.clone(),
        home: String::new(),
        waits_for: vec![],
    };
    all.into_iter().map(one).collect()
}
fn view(r: &WorkflowRow, s: &Step) -> StepView {
    let n = r.now.get(&s.id).cloned().unwrap_or_default();
    StepView { id: s.id.clone(), phase: n.phase, started: n.started, ended: n.ended, text: n.result }
}

impl Api {
    /// `name` is the name of a `Workflow`, or the label of a `Promotion`.
    pub async fn start_workflow(
        &self,
        who: &str,
        namespace: &str,
        name: &str,
        inputs: Vec<(String, String)>,
    ) -> Result<Reply, Fault> {
        let label = if name.contains('/') { name.to_owned() } else { format!("Workflow/{name}") };
        if label.starts_with("Promotion/") {
            let o = self.find(&self.c.db.view(), namespace, &label)?;
            if !inputs.is_empty() {
                return Err(Fault::new("BadInput", "a Promotion takes the newest commit and no inputs"));
            }
            let Some(p) = &self.promoter else {
                return Err(Fault::new("NotAllowed", "this core does not promote"));
            };
            let id = p.begin(&o, who).await?;
            return Ok(Reply::Done(format!("run {id} has started")));
        }
        let given: BTreeMap<String, String> = inputs.into_iter().collect();
        let id = self
            .change(who, |v, tx| {
                let o = self.find(v, namespace, &label)?;
                if o.kind != "Workflow" {
                    return Err(Fault::new("BadInput", format!("{label} is no Workflow")));
                }
                let asked = Asked { by: who.into(), from: AskedFrom::Person, reason: String::new() };
                start(v, tx, &o, &given, asked)
            })
            .await?;
        Ok(Reply::Done(format!("run {id} has started")))
    }
    pub fn workflow_runs(&self, v: &View, of: Option<(String, String)>) -> Result<Reply, Fault> {
        let o = of.map(|(n, l)| self.find(v, &n, &l)).transpose()?;
        let mut all = views(v, o.as_ref().map(|o| &o.id));
        if let Some(p) = &self.promoter {
            let what = o.map(|o| format!("{} {}", v.path(&o.namespace), o.label()));
            all.extend(p.views(what.as_deref()));
        }
        all.sort_by_key(|r| r.started);
        Ok(Reply::WorkflowRuns(all))
    }
}
