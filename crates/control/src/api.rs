//! Answers to the command line.
use crate::{
    archive::Archive,
    builtin::{Context, job, secret, service, set},
    compile::compile,
    db::{
        CopyRow, Db, NamespaceRow, NodeRow, OpKind, OpRow, RunRow, RunState, SourceRow, Tx, View, WriteError,
    },
    driver::drop_stale,
    people::Rights,
    plan::{From, Planner},
    promote::Promoter,
    rollout::{RolloutRow, Stage},
    sources::Wanted,
    sync::Syncer,
    watch::watch,
    why::why,
    world::sleep_ms,
};
use kermanich_model::{Answer, Condition, Id, Object, State, Value};
use kermanich_proto::{
    Fault,
    client::{CopyUsage, Files, Input, Listed, NodeUsage, Point, Reply, Request, Usage},
    cluster,
    engine::Outcome,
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
    pub promoter: Option<Arc<Promoter>>,
    /// Audit entries that are not in the store any more.
    pub archive: Option<Arc<Archive>>,
    /// Reads what is published for outsiders.
    pub reader: Arc<dyn crate::issuer::Reader>,
    pub alerts: Arc<crate::alerts::Alerts>,
    pub upkeep: Arc<crate::upkeep::Upkeep>,
    pub signin: Arc<crate::signin::SignIn>,
    pub power: Arc<crate::power::Power>,
}
type Answered = Result<Reply, Fault>;
/// How long a terminal or a stream can outlive the role that allowed it.
const AGAIN_MS: u64 = 5_000;

pub fn not_found(text: String) -> Fault {
    Fault::new("NotFound", text).fix("`kermanich status` and `kermanich get <kind>` show what exists")
}
pub use crate::operations::describe as operation;

/// `from-backup` may carry the moment: `from-backup@2026-12-22T14:20:00Z`.
fn possible(answers: &[String], choice: &str) -> bool {
    let has = |w: &str| answers.iter().any(|a| a == w);
    let moment = |at: &str| at.ends_with('Z') && at.parse::<jiff::Timestamp>().is_ok();
    has(choice) || choice.split_once('@').is_some_and(|(w, at)| w == "from-backup" && has(w) && moment(at))
}
#[test]
fn from_backup_may_carry_a_moment() {
    let all = ["wait", "from-backup"].map(String::from);
    for good in ["wait", "from-backup", "from-backup@2026-12-22T14:20:00Z"] {
        assert!(possible(&all, good), "{good}");
    }
    for bad in [
        "",
        "recreate",
        "wait@2026-12-22T14:20:00Z",
        "from-backup@",
        "from-backup@today",
        "from-backup@2026-12-22T14:20:00+01:00",
    ] {
        assert!(!possible(&all, bad), "{bad}");
    }
    assert!(!possible(&all[..1], "from-backup@2026-12-22T14:20:00Z"));
}
impl Api {
    pub fn db(&self) -> &Db {
        &self.c.db
    }
    /// Reads the audit log. Old parts of it are in files, so not on a thread that others wait for.
    async fn past<T: Send + 'static>(
        &self,
        f: impl FnOnce(Option<&Archive>, &View) -> T + Send + 'static,
    ) -> T {
        let (a, v) = (self.archive.clone(), self.db().view());
        match a {
            None => f(None, &v),
            Some(a) => {
                let done = tokio::task::spawn_blocking(move || f(Some(&a), &v)).await;
                done.unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()))
            }
        }
    }
    pub fn find(&self, v: &View, namespace: &str, label: &str) -> Result<Object, Fault> {
        let ns = v
            .namespace_at(namespace)
            .ok_or_else(|| not_found(format!("there is no namespace {namespace}")))?;
        v.named(&ns.id, label).ok_or_else(|| not_found(format!("there is no {label} in {namespace}")))
    }
    /// Repeats a change until nobody interferes.
    pub async fn change<T>(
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
        let (who, r) = crate::signin::unwrap(&v, self.db().world.now(), who, r)?;
        let who = who.as_str();
        crate::people::check(&v, who, &r)?;
        crate::people::note(self.db(), who).await?;
        // These go on for as long as the caller likes, so the right to them is looked at again.
        let long = |r: &Request| {
            matches!(
                r,
                Request::Exec { .. } | Request::Connect { .. } | Request::Watch | Request::Logs { .. }
            )
        };
        if !long(&r) {
            return self.work(v, who, r, early, more).await;
        }
        let (q, rights) = (r.clone(), Rights::of(&v, who));
        let taken = async {
            loop {
                sleep_ms(AGAIN_MS).await;
                let v = self.db().view();
                crate::people::check(&v, who, &q)?;
                // What is shown depends on every single role. A caller that asks again sees the right part.
                if matches!(q, Request::Watch) && Rights::of(&v, who) != rights {
                    return Err(
                        Fault::new("RightsChanged", "the roles of this person have changed").fix("ask again")
                    );
                }
            }
        };
        tokio::select! {
            biased;
            r = self.work(v, who, r, early, more) => r,
            r = taken => r,
        }
    }
    async fn work(
        &self,
        v: View,
        who: &str,
        r: Request,
        early: &mpsc::Sender<Reply>,
        more: mpsc::Receiver<Input>,
    ) -> Answered {
        match r {
            Request::Status => Ok(Reply::Status(self.status(&v, crate::mode::look(&self.c).await))),
            Request::Plan { files, target } => {
                let (l, from) = self.load(files, &target, who, Rights::need_plan)?;
                Ok(Reply::Plan(self.planner.plan(&l, &from).await?))
            }
            Request::Apply { files, target, expect } => {
                let (l, from) = self.load(files, &target, who, |r, p| r.need(cluster::Role::Developer, p))?;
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
                let rights = Rights::of(&v, who);
                let all = match &kind {
                    Some(k) => v.of_kind(k),
                    None => v.all_objects(),
                };
                let mut objects: Vec<Listed> = all
                    .into_iter()
                    .map(|object| Listed { namespace: v.path(&object.namespace), object })
                    .filter(|l| rights.may(cluster::Role::Viewer, &l.namespace))
                    .filter(|l| namespace.as_ref().is_none_or(|n| l.namespace == *n))
                    .collect();
                objects
                    .sort_by(|a, b| (&a.namespace, a.object.label()).cmp(&(&b.namespace, b.object.label())));
                Ok(Reply::Objects { revision: v.revision(), objects })
            }
            Request::Get { namespace, label } => {
                let mut object = self.find(&v, &namespace, &label)?;
                let late = crate::compile::until_the_next_plan(&v, &object, self.db().world.now());
                object.conditions.extend(late);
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
                let o = self.find(&v, &namespace, &label)?;
                let mut lines = why(&v, &o, self.db().world.now());
                if let Some((cause, next)) = crate::patch::over_object(&v, &o) {
                    lines.insert(0, kermanich_proto::client::WhyLine { what: o.label(), cause, next });
                }
                Ok(Reply::Why(lines))
            }
            Request::Reach { namespace, from, to } => {
                let a = self.find(&v, &namespace, &from)?;
                let parts: Vec<&str> = to.rsplitn(3, '/').collect();
                let b = match parts[..] {
                    [name, kind, path] if path.starts_with('/') => {
                        self.find(&v, path, &format!("{kind}/{name}"))?
                    }
                    _ => self.find(&v, &namespace, &to)?,
                };
                let line = |what: String, cause: String, next: String| kermanich_proto::client::WhyLine {
                    what,
                    cause,
                    next,
                };
                let ways = match crate::network::explain(&v, &a, &b, self.db().world.now()) {
                    Ok(l) => l
                        .into_iter()
                        .map(|w| line(format!("{from} reaches {to}"), w, String::new()))
                        .collect(),
                    Err(why) => vec![line(
                        format!("{from} does not reach {to}"),
                        why,
                        format!("add `- {{ref: {to}}}` to `uses` of {from}, or a NetworkPolicy"),
                    )],
                };
                Ok(Reply::Why(ways))
            }
            Request::History { namespace, label, limit } => {
                let o = self.find(&v, &namespace, &label)?;
                let limit = limit.clamp(1, 10_000) as usize;
                Ok(Reply::History(
                    self.past(move |a, v| match a {
                        Some(a) => a.history(v, &o.id, limit),
                        None => v.history(&o.id, limit),
                    })
                    .await,
                ))
            }
            Request::Explain { path } => {
                kermanich_types::explain::explain(&path).map(Reply::Text).map_err(not_found)
            }
            Request::Run { namespace, job, parameters } => self.run(who, &namespace, &job, parameters).await,
            Request::SetSecret { namespace, name, keys } => {
                self.set_secret(who, &namespace, &name, keys).await
            }
            Request::Operation { id } => self.one_operation(&v, &id),
            Request::Allow { id, .. } => {
                Err(Fault::new("NeedsSignature", "a typed name permits nothing any more")
                    .fix(format!("kermanich approve {id}")))
            }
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
            Request::Connect { namespace, label, port, copy, look } => {
                use crate::connect::{ONE_ENTRY_MS, WHAT, end};
                let o = self.find(&v, &namespace, &label)?;
                let (of, port, number) = end(&v, &o, port)?;
                if look {
                    return Ok(Reply::Text(port.to_string()));
                }
                let (now, port) = (self.db().world.now(), Value::Int(port.into()));
                let same = |a: &kermanich_proto::client::AuditEntry| {
                    a.who == who && a.what == WHAT && a.detail.get("port") == Some(&port)
                };
                if !v.history(&o.id, 200).iter().any(|a| same(a) && a.at + ONE_ENTRY_MS > now) {
                    self.change(who, |_, tx| {
                        tx.audit(Some(&o), WHAT, Value::map([("port", port.clone())]));
                        Ok(())
                    })
                    .await?;
                }
                let talk = Talk { input: vec![], more: Some(more) };
                let order = |copy, _| SessionOrder::Connect { copy, port: number };
                self.session(&v, &of, None, copy, Some(talk), early, order).await
            }
            Request::SignIn(q) => self.signin.answer(who, q).await.map(Reply::SignIn),
            Request::As { .. } | Request::AsSignedIn { .. } => {
                Err(Fault::new("NotAllowed", "only the web console asks for somebody else"))
            }
            Request::Approval { id } => match id.strip_prefix(crate::operations::PLAN) {
                Some(plan) => self.approval_of_plan(&v, plan).await,
                None => self.approval(&v, &id),
            },
            Request::Approve { content, signature } => self.approve(who, &content, &signature).await,
            Request::Approvers => Ok(self.approvers(&v)),
            Request::AddApprover(a) => self.add_approver(who, a).await,
            Request::RemoveApprover { name } => self.remove_approver(who, &name).await,
            Request::Operations { all } => self.operations(all).await,
            Request::Claim { namespace, label, kind, value, for_ms, reason } => {
                self.claim(who, &namespace, &label, kind, value, for_ms, &reason).await
            }
            Request::Cancel { id } => self.cancel(who, &id).await,
            Request::Rollout { namespace, label, order, reason } => {
                self.rollout(who, &namespace, &label, order, &reason).await
            }
            Request::StartWorkflow { namespace, name, inputs } => {
                self.start_workflow(who, &namespace, &name, inputs).await
            }
            Request::WorkflowRuns { of } => self.workflow_runs(&v, of),
            Request::Cloud(r) => self.cloud(who, r, early).await.map(Reply::Cloud),
            Request::Cluster(q) => {
                if let Some(r) = crate::people::answer(self.db(), self.c.nodes.cores(), who, &q).await {
                    return r.map(Reply::Cluster);
                }
                if let Some(r) = crate::backup::answer(self.db(), &self.c.nodes, who, &q).await {
                    return r.map(Reply::Cluster);
                }
                if let Some(r) = crate::histories::answer(&self.c, who, &q).await {
                    return r.map(Reply::Cluster);
                }
                if let Some(r) = crate::storage::answer(self.db(), who, &q).await {
                    return r.map(Reply::Cluster);
                }
                if let Some(r) = crate::outside::answer(self.db(), who, &q).await {
                    return r.map(Reply::Cluster);
                }
                if let Some(r) = self.issuer(who, &q).await {
                    return r.map(Reply::Cluster);
                }
                if let Some(r) = self.signin.manage(who, &q).await {
                    return r.map(Reply::Cluster);
                }
                if let Some(r) = self.power.answer(who, &q).await {
                    return r.map(Reply::Cluster);
                }
                if let Some(r) = crate::builtin::own::answer(&self.c, who, &q).await {
                    return r.map(Reply::Cluster);
                }
                if let Some(r) = self.alerts.answer(who, &q).await {
                    return r.map(Reply::Cluster);
                }
                if let Some(r) = self.upkeep.answer(who, &q).await {
                    return r.map(Reply::Cluster);
                }
                if let Some(r) = crate::limits::answer(self.db(), who, &q).await {
                    return r.map(Reply::Cluster);
                }
                crate::nodes::answer(self.db(), &self.c.nodes, who, q).await.map(Reply::Cluster)
            }
            Request::Look(q) => self.look(&v, q).await.map(Reply::Look),
            Request::Env(q) => self.env(&v, who, q).await,
            Request::Watch => watch(self.db(), early).await,
            Request::Activity { before, limit } => {
                let before = if before == 0 { self.db().world.now() + 1 } else { before };
                let limit = limit.clamp(1, 1000) as usize;
                Ok(Reply::History(
                    self.past(move |a, v| match a {
                        Some(a) => a.activity(v, before, limit),
                        None => v.activity(before, limit),
                    })
                    .await,
                ))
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
                    if crate::leave::stay(tx, v, &old) {
                        tx.audit(Some(&old), "its delete was taken back", Value::Null);
                        return Ok(());
                    }
                    if old.state != State::Retiring {
                        return Err(Fault::new("NotDeleted", format!("{label} is not being deleted")));
                    }
                    let new = Object { state: State::Wanted, ..old.clone() };
                    tx.save(Some(&old), &new);
                    crate::leave::parts_back(tx, v, &old);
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

    pub(crate) fn load(
        &self,
        files: Files,
        target: &str,
        who: &str,
        need: impl Fn(&Rights, &str) -> Result<(), Fault>,
    ) -> Result<(kermanich_file::Loaded, From), Fault> {
        let files: kermanich_file::Files = files.into_iter().collect();
        let mut get = |commit: Option<&str>| match commit {
            None => Ok(files.clone()),
            Some(c) => {
                Err(format!("the package is pinned to {c}, and local files do not contain other commits"))
            }
        };
        match kermanich_file::load(target, &mut get) {
            kermanich_file::Read::Complete(l) => {
                // The files name their target by its ID and may move it. So the places count where it is now,
                // not only those that the files write.
                let (v, t) = (self.db().view(), &l.target);
                let stored = v.rows::<NamespaceRow>("").into_iter();
                let its = stored.filter(|n| n.target == t.id);
                let rights = Rights::of(&v, who);
                for path in its.map(|n| n.path).chain([t.namespace.clone()]) {
                    need(&rights, &path)?;
                }
                Ok((l, From { folder: target.trim_matches('/').into(), by: who.into(), ..From::default() }))
            }
            kermanich_file::Read::Broken(e) => Err(crate::plan::Refusal::Files(e).into()),
            kermanich_file::Read::Unreadable(why) => Err(Fault::new("Unreadable", why)),
        }
    }

    async fn decide(&self, who: &str, id: &str, choice: &str) -> Answered {
        self.change(who, |v, tx| {
            let mut op = v.row::<OpRow>(id).ok_or_else(|| not_found(format!("there is no question {id}")))?;
            let OpKind::Question { answers, answer, .. } = &mut op.kind else {
                return Err(
                    Fault::new("NotAQuestion", "this needs a permit").fix(format!("kermanich approve {id}"))
                );
            };
            // A volume offers one moment, and a database leaves it to the person.
            let picked = crate::histories::chosen(v, &op.object, answers, choice);
            let Some(choice) = picked.or_else(|| possible(answers, choice).then(|| choice.to_owned())) else {
                return Err(Fault::new("BadAnswer", format!("possible answers are {}", answers.join(", "))));
            };
            *answer = Some(choice.clone());
            tx.audit(
                v.object(&op.object).as_ref(),
                "answered",
                Value::map([("question", op.step.as_str().into()), ("answer", choice.as_str().into())]),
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
        if crate::courier::reference(&o).is_some() {
            return Err(Fault::new(
                "InEnvironment",
                format!("{label} has the value of the capture, and all environments of the pool share it"),
            )
            .fix("set it in the namespace that was captured, and make another capture"));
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
        // The output of a job that has ended can still be read, but nothing can be started in it.
        copies.retain(|c| talk.is_none() || !c.is_finished());
        // A machine without power leaves its connection open for a long time, and nothing answers on it.
        let silent = |v: &View, node: &Id| {
            v.row::<crate::nodes::MachineRow>(node.as_str()).is_some_and(|m| {
                matches!(m.state, crate::nodes::NodeState::Silent | crate::nodes::NodeState::Lost)
            })
        };
        // For logs the copy in trouble is the interesting one, for a command one that works.
        copies.sort_by_key(|c| {
            (silent(v, &c.node), c.is_finished(), c.serves() == talk.is_none(), std::cmp::Reverse(c.created))
        });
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
        if silent(v, &c.node) {
            return Err(offline());
        }
        let order = order(c.id.clone(), container);
        if matches!(order, SessionOrder::Connect { .. })
            && !crate::nodes::knows(v, &c.node, kermanich_proto::node::CONNECTS)
        {
            return Err(Fault::new(
                "OldAgent",
                "the agent on the machine of this copy is older and cannot do this",
            )
            .fix("kermanich upgrade"));
        }
        let mut events = self.c.nodes.open(&c.node, &id, order).await.ok_or_else(offline)?;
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
            loop {
                let next = tokio::select! {
                    e = events.recv() => e,
                    () = crate::world::sleep_ms(5_000) => {
                        if silent(&self.db().view(), &c.node) {
                            return Err(offline());
                        }
                        continue;
                    }
                };
                let Some(e) = next else { break };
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
                    let whole = n.hello.whole.map_or(n.hello.memory_bytes, |w| w.1);
                    p.memory_kib = ((whole >> 10) as u32).saturating_sub(p.memory_kib);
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

    fn status(&self, v: &View, mode: crate::mode::Mode) -> Value {
        let ops: Vec<OpRow> = v.rows("");
        let text = |s: &str| Value::text(s);
        let count = |n: usize| Value::Int(n as i64);
        let (mut total, mut ready, mut detached, mut failed, mut moving) = (0, 0, 0, 0, 0);
        let (mut problems, mut later): (Vec<Value>, Vec<Value>) = (vec![], vec![]);
        let is_problem = |c: &&Condition| match c.name.as_str() {
            "Ready" => c.answer != Answer::Yes && c.reason != "Waiting",
            _ => c.answer == Answer::Yes,
        };
        for o in v.objects() {
            total += 1;
            ready += usize::from(o.is_ready());
            detached += usize::from(o.state == State::Detached);
            failed += usize::from(parked(&o));
            moving += usize::from(!self.rests(v, &o, &mut BTreeSet::new()));
            if o.state == State::Detached {
                continue;
            }
            let now = self.db().world.now();
            later.extend(crate::why::after_the_watch(&o, now).map(|(why, next)| {
                Value::map([
                    ("object", o.label().into()),
                    ("namespace", v.path(&o.namespace).into()),
                    ("text", text(&why)),
                    ("fix", text(&next)),
                ])
            }));
            let late = crate::compile::until_the_next_plan(v, &o, now);
            problems.extend(o.conditions.iter().chain(&late).filter(is_problem).map(|c| {
                Value::map([
                    ("object", o.label().into()),
                    ("namespace", v.path(&o.namespace).into()),
                    ("text", text(&c.text)),
                    ("fix", text(&c.fix)),
                ])
            }));
        }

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
            applied &= matches!(state, "Applied" | "Detached" | "Patched");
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
        let over = crate::patch::list(v);
        let patched = over.iter().map(|p| {
            Value::map([
                ("namespace", text(&p.namespace)),
                ("folder", text(&p.folder)),
                ("by", text(&p.owner)),
                ("changes", count(p.patches.iter().map(|p| p.changes.len()).sum())),
                ("until", Value::Int(p.patches.iter().map(|p| p.until).max().unwrap_or(0) as i64)),
                ("problem", text(if p.unreadable.is_empty() { &p.stuck } else { &p.unreadable })),
            ])
        });
        let patched: Vec<Value> = patched.collect();
        let plans = crate::operations::plans_that_wait(v).into_iter().filter(|p| p.1 > 1);
        let plans =
            plans.map(|(plan, n)| Value::map([("plan", text(&plan)), ("objects", count(n))])).collect();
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
        let live = self
            .c
            .nodes
            .each(|id, l| (id.clone(), l.pulse.clone(), l.strays.clone(), l.network_refused.clone()));
        let mut notes = crate::people::alerts(v, self.db().world.now());
        notes.extend(crate::backup::notes(v, self.db().world.now()));
        notes.extend(crate::words::note(v, &self.db().late()));
        if let crate::mode::Mode::Unclear(why) = &mode {
            notes.push(format!(
                "it is not clear that this is a test installation, so it counts as production: {why}"
            ));
        }
        let nodes: Vec<Value> = v
            .rows::<NodeRow>("")
            .iter()
            .map(|n| {
                let l = live.iter().find(|l| l.0 == n.hello.node);
                if let Some((_, p, strays, refused)) = l {
                    if let Some((_, why)) = refused {
                        notes.push(format!(
                            "{} refused the last rules for the network, still has older ones and takes no new \
                             copies: {why}",
                            n.hello.name
                        ));
                    }
                    if let Some(p) = p.pool.filter(|p| p.used >= 80) {
                        notes.push(format!(
                            "the disk for volumes of {} is {} % full. At 100 % every volume there fails",
                            n.hello.name, p.used
                        ));
                    }
                    if !strays.is_empty() {
                        let mut ids: Vec<&str> = strays.iter().take(5).map(Id::as_str).collect();
                        ids.extend((strays.len() > 5).then_some("…"));
                        notes.push(format!(
                            "{} runs {} copies that the core does not know. They are left alone, and keep their \
                             disks: {}. To see what they are, and to stop one, on that machine: kermanich-node \
                             copies, kermanich-node stop-copy <id>",
                            n.hello.name,
                            strays.len(),
                            ids.join(", ")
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
        let alert = |a: cluster::AlertView| {
            Value::map([
                ("name", text(&a.name)),
                ("text", text(&a.text)),
                ("next", text(&a.next)),
                ("urgent", a.urgent.into()),
                ("since", Value::Int(a.since as i64)),
            ])
        };
        let alerts = crate::alerts::list(v).into_iter().filter(|a| a.ended == 0).map(alert).collect();
        let intents = v.rows::<crate::db::Intent>("").len();
        let settled = applied && intents == 0 && moving == 0;
        let counts = [
            ("total", count(total)),
            ("ready", count(ready)),
            ("detached", count(detached)),
            ("failed", count(failed)),
            ("waiting", count(total - ready - detached - failed)),
        ];
        Value::map([
            ("installation", text(&self.c.installation)),
            ("mode", if mode.is_test() { text(kermanich_proto::mode::TEST) } else { Value::Null }),
            ("revision", Value::Int(v.revision() as i64)),
            ("settled", settled.into()),
            ("node", nodes.first().cloned().unwrap_or(Value::Null)),
            ("nodes", Value::List(nodes)),
            ("objects", Value::map(counts)),
            ("sources", Value::List(sources)),
            ("patched", Value::List(patched)),
            ("waits", Value::List(waits.clone())),
            ("plans", Value::List(plans)),
            ("waiting", Value::List(waits)),
            ("problems", Value::List(problems)),
            ("later", Value::List(later)),
            ("alerts", Value::List(alerts)),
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
            if o.kind != "Service" {
                return !matches!(o.kind.as_str(), "StatefulService" | "NodeService")
                    || o.status.get("version").and_then(Value::as_text) == current().as_deref();
            }
            let wanted = current();
            let Some(r) = v.row::<RolloutRow>(o.id.as_str()) else { return false };
            let runs = match &r.run {
                // Every copy runs it already, and only the time of the watch is left.
                Some(run) => matches!(run.stage, Stage::Watch | Stage::After).then_some(&run.to),
                None => r.stable.as_ref(),
            };
            return runs.map(|k| k.version.as_str()) == wanted.as_deref();
        }
        // The disk is only kept for a while, and its secret with it.
        let state = o.status.get("state").and_then(Value::as_text);
        if o.state == State::Retiring && matches!(state, Some("Trashed" | "Kept")) {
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
