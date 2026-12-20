//! Answers to the command line.
use crate::{
    builtin::{Context, job, secret, service, set},
    compile::compile,
    db::op_id,
    db::{CopyRow, Db, NodeRow, OpKind, OpRow, RunRow, RunState, SourceRow, Tx, View, WriteError},
    driver::{ask_gate, drop_stale, loses},
    gate::Verdict,
    plan::{From, Planner},
    sources::Wanted,
    sync::Syncer,
    watch::watch,
    why::why,
    world::sleep_ms,
};
use kermanich_model::{Answer, Field, Id, Loss, Object, State, Type, Value};
use kermanich_proto::{
    Fault,
    client::{CopyUsage, Files, Input, Listed, NodeUsage, Operation, Point, Reply, Request, Usage},
    engine::{Effect, Outcome},
    node::{Role, SessionEvent, SessionOrder, WINDOW, cost},
    secrets::{self, Hidden},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};
use tokio::sync::mpsc;

pub struct Api {
    pub c: Context,
    pub planner: Arc<Planner>,
    pub syncer: Arc<Syncer>,
}
type Answered = Result<Reply, Fault>;

fn not_found(text: String) -> Fault {
    Fault::new("NotFound", text).fix("`kermanich status` and `kermanich get <kind>` show what exists")
}
pub fn operation(o: &OpRow) -> Operation {
    let state = match &o.kind {
        OpKind::Permit { at: None } => "Waiting".into(),
        OpKind::Permit { .. } => "Permitted".into(),
        OpKind::Question { question, answers, .. } => {
            format!("Question: {question} Answers: {}", answers.join(", "))
        }
    };
    let (question, answers) = match &o.kind {
        OpKind::Question { question, answers, .. } => (question.clone(), answers.clone()),
        OpKind::Permit { .. } => Default::default(),
    };
    Operation {
        id: o.id.clone(),
        object: o.label.clone(),
        step: o.step.clone(),
        plan_hash: o.plan.clone(),
        loses: if o.loses.is_empty() { vec![o.reason.clone()] } else { o.loses.clone() },
        state,
        question,
        answers,
        details: Default::default(),
    }
}

impl Api {
    fn db(&self) -> &Db {
        &self.c.db
    }
    fn find(&self, v: &View, namespace: &str, label: &str) -> Result<Object, Fault> {
        let ns = v
            .namespace_at(namespace)
            .ok_or_else(|| not_found(format!("there is no namespace {namespace}")))?;
        v.named(&ns.id, label).ok_or_else(|| not_found(format!("there is no {label} in {namespace}")))
    }
    /// Repeats a change until nobody interferes.
    async fn change<T>(
        &self,
        who: &str,
        mut f: impl FnMut(&View, &mut Tx) -> Result<T, Fault>,
    ) -> Result<T, Fault> {
        loop {
            let mut tx = self.db().tx(who);
            let out = f(&self.db().view(), &mut tx)?;
            match self.db().commit(tx).await {
                Ok(_) => return Ok(out),
                Err(WriteError::Conflict(_)) => sleep_ms(5).await,
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// `early` takes answers that come before the last one.
    pub async fn answer(&self, who: &str, r: Request, early: &mpsc::Sender<Reply>) -> Answered {
        self.talk(who, r, early, mpsc::channel(1).1).await
    }
    /// `more` is what the caller says after the question.
    pub async fn talk(
        &self,
        who: &str,
        r: Request,
        early: &mpsc::Sender<Reply>,
        more: mpsc::Receiver<Input>,
    ) -> Answered {
        let v = self.db().view();
        match r {
            Request::Status => Ok(Reply::Status(self.status(&v))),
            Request::Plan { files, target } => {
                let (l, from) = self.load(files, &target, who)?;
                Ok(Reply::Plan(self.planner.plan(&l, &from).await?))
            }
            Request::Apply { files, target, expect } => {
                let (l, from) = self.load(files, &target, who)?;
                if v.row::<SourceRow>(l.target.id.as_str()).is_some_and(|s| !s.repository.is_empty()) {
                    return Err(Fault::new("ManagedByGit", "this target is applied from its Git repository")
                        .fix("commit the change, then `kermanich sync`"));
                }
                Ok(Reply::Plan(self.planner.apply(&l, &from, expect.as_deref()).await?))
            }
            Request::Sync { target } => self.syncer.sync(target.as_deref()).await.map(Reply::Done),
            Request::AcceptHistory { target, commit } => {
                self.syncer.accept(who, &target, &commit).await.map(Reply::Done)
            }
            Request::List { kind, namespace } => {
                let all = match &kind {
                    Some(k) => v.of_kind(k),
                    None => v.all_objects(),
                };
                let mut objects: Vec<Listed> = all
                    .into_iter()
                    .map(|object| Listed { namespace: v.path(&object.namespace), object })
                    .filter(|l| namespace.as_ref().is_none_or(|n| l.namespace == *n))
                    .collect();
                objects
                    .sort_by(|a, b| (&a.namespace, a.object.label()).cmp(&(&b.namespace, b.object.label())));
                Ok(Reply::Objects { revision: v.revision(), objects })
            }
            Request::Get { namespace, label } => {
                let object = self.find(&v, &namespace, &label)?;
                Ok(Reply::Objects { revision: v.revision(), objects: vec![Listed { namespace, object }] })
            }
            Request::Copies { namespace, label } => {
                let o = self.find(&v, &namespace, &label)?;
                let name = |c: &CopyRow| {
                    v.row::<NodeRow>(c.node.as_str()).map_or_else(|| c.node.to_string(), |n| n.hello.name)
                };
                Ok(Reply::Copies(v.copies(&o.id).iter().map(|c| service::describe(c, &name(c))).collect()))
            }
            Request::Why { namespace, label } => {
                Ok(Reply::Why(why(&v, &self.find(&v, &namespace, &label)?, self.db().world.now())))
            }
            Request::History { namespace, label, limit } => {
                let o = self.find(&v, &namespace, &label)?;
                Ok(Reply::History(v.history(&o.id, limit.clamp(1, 10_000) as usize)))
            }
            Request::Explain { path } => explain(&path).map(Reply::Text),
            Request::Run { namespace, job, parameters } => self.run(who, &namespace, &job, parameters).await,
            Request::SetSecret { namespace, name, keys } => {
                self.set_secret(who, &namespace, &name, keys).await
            }
            Request::Operation { id } => {
                let op =
                    v.row::<OpRow>(&id).ok_or_else(|| not_found(format!("there is no operation {id}")))?;
                Ok(Reply::Operation(Box::new(operation(&op))))
            }
            Request::Allow { id, plan_hash } => self.allow(who, &id, &plan_hash).await,
            Request::Answer { question, choice } => self.decide(who, &question, &choice).await,
            Request::Logs { namespace, label, container, copy, tail, follow } => {
                let o = self.find(&v, &namespace, &label)?;
                let order =
                    |copy, container| SessionOrder::Logs { copy, container, tail: tail.min(100_000), follow };
                self.session(&v, &o, container, copy, None, early, order).await
            }
            Request::Exec { namespace, label, container, command, input, copy, terminal, more: talks } => {
                let o = self.find(&v, &namespace, &label)?;
                let said = Value::List(command.iter().map(|c| c.as_str().into()).collect());
                let what = if terminal.is_some() { "terminal opened" } else { "command run inside" };
                self.change(who, |_, tx| {
                    tx.audit(Some(&o), what, said.clone());
                    Ok(())
                })
                .await?;
                let talk = Talk { input, more: talks.then_some(more) };
                let order = |copy, container| SessionOrder::Exec {
                    copy,
                    container,
                    command,
                    terminal: terminal.is_some(),
                    size: terminal,
                };
                self.session(&v, &o, container, copy, Some(talk), early, order).await
            }
            Request::As { .. } => {
                Err(Fault::new("NotAllowed", "only the web console asks for somebody else"))
            }
            Request::Approval { .. }
            | Request::Approve { .. }
            | Request::Approvers
            | Request::AddApprover(_)
            | Request::RemoveApprover { .. }
            | Request::Operations { .. }
            | Request::Claim { .. }
            | Request::Cancel { .. }
            | Request::Rollout { .. }
            | Request::StartWorkflow { .. }
            | Request::WorkflowRuns { .. } => Err(Fault::new("NotYet", "this core cannot do that yet")),
            Request::Cloud(r) => self.cloud(r).await.map(Reply::Cloud),
            Request::Cluster(q) => {
                crate::nodes::answer(self.db(), &self.c.nodes, who, q).await.map(Reply::Cluster)
            }
            Request::Watch => watch(self.db(), early).await,
            Request::Activity { before, limit } => {
                let before = if before == 0 { self.db().world.now() + 1 } else { before };
                Ok(Reply::History(v.activity(before, limit.clamp(1, 1000) as usize)))
            }
            Request::Runs { namespace, label } => {
                let o = self.find(&v, &namespace, &label)?;
                Ok(Reply::Runs(v.runs(&o.id).iter().map(describe_run).collect()))
            }
            Request::Usage { of } => {
                let o = of.map(|(n, l)| self.find(&v, &n, &l)).transpose()?;
                Ok(Reply::Usage(self.usage(&v, o.as_ref())))
            }
            Request::Source { repository, folder, branch, fresh } => {
                let w = Wanted { repository, folder, branch, fresh };
                self.syncer.sources.source(&w).await.map(|s| Reply::Source(Box::new(s)))
            }
            Request::Commits { repository, folder, limit } => {
                let w = Wanted { repository, folder, ..Wanted::default() };
                self.syncer.sources.commits(&w, limit.clamp(1, 200) as usize).await.map(Reply::Commits)
            }
            Request::Operate { namespace, label, operation } => {
                self.operate(who, &namespace, &label, &operation).await
            }
            Request::Undelete { namespace, label } => {
                self.change(who, |v, tx| {
                    let old = self.find(v, &namespace, &label)?;
                    if old.state != State::Retiring {
                        return Err(Fault::new("NotDeleted", format!("{label} is not being deleted")));
                    }
                    let new = Object { state: State::Wanted, ..old.clone() };
                    tx.save(Some(&old), &new);
                    let mut w = v.work(&old.id);
                    w.restart(&w.plan.clone(), false);
                    tx.put(w);
                    drop_stale(tx, v, &old.id);
                    tx.forget_delete(&old);
                    tx.audit(Some(&new), "its delete was taken back", Value::Null);
                    Ok(())
                })
                .await?;
                Ok(Reply::Done(format!(
                    "{label} stays. Put it back into its files, or the next change deletes it again"
                )))
            }
        }
    }

    fn load(&self, files: Files, target: &str, who: &str) -> Result<(kermanich_file::Loaded, From), Fault> {
        let files: kermanich_file::Files = files.into_iter().collect();
        let mut get = |commit: Option<&str>| match commit {
            None => Ok(files.clone()),
            Some(c) => {
                Err(format!("the package is pinned to {c}, and local files do not contain other commits"))
            }
        };
        match kermanich_file::load(target, &mut get) {
            kermanich_file::Read::Complete(l) => {
                Ok((l, From { folder: target.trim_matches('/').into(), by: who.into(), ..From::default() }))
            }
            kermanich_file::Read::Broken(e) => Err(crate::plan::Refusal::Files(e).into()),
            kermanich_file::Read::Unreadable(why) => Err(Fault::new("Unreadable", why)),
        }
    }

    async fn allow(&self, who: &str, id: &str, plan: &str) -> Answered {
        let label = self
            .change(who, |v, tx| {
                let mut op =
                    v.row::<OpRow>(id).ok_or_else(|| not_found(format!("there is no operation {id}")))?;
                let o = v.object(&op.object).ok_or_else(|| not_found(format!("{} is gone", op.label)))?;
                if matches!(op.kind, OpKind::Question { .. }) {
                    return Err(Fault::new("NotAPermit", "this is a question").fix("use `kermanich answer`"));
                }
                let current = op.plan.starts_with("stray ") || v.work(&o.id).plan == op.plan;
                if op.plan != plan || !current {
                    return Err(Fault::new("Outdated", "the plan has changed since you saw it")
                        .fix(format!("look again: `kermanich allow {id}`")));
                }
                op.kind = OpKind::Permit { at: Some(tx.now) };
                if op.operation {
                    let mut w = v.work(&o.id);
                    w.operation = Some(op.step.clone());
                    tx.put(w);
                }
                let d = [("operation", id.into()), ("step", op.step.as_str().into()), ("plan", plan.into())];
                tx.audit(Some(&o), "permitted", Value::map(d));
                let label = format!("the step `{}` of {}", op.step, op.label);
                tx.put(op);
                Ok(label)
            })
            .await?;
        Ok(Reply::Done(format!("{label} is permitted for one hour")))
    }
    /// Starts an operation of the definition. One that loses something first waits for `Allow`.
    async fn operate(&self, who: &str, namespace: &str, label: &str, operation: &str) -> Answered {
        let now = self.db().world.now();
        let waits = self
            .change(who, |v, tx| {
                let o = self.find(v, namespace, label)?;
                let all = kermanich_types::get(&o.kind).map(|d| &d.operations).into_iter().flatten();
                let all: BTreeMap<&str, &Loss> = all
                    .filter(|(_, x)| x.since <= kermanich_model::definition::BUILD)
                    .map(|(k, x)| (k.as_str(), &x.loss))
                    .collect();
                let Some(loss) = all.get(operation) else {
                    let valid = all.into_keys().collect::<Vec<_>>().join(", ");
                    let valid =
                        if valid.is_empty() { "there are none".into() } else { format!("valid are {valid}") };
                    let text = format!("{} has no operation `{operation}`: {valid}", o.kind);
                    return Err(Fault::new("UnknownOperation", text));
                };
                // `destroy` of our own kinds shortens a delete that was already ordered.
                let deletes = operation == "destroy" && matches!(o.kind.as_str(), "Volume" | "Secret");
                if o.state != if deletes { State::Retiring } else { State::Wanted } {
                    let f = Fault::new(
                        "NotNow",
                        format!(
                            "{label} is {}",
                            match o.state {
                                State::Wanted => "not being deleted",
                                State::Detached => "detached",
                                _ => "being deleted",
                            }
                        ),
                    );
                    return Err(if deletes { f.fix("take it out of its files first") } else { f });
                }
                let mut w = v.work(&o.id);
                if let Some(old) = &w.operation {
                    return Err(Fault::new("Busy", format!("`{old}` has not begun yet")));
                }
                tx.expect_object(&o);
                let effect = if loss.is_loss() { Effect::Delete } else { Effect::Change };
                match ask_gate(v, &o, &w, operation, effect, loss, now) {
                    Verdict::Never(why) => Err(Fault::new("Refused", why)),
                    Verdict::Go(_) => {
                        w.operation = Some(operation.into());
                        tx.put(w);
                        tx.audit(Some(&o), &format!("`{operation}` started"), Value::Null);
                        Ok(None)
                    }
                    Verdict::NeedsPerson(reason) => {
                        let id = op_id(&o.id, operation, &w.plan);
                        let old = v.row::<OpRow>(&id);
                        tx.audit(Some(&o), &format!("`{operation}` was asked for"), Value::Null);
                        tx.put(OpRow {
                            rev: old.map_or(0, |x| x.rev),
                            id: id.clone(),
                            object: o.id.clone(),
                            label: o.label(),
                            step: operation.into(),
                            plan: w.plan,
                            loses: loses(loss, &o),
                            reason,
                            kind: OpKind::Permit { at: None },
                            created: tx.now,
                            operation: true,
                        });
                        Ok(Some(id))
                    }
                }
            })
            .await?;
        Ok(Reply::Done(match waits {
            None => format!("`{operation}` of {label} has started"),
            Some(id) => format!("`{operation}` of {label} loses data and waits for: kermanich allow {id}"),
        }))
    }
    async fn decide(&self, who: &str, id: &str, choice: &str) -> Answered {
        self.change(who, |v, tx| {
            let mut op = v.row::<OpRow>(id).ok_or_else(|| not_found(format!("there is no question {id}")))?;
            let OpKind::Question { answers, answer, .. } = &mut op.kind else {
                return Err(
                    Fault::new("NotAQuestion", "this needs a permit").fix(format!("kermanich allow {id}"))
                );
            };
            if !answers.iter().any(|a| a == choice) {
                return Err(Fault::new("BadAnswer", format!("possible answers are {}", answers.join(", "))));
            }
            *answer = Some(choice.into());
            tx.audit(
                v.object(&op.object).as_ref(),
                "answered",
                Value::map([("question", op.step.as_str().into()), ("answer", choice.into())]),
            );
            tx.put(op);
            Ok(())
        })
        .await?;
        Ok(Reply::Done("the answer is noted".into()))
    }

    async fn run(
        &self,
        who: &str,
        namespace: &str,
        job: &str,
        parameters: Vec<(String, String)>,
    ) -> Answered {
        let label = if job.starts_with("Job/") { job.to_owned() } else { format!("Job/{job}") };
        let id = self.db().world.id();
        self.change(who, |v, tx| {
            let o = self.find(v, namespace, &label)?;
            if o.state != State::Wanted {
                return Err(Fault::new("NotActive", format!("{label} is detached or being deleted")));
            }
            let known = o.spec.get("parameters").and_then(Value::as_map);
            for (k, x) in &parameters {
                if !known.is_some_and(|m| m.contains_key(k)) {
                    return Err(Fault::new(
                        "UnknownParameter",
                        format!("{label} declares no parameter `{k}`"),
                    ));
                }
                if x.is_empty() {
                    return Err(Fault::new("EmptyParameter", format!("the parameter `{k}` is empty")));
                }
            }
            match job::begin(v, tx, &o, &id, &format!("by:{id}"), parameters.clone()) {
                Ok(RunState::Active) => Ok(()),
                Ok(_) => Err(Fault::new("Skipped", "the run was skipped")),
                Err(Outcome::Refused { fault, .. }) => Err(fault),
                Err(_) => Err(Fault::new("Bug", "the run could not be recorded")),
            }
        })
        .await?;
        Ok(Reply::Done(format!("{label} started as run {}", id.short())))
    }

    /// The value goes straight to the courier. Only its version is written here.
    async fn set_secret(
        &self,
        who: &str,
        namespace: &str,
        name: &str,
        keys: Vec<(String, Hidden)>,
    ) -> Answered {
        let label = format!("Secret/{}", name.trim_start_matches("Secret/"));
        let o = self.find(&self.db().view(), namespace, &label)?;
        if o.state != State::Wanted {
            return Err(Fault::new("NotActive", format!("{label} is detached or being deleted")));
        }
        let declared: BTreeSet<&str> = o
            .spec
            .get("source.import.keys")
            .and_then(Value::as_list)
            .ok_or_else(|| {
                Fault::new("NotImported", format!("the value of {label} is generated, nobody supplies it"))
            })?
            .iter()
            .filter_map(Value::as_text)
            .collect();
        let given: BTreeSet<&str> = keys.iter().map(|k| k.0.as_str()).collect();
        if given != declared || keys.len() != given.len() {
            let all = declared.into_iter().collect::<Vec<_>>().join(", ");
            return Err(Fault::new(
                "WrongKeys",
                format!("{label} needs a value for each of these keys: {all}"),
            ));
        }
        if keys.iter().any(|k| k.1.reveal().is_empty()) {
            return Err(Fault::new("EmptyValue", "a value is empty"));
        }
        let version = secret::highest(&o) + 1;
        match secret::reserve(&self.c, &o.id, version).await {
            Outcome::Done { .. } => {}
            _ => return Err(Fault::new("Busy", "the new version could not be noted down. Try again")),
        }
        self.c.courier.ask(secrets::Request::Store { what: secret::what(&o, version), keys }).await?;
        self.change(who, |v, tx| {
            let old = v.object(&o.id).ok_or_else(|| not_found(format!("{label} is gone")))?;
            let mut new = old.clone();
            set(&mut new.engine_state, "supplied", (version as i64).into());
            tx.save(Some(&old), &new);
            tx.audit(Some(&new), "value supplied", Value::map([("version", (version as i64).into())]));
            Ok(())
        })
        .await?;
        Ok(Reply::Done(format!("{label} has version {version}")))
    }

    #[allow(clippy::too_many_arguments)]
    async fn session(
        &self,
        v: &View,
        o: &Object,
        container: Option<String>,
        copy: Option<String>,
        talk: Option<Talk>,
        early: &mpsc::Sender<Reply>,
        order: impl FnOnce(Id, String) -> SessionOrder,
    ) -> Answered {
        let mut copies = v.copies(&o.id);
        if let Some(id) = &copy {
            // Also one that has ended: the node keeps its output for a while.
            copies.retain(|c| c.id.as_str() == id);
            if copies.is_empty() {
                return Err(not_found(format!("{} has no copy {id} any more", o.label())));
            }
        }
        copies.retain(|c| copy.is_some() || !c.is_over() && c.phase.is_some());
        // For logs the copy in trouble is the interesting one, for a command one that works.
        copies.sort_by_key(|c| (c.serves() == talk.is_none(), std::cmp::Reverse(c.created)));
        let c = copies.first().ok_or_else(|| not_found(format!("{} has no running copy", o.label())))?;
        let main = || {
            let t = v.template(&c.workload, &c.version)?;
            t.containers.into_iter().find(|x| x.role == Role::Main).map(|x| x.name)
        };
        let container = container.or_else(main).unwrap_or_else(|| "main".into());
        let id = self.db().world.id();
        let offline = || {
            Fault::new("NodeOffline", "the node of this copy is not connected")
                .fix("look at `kermanich status`")
        };
        let mut events =
            self.c.nodes.open(&c.node, &id, order(c.id.clone(), container)).await.ok_or_else(offline)?;
        let _close = Close { api: self, node: c.node.clone(), id: id.clone() };
        let say = |o: SessionOrder| self.c.nodes.order(&c.node, &id, o);

        // Input that the program has not taken yet stays within the window.
        let (given, taken) = (AtomicU64::new(0), AtomicU64::new(0));
        let room = tokio::sync::Notify::new();
        let give = async |bytes: &[u8]| {
            for part in bytes.chunks(64 << 10) {
                let c = cost(part.len());
                while given.load(Relaxed) - taken.load(Relaxed) + c > WINDOW {
                    room.notified().await;
                }
                given.fetch_add(c, Relaxed);
                say(SessionOrder::Input(part.to_vec())).await;
            }
        };
        let feed = async {
            if let Some(t) = talk {
                give(&t.input).await;
                if let Some(mut more) = t.more {
                    while let Some(i) = more.recv().await {
                        match i {
                            Input::Bytes(b) => give(&b).await,
                            Input::Size(s) => say(SessionOrder::Size(s)).await,
                            Input::End => break,
                        }
                    }
                }
                say(SessionOrder::EndOfInput).await;
            }
            std::future::pending::<()>().await;
        };
        let show = async {
            let mut passed = 0;
            while let Some(e) = events.recv().await {
                match e {
                    SessionEvent::Ended { .. } => return Ok(Reply::Session(e)),
                    SessionEvent::Taken(n) => {
                        taken.fetch_add(n.min(given.load(Relaxed) - taken.load(Relaxed)), Relaxed);
                        room.notify_one();
                        continue;
                    }
                    SessionEvent::Output { ref bytes, .. } => passed += cost(bytes.len()),
                }
                if early.send(Reply::Session(e)).await.is_err() {
                    break;
                }
                if passed >= WINDOW / 4 || events.is_empty() {
                    say(SessionOrder::Taken(std::mem::take(&mut passed))).await;
                }
            }
            Err(Fault::new("Interrupted", "the node closed the session"))
        };
        tokio::select! {
            r = show => r,
            () = feed => unreachable!("it waits for the end"),
        }
    }

    fn usage(&self, v: &View, of: Option<&Object>) -> Usage {
        let h = self.c.nodes.usage.lock().unwrap();
        let points = |l: &crate::usage::Line| -> Vec<Point> {
            let skip = if of.is_some() { 0 } else { l.points.len().saturating_sub(1) };
            l.points.iter().skip(skip).copied().collect()
        };
        let mut out = Usage { every: crate::usage::EVERY_MS, ..Usage::default() };
        let disks: BTreeMap<Id, u64> =
            self.c.nodes.each(|id, l| (id.clone(), l.pulse.disk_size)).into_iter().collect();
        if of.is_none() {
            for n in v.rows::<NodeRow>("") {
                let l = h.nodes.get(&n.hello.node);
                let used = |mut p: Point| {
                    p.memory_kib = ((n.hello.memory_bytes >> 10) as u32).saturating_sub(p.memory_kib);
                    p
                };
                out.nodes.push(NodeUsage {
                    name: n.hello.name.clone(),
                    cpu_milli: n.hello.cpu_milli,
                    memory: n.hello.memory_bytes,
                    disk: disks.get(&n.hello.node).copied().unwrap_or(0),
                    // All of them: there are few machines, and this is the only page about them.
                    points: l.map(|l| l.points.iter().copied().map(used).collect()).unwrap_or_default(),
                });
            }
        }
        for (id, l) in &h.copies {
            let Some(c) = v.copy(id) else { continue };
            if of.is_some_and(|o| o.id != c.workload) || l.points.is_empty() {
                continue;
            }
            out.copies.push(CopyUsage {
                copy: id.clone(),
                object: c.workload.clone(),
                cpu_max_milli: None,
                memory_max: (c.memory > 0).then_some(c.memory),
                out_of_memory: l.out_of_memory,
                points: points(l),
            });
        }
        out
    }

    fn status(&self, v: &View) -> Value {
        let objects = v.all_objects();
        let ops: Vec<OpRow> = v.rows("");
        let text = |s: &str| Value::text(s);
        let count = |n: usize| Value::Int(n as i64);
        let moving: Vec<&Object> =
            objects.iter().filter(|o| !self.rests(v, o, &mut BTreeSet::new())).collect();

        let now = self.syncer.state();
        let rows: Vec<SourceRow> =
            v.rows::<SourceRow>("").into_iter().filter(|s| !s.repository.is_empty()).collect();
        let mut folders: BTreeSet<(String, String)> = now.keys().cloned().collect();
        folders.extend(rows.iter().map(|s| (s.repository.clone(), s.folder.clone())));
        let mut applied = true;
        let mut sources = Vec::new();
        for k in folders {
            let row = rows.iter().find(|s| (&s.repository, &s.folder) == (&k.0, &k.1));
            let s = now.get(&k).cloned().unwrap_or_default();
            let state = if s.state.is_empty() { "New" } else { &s.state };
            applied &= matches!(state, "Applied" | "Detached");
            let error = |e: &kermanich_file::FileError| {
                Value::map([
                    ("file", text(&e.file)),
                    ("line", Value::Int(e.line.into())),
                    ("what", text(&e.what)),
                ])
            };
            sources.push(Value::map([
                ("repository", text(&k.0)),
                ("folder", text(&k.1)),
                ("target", row.map_or(Value::Null, |r| text(r.target.as_str()))),
                ("state", text(state)),
                ("commit", text(row.map_or("", |r| &r.commit))),
                ("seen", text(&s.seen)),
                ("text", text(&s.text)),
                ("fix", text(&s.fix)),
                ("errors", Value::List(s.errors.iter().map(error).collect())),
            ]));
        }
        let waits: Vec<Value> = ops
            .iter()
            .filter(|o| matches!(o.kind, OpKind::Permit { at: None } | OpKind::Question { answer: None, .. }))
            .map(|o| {
                let path = v.object(&o.object).map_or_else(String::new, |x| v.path(&x.namespace));
                let question = matches!(o.kind, OpKind::Question { .. });
                let loses = operation(o).loses.iter().map(|l| text(l)).collect();
                Value::map([
                    ("id", text(&o.id)),
                    ("object", text(&o.label)),
                    ("namespace", path.into()),
                    ("step", text(&o.step)),
                    ("loses", Value::List(loses)),
                    ("question", question.into()),
                    ("text", text(if question { &o.reason } else { "" })),
                    ("since", Value::Int(o.created as i64)),
                ])
            })
            .collect();
        let problems: Vec<Value> = objects
            .iter()
            .filter(|o| o.state != State::Detached)
            .flat_map(|o| o.conditions.iter().map(move |c| (o, c)))
            .filter(|(_, c)| {
                if c.name == "Ready" {
                    c.answer != Answer::Yes && c.reason != "Waiting"
                } else {
                    c.answer == Answer::Yes
                }
            })
            .map(|(o, c)| {
                Value::map([
                    ("object", o.label().into()),
                    ("namespace", v.path(&o.namespace).into()),
                    ("text", text(&c.text)),
                    ("fix", text(&c.fix)),
                ])
            })
            .collect();
        let live = self.c.nodes.each(|id, l| (id.clone(), l.pulse.clone(), l.strays.len()));
        let mut notes = Vec::new();
        let nodes: Vec<Value> = v
            .rows::<NodeRow>("")
            .iter()
            .map(|n| {
                let l = live.iter().find(|l| l.0 == n.hello.node);
                if let Some((_, p, strays)) = l {
                    if *strays > 0 {
                        notes.push(format!(
                            "{} runs {strays} copies that the core does not know. They are left alone",
                            n.hello.name
                        ));
                    }
                    if p.disk_size > 0 && p.disk_free < p.disk_size / 10 {
                        notes.push(format!("the disk of {} is nearly full", n.hello.name));
                    }
                }
                Value::map([
                    ("name", text(&n.hello.name)),
                    ("connected", l.is_some().into()),
                    ("platform", text(&n.hello.platform)),
                ])
            })
            .collect();
        let intents = v.rows::<crate::db::Intent>("").len();
        let settled = applied && intents == 0 && moving.is_empty();
        let ready = objects.iter().filter(|o| o.is_ready()).count();
        let detached = objects.iter().filter(|o| o.state == State::Detached).count();
        let failed = objects.iter().filter(|o| parked(o)).count();
        let counts = [
            ("total", count(objects.len())),
            ("ready", count(ready)),
            ("detached", count(detached)),
            ("failed", count(failed)),
            ("waiting", count(objects.len() - ready - detached - failed)),
        ];
        Value::map([
            ("installation", text(&self.c.installation)),
            ("revision", Value::Int(v.revision() as i64)),
            ("settled", settled.into()),
            ("node", nodes.first().cloned().unwrap_or(Value::Null)),
            ("nodes", Value::List(nodes)),
            ("objects", Value::map(counts)),
            ("sources", Value::List(sources)),
            ("waits", Value::List(waits.clone())),
            ("waiting", Value::List(waits)),
            ("problems", Value::List(problems)),
            ("notes", Value::List(notes.into_iter().map(Value::Text).collect())),
        ])
    }

    /// Ready, or stopped in a way that only a person can change.
    fn rests(&self, v: &View, o: &Object, seen: &mut BTreeSet<Id>) -> bool {
        if !seen.insert(o.id.clone()) {
            return false;
        }
        if o.state == State::Detached || parked(o) {
            return true;
        }
        if v.work(&o.id).operation.is_some() {
            return false;
        }
        if o.is_ready() {
            // A change of something it uses may not have reached it yet.
            let current = || compile(v, o, &self.c.installation).map(|c| c.template.version).ok();
            return !matches!(o.kind.as_str(), "Service" | "StatefulService" | "NodeService")
                || o.status.get("version").and_then(Value::as_text) == current().as_deref();
        }
        // The disk is only kept for a while.
        if o.state == State::Retiring && o.status.get("state").and_then(Value::as_text) == Some("Trashed") {
            return true;
        }
        let Some(c) =
            o.condition("Ready").filter(|c| c.reason == "Waiting" || c.text.starts_with("waits for"))
        else {
            return false;
        };
        let near: Vec<Object> = if o.state == State::Retiring {
            v.users(o)
        } else {
            let used = crate::refs::uses(&o.kind, &o.spec)
                .into_iter()
                .filter_map(|(_, r)| v.named(&o.namespace, &r));
            used.chain(v.children(&o.id)).collect()
        };
        near.iter().any(|u| c.text.contains(&u.label()) && !u.is_ready() && self.rests(v, u, seen))
    }
}
fn parked(o: &Object) -> bool {
    let c = o.condition("Ready");
    o.state != State::Detached
        && c.is_some_and(|c| c.answer == Answer::No && !c.fix.starts_with("nothing to do"))
}

/// Input of a command: what came with the question, and what may follow.
struct Talk {
    input: Vec<u8>,
    more: Option<mpsc::Receiver<Input>>,
}
fn describe_run(r: &RunRow) -> Value {
    let text = |s: &str| Value::text(s);
    Value::map([
        ("id", text(r.id.as_str())),
        ("cause", text(&r.cause)),
        ("state", text(&format!("{:?}", r.state))),
        ("attempt", Value::Int(r.attempt.into())),
        ("started", Value::Int(r.started as i64)),
        ("ended", Value::Int(r.ended as i64)),
        ("text", text(&r.text)),
        ("exitCode", r.exit_code.map_or(Value::Null, |e| Value::Int(e.into()))),
        ("parameters", Value::Map(r.parameters.iter().map(|(k, v)| (k.clone(), text(v))).collect())),
    ])
}

struct Close<'a> {
    api: &'a Api,
    node: Id,
    id: Id,
}
impl Drop for Close<'_> {
    fn drop(&mut self) {
        self.api.c.nodes.close(&self.node, &self.id);
    }
}

/// `Service.rollout.deadline`: what a field means, from the definition itself.
fn explain(path: &str) -> Result<String, Fault> {
    let mut parts = path.split('.').filter(|p| *p != "spec");
    let kind = parts.next().unwrap_or_default();
    let Some(d) = kermanich_types::get(kind) else {
        let all: Vec<&str> = kermanich_types::all().keys().map(String::as_str).collect();
        return Err(not_found(format!("there is no kind {kind}. Known are {}", all.join(", "))));
    };
    let mut f = &d.spec;
    for p in parts {
        while let Type::List(inner) | Type::Map(inner) = f.shape() {
            f = inner;
        }
        let next = if let Type::Object(m) = f.shape() { m.get(p) } else { None };
        f = next.ok_or_else(|| not_found(format!("{kind} has no field `{p}` there")))?;
    }
    let about = if std::ptr::eq(f, &d.spec) { &d.about } else { &f.about };
    let mut out = format!("{path}  {}\n", type_name(f));
    if !about.is_empty() {
        out += &format!("{about}\n");
    }
    while let Type::List(inner) | Type::Map(inner) = f.shape() {
        f = inner;
    }
    if let Type::Object(m) = f.shape() {
        let mut fields: Vec<_> = m.iter().collect();
        fields.sort_by_key(|(_, f)| f.order);
        for (k, f) in fields {
            let mut notes = vec![];
            if f.required {
                notes.push("required".to_owned());
            }
            if let Some(j) = f.default.as_ref().and_then(|d| d.to_json().ok()) {
                notes.push(format!("default {j}"));
            }
            if f.since > kermanich_model::definition::BUILD {
                notes.push(format!("comes with build {}", f.since));
            }
            let notes = if notes.is_empty() { String::new() } else { format!(" ({})", notes.join(", ")) };
            out += &format!("  {k}: {}{notes}  {}\n", type_name(f), f.about);
        }
    }
    Ok(out)
}
fn type_name(f: &Field) -> String {
    match f.shape() {
        Type::Any | Type::Shared(_) => "any data".into(),
        Type::Number => "number".into(),
        Type::Bool => "true or false".into(),
        Type::Int { min, max } if *max == i64::MAX => format!("number from {min}"),
        Type::Int { min, max } => format!("number from {min} to {max}"),
        Type::Text { .. } => "text".into(),
        Type::Enum(v) => v.join(" | "),
        Type::Size => "size, such as 512Mi".into(),
        Type::Cpu => "CPUs, such as 500m".into(),
        Type::Duration => "time, such as 30s".into(),
        Type::Count => "number or share, such as 25%".into(),
        Type::Ref(k) if k.is_empty() => "reference".into(),
        Type::Ref(k) => format!("reference to {}", k.join(" or ")),
        Type::List(f) => format!("list of {}", type_name(f)),
        Type::Map(f) => format!("map of {}", type_name(f)),
        Type::Object(_) => "map".into(),
    }
}
