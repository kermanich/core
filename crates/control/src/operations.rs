//! Operations: what was asked of an object, by whom, and what became of it. Also claims, and the
//! signatures without which nothing is lost.
//!
//! The driver runs the operations of one object one after another. This file asks, signs, cancels
//! and remembers. Nothing here acts outside.
use crate::{
    api::Api,
    db::{
        ApproverRow, DoneRow, OpKind, OpRow, RolloutRow, Signed, Tx, UsedRow, View, Work, WriteError, op_id,
    },
    driver::{ask_gate, first_step, loses, lost},
    gate::Verdict,
    leave,
    loads::Need,
    rollout::Stage,
    runs::{self, WorkflowRow},
    world::sleep_ms,
};
use kermanich_model::{Id, Loss, Object, State, Value, definition::BUILD};
use kermanich_proto::{
    Fault,
    approval::{Approver, Content, LONGEST_MS, Lost, NAMESPACE},
    change::{Asked, AskedFrom, CLAIM_MAX_MS, CLAIM_MS, ClaimKind, Details, Phase, RolloutOrder, Step},
    client::{Operation, Reply},
    engine::Effect,
    version::FORMAT,
};
use std::collections::BTreeMap;

/// Operations that are over, kept for `operations --all`.
const KEPT: usize = 2_000;
const PER_LIST: usize = 500;

fn not_found(id: &str) -> Fault {
    Fault::new("NotFound", format!("there is no operation {id}"))
        .fix("`kermanich operations` shows what is open")
}
/// Stands for the installation itself, where an operation is about no object.
pub fn nobody() -> Id {
    Id::from_parts(0, 0)
}

pub fn describe(o: &OpRow) -> Operation {
    let state = match &o.kind {
        _ if o.phase.is_over() => format!("{:?}", o.phase),
        OpKind::Permit { at: None } => "Waiting".into(),
        OpKind::Permit { .. } => "Permitted".into(),
        OpKind::Question { question, answers, .. } => {
            format!("Question: {question} Answers: {}", answers.join(", "))
        }
        OpKind::Plain => format!("{:?}", o.phase),
        OpKind::Claim { kind, .. } => format!("Holds: {}", kind.name()),
    };
    let (question, answers) = match &o.kind {
        OpKind::Question { question, answers, .. } => (question.clone(), answers.clone()),
        _ => Default::default(),
    };
    let expires = if let OpKind::Claim { until, .. } = &o.kind { Some(*until) } else { None };
    let phase = match &o.kind {
        _ if o.phase.is_over() || o.phase == Phase::Running => o.phase,
        OpKind::Question { code, .. } if code == "UnknownResult" => Phase::Unknown,
        OpKind::Permit { at: None } | OpKind::Question { .. } => Phase::WaitsForPerson,
        OpKind::Claim { .. } => Phase::Running,
        _ => Phase::Planned,
    };
    let began = Step {
        id: o.step.clone(),
        phase,
        started: o.created,
        ended: o.ended,
        text: if o.result.is_empty() { o.reason.clone() } else { o.result.clone() },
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
        details: Details {
            name: o.step.clone(),
            input: o.input.clone(),
            asked: o.asked.clone(),
            phase,
            steps: vec![began],
            result: o.result.clone(),
            expires,
            created: o.created,
            ended: o.ended,
            lost: o.lost.clone(),
            signed_by: o.signed_by.clone(),
        },
    }
}

/// Moves an operation to those that are over.
pub fn finish(tx: &mut Tx, mut op: OpRow, phase: Phase, result: &str) {
    tx.drop_row(op.clone());
    (op.phase, op.ended, op.result) = (phase, tx.now, result.into());
    let label = format!("`{}` of {}: {phase:?}", op.step, op.label);
    tx.audit(None, &label, Value::map([("operation", op.id.as_str().into()), ("result", result.into())]));
    tx.put(DoneRow { rev: 0, op });
}

impl Api {
    pub async fn operations(&self, all: bool) -> Result<Reply, Fault> {
        let v = self.db().view();
        let mut list: Vec<OpRow> = if all {
            v.rows::<DoneRow>("").into_iter().rev().take(PER_LIST).map(|d| d.op).collect()
        } else {
            vec![]
        };
        list.extend(v.rows::<OpRow>(""));
        list.sort_by(|a, b| (a.created, &a.id).cmp(&(b.created, &b.id)));
        Ok(Reply::Operations(list.iter().map(describe).collect()))
    }
    pub fn one_operation(&self, v: &View, id: &str) -> Result<Reply, Fault> {
        let done = || v.rows::<DoneRow>("").into_iter().rev().map(|d| d.op).find(|o| o.id == id);
        let op = v.row::<OpRow>(id).or_else(done).ok_or_else(|| not_found(id))?;
        Ok(Reply::Operation(Box::new(describe(&op))))
    }

    /// The bytes to sign. Nothing about them is remembered here.
    pub fn approval(&self, v: &View, id: &str) -> Result<Reply, Fault> {
        let op = v.row::<OpRow>(id).ok_or_else(|| not_found(id))?;
        match op.kind {
            OpKind::Permit { at: None } => {}
            OpKind::Permit { .. } => return Err(Fault::new("Approved", "it is approved already")),
            OpKind::Question { .. } => {
                return Err(Fault::new("NotAPermit", "this is a question").fix("use `kermanich answer`"));
            }
            _ => return Err(Fault::new("NotAPermit", "this loses nothing and needs no signature")),
        }
        if v.rows::<ApproverRow>("").is_empty() {
            return Err(nobody_may());
        }
        let now = self.db().world.now().max(op.created);
        Ok(Reply::Approval(content(v, &op, now, now + LONGEST_MS)?.encode()))
    }
    /// The same for everything that waits with one plan, also for what nobody has been asked about yet.
    pub async fn approval_of_plan(&self, v: &View, plan: &str) -> Result<Reply, Fault> {
        ready_for_plans(v)?;
        let plan = whole_plan(v, plan)?;
        if v.rows::<ApproverRow>("").is_empty() {
            return Err(nobody_may());
        }
        let all = self.going(v, &plan).await;
        let asked = last_asked(v, &all);
        let now = self.db().world.now().max(asked);
        Ok(Reply::Approval(content_of_plan(v, &plan, &all, now, now + LONGEST_MS)?.encode()))
    }
    /// What goes with this plan and has not begun, and the parts that ask now. Always in the same order.
    async fn going(&self, v: &View, plan: &str) -> Vec<Going> {
        let mut out = vec![];
        for o in waiting(v, plan) {
            let op = leave::question(v, &o.id);
            let (step, lost) = match &op {
                Some(op) => (op.step.clone(), op.lost.clone()),
                None => {
                    let now = self.db().world.now();
                    let f = first_step(&self.planner.engines, v, &o, &self.c.installation, now).await;
                    (f.step, lost(&f.loss, &o))
                }
            };
            out.push(Going { o, step, lost, op });
        }
        let parts = parts_that_ask(v).into_iter().filter(|p| p.1.plan == plan);
        out.extend(parts.map(|(o, op)| Going {
            o,
            step: op.step.clone(),
            lost: op.lost.clone(),
            op: Some(op),
        }));
        out
    }
    async fn approve_plan(
        &self,
        who: &str,
        bytes: &[u8],
        signature: &str,
        plan: &str,
    ) -> Result<String, Fault> {
        loop {
            // The machines and clouds are asked before the write, and the write fails if anything has changed since.
            let (v, mut tx) = (self.db().view(), self.db().tx(who));
            ready_for_plans(&v)?;
            let all = self.going(&v, plan).await;
            let done = approve_all(&v, &mut tx, bytes, signature, &all)?;
            match self.db().commit(tx).await {
                Ok(_) => return Ok(done),
                Err(WriteError::Conflict(_)) => sleep_ms(5).await,
                Err(e) => return Err(e.into()),
            }
        }
    }
    pub async fn approve(&self, who: &str, bytes: &[u8], signature: &str) -> Result<Reply, Fault> {
        if let Some(c) = Content::decode(bytes).ok().filter(|c| c.operation.starts_with(PLAN)) {
            return self.approve_plan(who, bytes, signature, &c.plan_hash).await.map(Reply::Done);
        }
        let done = self.change(who, |v, tx| approve(v, tx, bytes, signature)).await?;
        Ok(Reply::Done(done))
    }

    pub fn approvers(&self, v: &View) -> Reply {
        Reply::Approvers(v.rows::<ApproverRow>("").into_iter().map(|r| r.approver).collect())
    }
    pub async fn add_approver(&self, who: &str, a: Approver) -> Result<Reply, Fault> {
        let key = kermanich_sign::Public::parse(&a.key).map_err(|e| Fault::new("BadKey", e))?;
        if a.hardware && !key.is_hardware() {
            let text = "this key is a file, and whoever copies the file can sign";
            return Err(Fault::new("SoftwareKey", text).fix(
                "use a security key (`ssh-keygen -t ed25519-sk`), or give `--software` if you accept that",
            ));
        }
        let plain = !a.name.is_empty() && a.name.chars().all(|c| c.is_alphanumeric() || "._-@".contains(c));
        if !plain || a.namespaces.is_empty() || !a.namespaces.iter().all(|n| n.starts_with('/')) {
            let text = "an approver has a plain name and at least one namespace such as `/`";
            return Err(Fault::new("BadApprover", text));
        }
        let a = Approver { key: key.line(), ..a };
        let text = self
            .change(who, |v, tx| {
                let all = v.rows::<ApproverRow>("");
                if all.iter().any(|x| x.approver.name == a.name || x.approver.key == a.key) {
                    return Err(Fault::new("Exists", "there is an approver with this name or key already"));
                }
                if all.is_empty() {
                    // Whoever is root on this machine could change the store as well.
                    if who != "root" {
                        return Err(Fault::new("NotAllowed", "only root may add the first approver")
                            .fix("run this with sudo on the machine of the core"));
                    }
                    if !covers_all(&a) {
                        let text = "the first approver must be one for `/`, or nobody could add others";
                        return Err(Fault::new("BadApprover", text));
                    }
                    tx.audit(None, "first approver", Value::map([("name", a.name.as_str().into())]));
                    tx.put(ApproverRow { rev: 0, approver: a.clone() });
                    return Ok(format!("{} may approve from now on", a.name));
                }
                let input = Value::from_typed(&a).map_err(|e| Fault::new("Bug", e.to_string()))?;
                let need = all.iter().filter(|x| covers_all(&x.approver)).count().min(2);
                let key = kermanich_sign::Public::parse(&a.key).map_err(|e| Fault::new("BadKey", e))?;
                let kind = if a.hardware { "security key" } else { "software key" };
                let what = format!(
                    "from now on may approve losses in {} with the {kind} {}",
                    a.namespaces.join(", "),
                    key.fingerprint()
                );
                let id = about_approvers(tx, "add-approver", &a.name, &what, input, who);
                Ok(format!("this waits for {need} signatures: kermanich approve {id}"))
            })
            .await?;
        Ok(Reply::Done(text))
    }
    pub async fn remove_approver(&self, who: &str, name: &str) -> Result<Reply, Fault> {
        let text = self
            .change(who, |v, tx| {
                let all = v.rows::<ApproverRow>("");
                if !all.iter().any(|x| x.approver.name == name) {
                    return Err(Fault::new("NotFound", format!("there is no approver {name}")));
                }
                if !all.iter().any(|x| x.approver.name != name && covers_all(&x.approver)) {
                    return Err(Fault::new("LastOne", "nobody could approve anything afterwards")
                        .fix("add another one for `/` first"));
                }
                let id = about_approvers(
                    tx,
                    "remove-approver",
                    name,
                    "may approve nothing any more",
                    name.into(),
                    who,
                );
                Ok(format!("this waits for a signature: kermanich approve {id}"))
            })
            .await?;
        Ok(Reply::Done(text))
    }

    /// Starts an operation of the definition. One that loses something first waits for a signature.
    pub async fn operate(
        &self,
        who: &str,
        namespace: &str,
        label: &str,
        operation: &str,
    ) -> Result<Reply, Fault> {
        let waits = self
            .change(who, |v, tx| {
                let o = self.find(v, namespace, label)?;
                let asked = Asked { by: who.into(), from: AskedFrom::Person, reason: String::new() };
                ask(v, tx, &o, operation, asked)
            })
            .await?;
        Ok(Reply::Done(match waits {
            (id, true) => {
                format!("`{operation}` of {label} loses data and waits for: kermanich approve {id}")
            }
            (id, false) => format!("`{operation}` of {label} begins as {id}"),
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn claim(
        &self,
        who: &str,
        namespace: &str,
        label: &str,
        kind: ClaimKind,
        value: u32,
        for_ms: u64,
        reason: &str,
    ) -> Result<Reply, Fault> {
        let for_ms = if for_ms == 0 { CLAIM_MS } else { for_ms };
        if for_ms > CLAIM_MAX_MS {
            return Err(Fault::new("TooLong", "a claim lasts 7 days at most. It can be given again"));
        }
        let id = self
            .change(who, |v, tx| {
                let o = self.find(v, namespace, label)?;
                let runs = kind == ClaimKind::Pause && matches!(o.kind.as_str(), "Workflow" | "Promotion");
                if matches!(kind, ClaimKind::Pause | ClaimKind::Scale) && o.kind != "Service" && !runs {
                    let text = format!("`{}` is not for a {}", kind.name(), o.kind);
                    return Err(Fault::new("NotPossible", text));
                }
                if kind == ClaimKind::Scale {
                    self.room_for(v, &o, value, tx.now)?;
                }
                let asked = Asked { by: who.into(), from: AskedFrom::Person, reason: reason.into() };
                let until = tx.now + for_ms;
                let id = new_id(tx, &o.id, kind.name());
                tx.audit(
                    Some(&o),
                    &format!("{} until {until}", kind.name()),
                    Value::map([("why", reason.into())]),
                );
                tx.put(OpRow {
                    phase: Phase::Running,
                    ..row(tx, id.clone(), &o, kind.name(), OpKind::Claim { kind, value, until }, asked)
                });
                Ok(id)
            })
            .await?;
        Ok(Reply::Done(format!("{id} holds `{}` of {label}. `kermanich cancel {id}` ends it", kind.name())))
    }
    /// A slip of the finger must not take the room of everybody else.
    fn room_for(&self, v: &View, o: &Object, copies: u32, now: u64) -> Result<(), Fault> {
        let most = crate::builtin::service::most(o);
        if copies > most {
            let text = format!("{} may have {most} copies at most", o.label());
            return Err(Fault::new("TooMany", text).fix("raise `scale.max` in the files"));
        }
        let more = copies.saturating_sub(v.copies(&o.id).iter().filter(|c| c.stop.is_none()).count() as u32);
        let Ok(t) = crate::compile::compile(v, o, &self.c.installation) else { return Ok(()) };
        let need = Need::new(t.cpu_milli, t.memory);
        let one = crate::limits::one_copy(t.cpu_milli, t.memory);
        let allowed = crate::limits::fit(v, &o.namespace, &one, now);
        if u64::from(more) > allowed {
            let text = format!(
                "the limit of the namespace leaves room for {allowed} more copies, and {more} would be needed"
            );
            return Err(
                Fault::new("OverLimit", text).fix("claim fewer. `kermanich limit list` shows the limits")
            );
        }
        let fit = self.db().loads().fit(&need, now);
        if u64::from(more) > fit {
            let text = format!("there is room for {fit} more copies, and {more} would be needed");
            return Err(Fault::new("NoRoom", text).fix("claim fewer, or add a machine first"));
        }
        Ok(())
    }
    pub async fn cancel(&self, who: &str, id: &str) -> Result<Reply, Fault> {
        self.change(who, |v, tx| {
            if v.row::<WorkflowRow>(&format!("open/{id}")).is_some() {
                return runs::cancel(v, tx, id, who);
            }
            let op = v.row::<OpRow>(id).ok_or_else(|| not_found(id))?;
            if let Some(o) = v.object(&op.object) {
                let mut w = v.work(&o.id);
                if leave::is_delete(&op, &w) {
                    leave::stay(tx, v, &o);
                    finish(tx, op, Phase::Cancelled, &format!("{who} said no, so it stays"));
                    return Ok(());
                }
                if leave::is_list(&op, &w) {
                    leave::end_list(tx, v, &o, &mut w);
                    tx.put(w);
                    finish(tx, op, Phase::Cancelled, &format!("{who} said no, so the list before counts"));
                    return Ok(());
                }
            }
            let began = op.phase == Phase::Running && !matches!(op.kind, OpKind::Claim { .. });
            let mine = op.operation || matches!(op.kind, OpKind::Claim { .. });
            if began || !mine {
                let text = if began { "it has begun already" } else { "nobody asked for it by hand" };
                return Err(Fault::new("NotNow", text));
            }
            finish(tx, op, Phase::Cancelled, &format!("ended by {who}"));
            Ok(())
        })
        .await?;
        Ok(Reply::Done(format!("{id} has ended")))
    }
    pub async fn rollout(
        &self,
        who: &str,
        namespace: &str,
        label: &str,
        order: RolloutOrder,
        reason: &str,
    ) -> Result<Reply, Fault> {
        self.change(who, |v, tx| {
            let o = self.find(v, namespace, label)?;
            let no = |text: &str| Err(Fault::new("NotNow", format!("{label}: {text}")));
            let Some(mut r) = v.row::<RolloutRow>(o.id.as_str()) else { return no("has no rollout yet") };
            match order {
                RolloutOrder::Back if r.run.is_none() && r.previous.is_none() => {
                    return no("there is no version before this one");
                }
                RolloutOrder::Skip if r.run.is_none() => return no("no rollout is running"),
                RolloutOrder::Skip | RolloutOrder::Back
                    if r.run.as_ref().is_some_and(|x| x.stage == Stage::Back) =>
                {
                    return no("it goes back already. `kermanich rollout retry` tries the new version again");
                }
                RolloutOrder::Retry if r.rejected.is_empty() && r.untested.is_none() => {
                    return no("no version was rejected");
                }
                _ => {}
            }
            r.order = Some((order, who.into()));
            let d = [("order", format!("{order:?}").into()), ("why", reason.into())];
            tx.audit(Some(&o), "a person decides about the rollout", Value::map(d));
            tx.put(r);
            Ok(())
        })
        .await?;
        Ok(Reply::Done(format!("{label} will do that now")))
    }
}

fn covers_all(a: &Approver) -> bool {
    a.namespaces.iter().any(|n| n == "/")
}
fn nobody_may() -> Fault {
    Fault::new("NoApprover", "nobody may approve a loss yet")
        .fix("as root on the machine of the core: kermanich approver add <name> <key.pub>")
}
/// A name for a new operation that nobody else has.
fn new_id(tx: &Tx, object: &Id, what: &str) -> String {
    format!("op-{}", &Value::text(format!("{object}/{what}/{}/{}", tx.now, tx.number())).digest()[..8])
}
pub fn row(tx: &Tx, id: String, o: &Object, step: &str, kind: OpKind, asked: Asked) -> OpRow {
    OpRow {
        rev: 0,
        id,
        object: o.id.clone(),
        label: o.label(),
        step: step.into(),
        plan: String::new(),
        loses: vec![],
        reason: asked.reason.clone(),
        kind,
        created: tx.now,
        operation: false,
        asked,
        input: Value::Null,
        phase: Phase::Planned,
        ended: 0,
        result: String::new(),
        lost: vec![],
        signed_by: vec![],
        used: false,
    }
}
fn about_approvers(tx: &mut Tx, step: &str, name: &str, what: &str, input: Value, who: &str) -> String {
    let asked = Asked { by: who.into(), from: AskedFrom::Person, reason: String::new() };
    let id = about_nobody(tx, step, ("Approver", name), what, input, asked);
    tx.audit(None, step, Value::map([("name", name.into()), ("operation", id.as_str().into())]));
    id
}
/// An operation about something that is no object, and that waits for a signature. What is signed names it
/// and says what happens to it.
pub(crate) fn about_nobody(
    tx: &mut Tx,
    step: &str,
    (kind, name): (&str, &str),
    what: &str,
    input: Value,
    asked: Asked,
) -> String {
    let id = new_id(tx, &nobody(), step);
    let l = Lost {
        object: nobody(),
        namespace: "/".into(),
        kind: kind.into(),
        name: name.into(),
        what: what.into(),
    };
    tx.put(OpRow {
        rev: 0,
        id: id.clone(),
        object: nobody(),
        label: format!("{kind}/{name}"),
        step: step.into(),
        plan: input.digest(),
        loses: vec![format!("{name} {what}")],
        reason: String::new(),
        kind: OpKind::Permit { at: None },
        created: tx.now,
        operation: true,
        asked,
        input,
        phase: Phase::Planned,
        ended: 0,
        result: String::new(),
        lost: vec![l],
        signed_by: vec![],
        used: false,
    });
    id
}

/// Puts an operation into the queue of its object. `true`: it waits for a signature.
pub fn ask(
    v: &View,
    tx: &mut Tx,
    o: &Object,
    operation: &str,
    asked: Asked,
) -> Result<(String, bool), Fault> {
    ask_with_id(v, tx, o, operation, asked, None)
}
/// With an ID, it is an operation of its own even if the same is in the queue already.
pub fn ask_with_id(
    v: &View,
    tx: &mut Tx,
    o: &Object,
    operation: &str,
    asked: Asked,
    id: Option<String>,
) -> Result<(String, bool), Fault> {
    let label = o.label();
    let all = kermanich_types::get(&o.kind).map(|d| &d.operations).into_iter().flatten();
    let all: BTreeMap<&str, &Loss> =
        all.filter(|(_, x)| x.since <= BUILD).map(|(k, x)| (k.as_str(), &x.loss)).collect();
    let Some(loss) = all.get(operation) else {
        let valid = all.into_keys().collect::<Vec<_>>().join(", ");
        let valid = if valid.is_empty() { "there are none".into() } else { format!("valid are {valid}") };
        let text = format!("{} has no operation `{operation}`: {valid}", o.kind);
        return Err(Fault::new("UnknownOperation", text));
    };
    if crate::words::operation(v, &o.kind, operation) {
        crate::words::ready(v, FORMAT, &format!("the operation `{operation}` of {}", o.kind))?;
    }
    if o.kind == "Volume" && operation == "snapshot" && crate::builtin::volume::shared(&o.spec).is_some() {
        let text = format!("{label} is a folder on a server that is not ours. Make the snapshot there");
        return Err(Fault::new("NotSupported", text));
    }
    // `destroy` of our own kinds shortens a delete that was already ordered.
    let deletes = operation == "destroy" && matches!(o.kind.as_str(), "Volume" | "Secret");
    if o.state != if deletes { State::Retiring } else { State::Wanted } {
        let is = match o.state {
            State::Wanted => "not being deleted",
            State::Detached => "detached",
            _ => "being deleted",
        };
        let f = Fault::new("NotNow", format!("{label} is {is}"));
        return Err(if deletes { f.fix("take it out of its files first") } else { f });
    }
    let open = v.operations(&o.id);
    let same = |x: &&OpRow| x.operation && x.step == operation && x.phase != Phase::Running;
    if let Some(same) = open.iter().find(same).filter(|_| id.is_none()) {
        return Ok((same.id.clone(), matches!(same.kind, OpKind::Permit { at: None })));
    }
    tx.expect_object(o);
    // In the order in which they were asked for, also within one millisecond.
    let after = open.iter().map(|x| x.created + 1).max().unwrap_or(0);
    let w = v.work(&o.id);
    let effect = if loss.is_loss() { Effect::Delete } else { Effect::Change };
    let (kind, reason) = match ask_gate(v, &[], None, o, &w, operation, effect, loss, tx.now) {
        Verdict::Never(why) => return Err(Fault::new("Refused", why)),
        Verdict::Go(_) => (OpKind::Plain, asked.reason.clone()),
        Verdict::NeedsPerson(reason) => (OpKind::Permit { at: None }, reason),
    };
    let waits = matches!(kind, OpKind::Permit { .. });
    let id = id.unwrap_or_else(|| new_id(tx, &o.id, operation));
    tx.audit(
        Some(o),
        &format!("`{operation}` was asked for"),
        Value::map([("operation", id.as_str().into())]),
    );
    tx.put(OpRow {
        plan: w.plan,
        loses: loses(loss, o),
        lost: lost(loss, o),
        reason,
        operation: true,
        created: tx.now.max(after),
        ..row(tx, id.clone(), o, operation, kind, asked)
    });
    Ok((id, waits))
}

/// What is lost, with the place where it is now.
fn lost_now(v: &View, op: &OpRow) -> Vec<Lost> {
    places_now(v, &op.lost)
}
fn places_now(v: &View, lost: &[Lost]) -> Vec<Lost> {
    let place = |l: &Lost| v.object(&l.object).map_or_else(|| l.namespace.clone(), |o| v.path(&o.namespace));
    lost.iter().map(|l| Lost { namespace: place(l), ..l.clone() }).collect()
}
fn identity(v: &View) -> Result<String, Fault> {
    v.identity().ok_or_else(|| Fault::new("NotYet", "this installation has no identity yet"))
}
fn content(v: &View, op: &OpRow, from: u64, to: u64) -> Result<Content, Fault> {
    Ok(Content {
        installation: identity(v)?,
        operation: op.id.clone(),
        plan_hash: op.plan.clone(),
        lost: lost_now(v, op),
        not_before: from,
        not_after: to,
    })
}

/// A core from before drops `Work.signed` and `Work.since` when it writes the row. Then half of the plan would ask again,
/// and a signature from before a restore could count once more.
fn ready_for_plans(v: &View) -> Result<(), Fault> {
    crate::words::ready(v, 4, "one signature for a whole plan")
}
/// How the approval of a whole plan is called, before the hash.
pub const PLAN: &str = "plan-";
/// So much of the hash has to be typed.
const SHORTEST: usize = 8;
/// One object that goes with a plan, and what its question is or will be.
struct Going {
    o: Object,
    step: String,
    lost: Vec<Lost>,
    op: Option<OpRow>,
}
/// When the last of them was ordered or asked about. What was signed before that was signed for something else.
fn last_asked(v: &View, all: &[Going]) -> u64 {
    let when = |g: &Going| v.work(&g.o.id).since.max(g.op.as_ref().map_or(0, |op| op.created));
    all.iter().map(when).max().unwrap_or(0)
}
fn waiting(v: &View, plan: &str) -> Vec<Object> {
    let works = v.rows::<Work>("").into_iter();
    let mine = works.filter(|w| w.waits.as_ref().is_some_and(|l| l.plan == plan));
    mine.filter_map(|w| v.object(&w.object)).collect()
}
/// Parts of what has begun, such as the disks of a `StatefulService`. Their class orders their delete only when their
/// turn comes, so nobody could be asked about them before.
fn parts_that_ask(v: &View) -> Vec<(Object, OpRow)> {
    let open = |op: &OpRow| !op.operation && op.kind == OpKind::Permit { at: None };
    let all = v.rows::<OpRow>("").into_iter().filter(open);
    let with = all.filter_map(|op| Some((v.object(&op.object)?, op)));
    with.filter(|(o, op)| o.state == State::Retiring && v.work(&o.id).plan == op.plan).collect()
}
/// The plans whose deletes wait, and for how many objects.
pub fn plans_that_wait(v: &View) -> BTreeMap<String, usize> {
    let mut all = BTreeMap::new();
    let orders = v.rows::<Work>("").into_iter().filter_map(|w| w.waits).map(|l| l.plan);
    for plan in orders.chain(parts_that_ask(v).into_iter().map(|p| p.1.plan)) {
        *all.entry(plan).or_default() += 1;
    }
    all
}
fn whole_plan(v: &View, typed: &str) -> Result<String, Fault> {
    if typed.len() < SHORTEST {
        let text = format!("write at least {SHORTEST} characters of the plan");
        return Err(Fault::new("NotFound", text).fix("`kermanich status` shows it"));
    }
    let mut all = plans_that_wait(v).into_keys().filter(|p| p.starts_with(typed));
    match (all.next(), all.next()) {
        (Some(p), None) => Ok(p),
        (None, _) => Err(Fault::new("NotFound", format!("nothing waits with a plan {typed}"))
            .fix("`kermanich status` shows what waits")),
        _ => {
            Err(Fault::new("NotFound", format!("more than one plan begins with {typed}"))
                .fix("write more of it"))
        }
    }
}
/// The namespace that holds everything that goes with it. Whoever may see that may see what would be signed.
pub fn place_of_plan(v: &View, typed: &str) -> String {
    let Ok(plan) = whole_plan(v, typed) else { return "/".into() };
    let parts = parts_that_ask(v).into_iter().filter(|p| p.1.plan == plan).map(|p| p.0);
    let mut all = waiting(v, &plan).into_iter().chain(parts).map(|o| v.path(&o.namespace));
    let Some(mut place) = all.next() else { return "/".into() };
    for path in all {
        while !covers(&place, &path) {
            place.truncate(place.rfind('/').unwrap_or(0));
            if place.is_empty() {
                return "/".into();
            }
        }
    }
    place
}
/// Its name stands for the steps, too: another first step of one object is another approval.
fn content_of_plan(v: &View, plan: &str, all: &[Going], from: u64, to: u64) -> Result<Content, Fault> {
    let steps = all.iter().map(|g| op_id(&g.o.id, &g.step, plan).into()).collect();
    Ok(Content {
        installation: identity(v)?,
        operation: format!("{PLAN}{}", &Value::List(steps).digest()[..16]),
        plan_hash: plan.into(),
        lost: all.iter().flat_map(|g| places_now(v, &g.lost)).collect(),
        not_before: from,
        not_after: to,
    })
}
/// One signature for everything that waits with a plan. Whoever was asked already gets the permit now. The others keep
/// it beside their order, and it counts only if their question turns out to be the one that was signed.
fn approve_all(v: &View, tx: &mut Tx, bytes: &[u8], signature: &str, all: &[Going]) -> Result<String, Fault> {
    let no = |text: &str| Err(Fault::new("NotApproved", text));
    let s = signer(v, bytes, signature)?;
    let c = &s.content;
    let is = content_of_plan(v, &c.plan_hash, all, c.not_before, c.not_after)?;
    if all.is_empty() {
        return no("nothing waits with this plan any more, so nothing was done");
    }
    if *c != is {
        return no(
            "what waits with this plan, or what is lost, is not the same any more: look at it and sign again",
        );
    }
    let asked = last_asked(v, all);
    in_time(c, asked, tx.now)?;
    all.iter().try_for_each(|g| s.may(v, Some(&g.o)))?;
    tx.put(UsedRow {
        rev: 0,
        key: s.used.clone(),
        at: tx.now,
        operation: c.operation.clone(),
        by: s.by.name.clone(),
    });
    let by = format!("{}{}", s.by.name, s.how);
    for g in all {
        tx.expect_object(&g.o);
        let work = v.work(&g.o.id);
        let signed = Signed {
            plan: c.plan_hash.clone(),
            step: g.step.clone(),
            lost: g.lost.clone(),
            at: tx.now,
            by: by.clone(),
            key: s.by.key.clone(),
        };
        // A part was asked already, and its next step asks for itself.
        if work.waits.is_some() {
            tx.put(Work { signed: Some(signed), ..work });
        }
        let what = [
            ("operation", c.operation.as_str().into()),
            ("by", s.by.name.as_str().into()),
            ("plan", c.plan_hash.as_str().into()),
        ];
        tx.audit(Some(&g.o), &format!("approved with its whole plan{}", s.how), Value::map(what));
        if let Some(op) = g.op.clone().filter(|op| op.kind == OpKind::Permit { at: None }) {
            tx.put(OpRow { kind: OpKind::Permit { at: Some(tx.now) }, signed_by: vec![by.clone()], ..op });
        }
    }
    let n = all.len();
    Ok(format!(
        "{n} deletes are approved. Each begins when nobody needs the object any more, within 24 hours. One that would \
         lose anything else asks again, and parts such as disks ask when it is their turn"
    ))
}

/// Whose signature it is, and what they signed.
struct Signer {
    content: Content,
    by: Approver,
    how: &'static str,
    /// The key of the row that says that this signature was used.
    used: String,
}
fn signer(v: &View, bytes: &[u8], signature: &str) -> Result<Signer, Fault> {
    let no = |text: String| Err(Fault::new("NotApproved", text));
    let c = match Content::decode(bytes) {
        Ok(c) => c,
        Err(e) => return no(e),
    };
    let key = match kermanich_sign::verify(bytes, NAMESPACE, signature) {
        Ok(k) => k,
        Err(e) => return no(e),
    };
    let Some(by) = v.rows::<ApproverRow>("").into_iter().map(|r| r.approver).find(|a| a.key == key.line())
    else {
        return no(format!("the key {} belongs to no approver", key.fingerprint()));
    };
    if by.hardware && !key.is_hardware() {
        return no(format!("{} has to sign with a security key", by.name));
    }
    let used = Value::Bytes(bytes.to_vec()).digest() + &key.fingerprint();
    if v.row::<UsedRow>(&used).is_some() {
        return no("this signature was used already".into());
    }
    if v.identity().as_ref() != Some(&c.installation) {
        return no("this was signed for another installation".into());
    }
    let how = if key.is_hardware() { "" } else { " (with a software key)" };
    Ok(Signer { content: c, by, how, used })
}
impl Signer {
    /// In the place of this object, and where it was before.
    fn may(&self, v: &View, o: Option<&Object>) -> Result<(), Fault> {
        let path = o.map_or_else(|| "/".into(), |o| v.path(&o.namespace));
        let before = o.and_then(|o| v.namespace(&o.namespace)).map(|n| n.formerly).unwrap_or_default();
        for path in [path].iter().chain(&before) {
            if !self.by.namespaces.iter().any(|n| covers(n, path)) {
                let was = if before.contains(path) { ", where this was before" } else { "" };
                let text = format!("{} may not approve in {path}{was}", self.by.name);
                return Err(Fault::new("NotApproved", text));
            }
        }
        Ok(())
    }
}
fn in_time(c: &Content, created: u64, now: u64) -> Result<(), Fault> {
    // Made before the question was asked, or for longer than one may look ahead.
    if c.not_before < created || c.not_after < c.not_before || c.not_after - c.not_before > LONGEST_MS {
        return Err(Fault::new("NotApproved", "the time in it is not possible"));
    }
    if now < c.not_before || now > c.not_after {
        return Err(Fault::new("NotApproved", "it is not valid now: sign again"));
    }
    Ok(())
}
/// Every field is compared with the operation as it is now. What was signed is the only input.
pub fn approve(v: &View, tx: &mut Tx, bytes: &[u8], signature: &str) -> Result<String, Fault> {
    let no = |text: String| Err(Fault::new("NotApproved", text));
    let s = signer(v, bytes, signature)?;
    let (c, by, how) = (&s.content, &s.by, s.how);
    let Some(mut op) = v.row::<OpRow>(&c.operation) else {
        return no(format!("there is no operation {} any more, so nothing was done", c.operation));
    };
    if !matches!(op.kind, OpKind::Permit { at: None }) {
        return no(format!("{} does not wait for a signature", op.id));
    }
    let o = v.object(&op.object);
    let is_current = op.object == nobody()
        || op.plan.starts_with("stray ")
        || o.as_ref().is_some_and(|o| {
            let w = v.work(&o.id);
            w.plan == op.plan || leave::is_open(&op, &w)
        });
    if c.plan_hash != op.plan || !is_current {
        return no("the plan has changed since this was signed".into());
    }
    if c.lost != lost_now(v, &op) {
        return no("what is lost is not the same any more".into());
    }
    in_time(c, op.created, tx.now)?;
    s.may(v, o.as_ref())?;

    // The permit and what it is for belong together: if the object changes at this moment, this is looked at again.
    if let Some(o) = &o {
        tx.expect_object(o);
        if !leave::is_asked(v, o, &op) {
            let text = format!(
                "nothing was done: `{}` of {} is not needed any more. If that changes, you are asked again",
                op.step, op.label
            );
            tx.audit(Some(o), "a permit came too late", Value::map([("by", by.name.as_str().into())]));
            tx.drop_row(op);
            return Ok(text);
        }
    }
    tx.put(UsedRow {
        rev: 0,
        key: s.used.clone(),
        at: tx.now,
        operation: op.id.clone(),
        by: by.name.clone(),
    });
    op.signed_by.push(format!("{}{how}", by.name));
    let what = [
        ("operation", op.id.as_str().into()),
        ("by", by.name.as_str().into()),
        ("plan", op.plan.as_str().into()),
    ];
    tx.audit(o.as_ref(), &format!("approved{how}"), Value::map(what));
    if op.object == nobody() && op.step == crate::power::STEP {
        return crate::power::signed(v, tx, op, &by.name);
    }
    if op.object == nobody() {
        return about_approvers_signed(v, tx, op, &by.name);
    }
    op.kind = OpKind::Permit { at: Some(tx.now) };
    let text = format!("the step `{}` of {} is approved for one hour", op.step, op.label);
    tx.put(op);
    Ok(text)
}
fn covers(n: &str, path: &str) -> bool {
    n == "/" || n == path || path.strip_prefix(n).is_some_and(|r| r.starts_with('/'))
}
fn about_approvers_signed(v: &View, tx: &mut Tx, op: OpRow, by: &str) -> Result<String, Fault> {
    let all = v.rows::<ApproverRow>("");
    let name = |s: &String| s.split(' ').next().unwrap_or_default().to_owned();
    if op.signed_by.iter().filter(|s| name(s) == by).count() > 1 {
        return Err(Fault::new("NotApproved", format!("{by} has signed this already")));
    }
    // Taking one away that may approve everything needs as many as adding one. Otherwise a single
    // person removes the others first, and then adds whom they like.
    let who = op.input.as_text().unwrap_or_default();
    let small =
        op.step != "add-approver" && all.iter().any(|x| x.approver.name == who && !covers_all(&x.approver));
    let need = if small { 1 } else { all.iter().filter(|x| covers_all(&x.approver)).count().min(2) };
    if op.signed_by.len() < need {
        let left = need - op.signed_by.len();
        let text = format!("{left} more signature is needed: kermanich approve {}", op.id);
        tx.put(op);
        return Ok(text);
    }
    if op.step == "add-approver" {
        let a: Approver = op.input.parse().map_err(|e| Fault::new("Bug", format!("{e}")))?;
        if all.iter().any(|x| x.approver.name == a.name || x.approver.key == a.key) {
            return Err(Fault::new("Exists", "there is an approver with this name or key already"));
        }
        tx.put(ApproverRow { rev: 0, approver: a });
    } else {
        let who = op.input.as_text().unwrap_or_default();
        let gone = all.iter().find(|x| x.approver.name == who);
        if !all.iter().any(|x| x.approver.name != who && covers_all(&x.approver)) {
            return Err(Fault::new("LastOne", "nobody could approve anything afterwards"));
        }
        gone.into_iter().for_each(|g| tx.drop_row(g.clone()));
        // Two removals at the same time must not remove the last two.
        all.into_iter().for_each(|mut x| tx.expect(&mut x));
    }
    let text = format!("`{}` for {} is done", op.step, op.label);
    finish(tx, op, Phase::Done, "");
    Ok(text)
}

/// Ends claims whose time is over and forgets old operations. `None`: nothing to do.
pub fn tidy(v: &View, tx: &mut Tx) {
    for op in v.rows::<OpRow>("") {
        if matches!(op.kind, OpKind::Claim { until, .. } if until <= tx.now) {
            finish(tx, op, Phase::Done, "its time was over");
        }
    }
    let done = v.rows::<DoneRow>("");
    let many = done.len().saturating_sub(KEPT);
    done.into_iter().take(many).for_each(|d| tx.drop_row(d));
}
