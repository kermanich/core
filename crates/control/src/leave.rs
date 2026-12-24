//! A delete that somebody has to permit first.
//!
//! **An object whose delete waits for a permit works as if nobody had ordered it.** Its state stays `Wanted`, and only
//! its private row knows of the order. So no controller, engine or agent has to think of it, also none that somebody
//! writes later. It becomes `Retiring` in the write that finds the permit. `spec1.md`, section "Deletes that wait".
use crate::{
    builtin::aws::group,
    db::{Intent, Leave, OpKind, OpRow, Tx, View, Work},
    driver::{ask, covers_now, drop_stale, order_delete},
    routes,
};
use kermanich_model::{Condition, Id, Loss, Object, State, Value};
use std::collections::BTreeSet;

/// The step for a list of an `Entry` that takes many Routes out.
pub const ALLOW: &str = "allow";
fn is_about(op: &OpRow, w: Option<&Leave>) -> bool {
    !op.operation && matches!(op.kind, OpKind::Permit { .. }) && w.is_some_and(|w| w.plan == op.plan)
}
/// About an order that has not begun. The questions of an older plan end with that plan, and this one does not.
pub fn is_open(op: &OpRow, w: &Work) -> bool {
    is_delete(op, w) || is_list(op, w)
}
/// Does anybody still want what this question is about? A permit for something else must not lie around until the same
/// step comes for another reason. An object that stays says itself what it waits for.
pub fn is_asked(v: &View, o: &Object, op: &OpRow) -> bool {
    let says = |c: &Condition| c.reason == "NeedsPerson" && c.fix.ends_with(&op.id);
    op.operation
        || op.plan.starts_with("stray ")
        || o.state != State::Wanted
        || is_open(op, &v.work(&o.id))
        || o.condition("Ready").is_some_and(says)
}
pub fn is_delete(op: &OpRow, w: &Work) -> bool {
    op.step != ALLOW && is_about(op, w.waits.as_ref())
}
pub fn is_list(op: &OpRow, w: &Work) -> bool {
    op.step == ALLOW && is_about(op, w.list.as_ref())
}
/// The question that a person has to answer. `None`: nothing waits, or it only goes together with others.
pub fn question(v: &View, id: &Id) -> Option<OpRow> {
    let w = v.work(id);
    w.waits.as_ref()?;
    v.operations(id).into_iter().find(|op| is_delete(op, &w))
}
pub fn asks(v: &View, id: &Id) -> bool {
    question(v, id).is_some()
}
pub fn waits_for_others(v: &View, id: &Id) -> bool {
    v.work(id).waits.is_some() && question(v, id).is_none_or(|op| op.kind != OpKind::Permit { at: None })
}
/// Kinds that others need only if they name them. Everything else, such as a `NetworkPolicy`, an `Entry`, a `NodeGroup`
/// or a kind that nobody has thought of here, may be needed without a word, so it goes last.
const NAMED: [&str; 10] = [
    "Service",
    "StatefulService",
    "NodeService",
    "Job",
    "Route",
    "Secret",
    "Config",
    "Volume",
    "Postgres",
    "Bucket",
];
fn is_named(o: &Object) -> bool {
    NAMED.contains(&o.kind.as_str())
}
/// For a plan: does somebody need it who stays for now?
pub fn is_needed(v: &View, o: &Object, stays: &BTreeSet<Id>) -> bool {
    let waits = |x: &Object| stays.contains(&x.id) || v.work(&x.id).waits.is_some();
    v.users(o).iter().any(waits) || !is_named(o) && siblings(v, o).iter().any(waits)
}
fn siblings(v: &View, o: &Object) -> Vec<Object> {
    let all = o.origin.target.as_ref().map(|t| v.of_target(t)).unwrap_or_default();
    all.into_iter().filter(|x| x.id != o.id).collect()
}
/// May it go now, as far as others are concerned? Those that name it go first. One that may be needed without a word
/// stays until nobody is left who goes on, and that is whoever still waits for a signature or is still running.
fn is_free(v: &View, o: &Object) -> bool {
    let waits = |x: &Object| v.work(&x.id).waits.is_some();
    let has_users = |x: &Object| v.users(x).iter().any(|u| waits(u) || u.state == State::Wanted);
    if has_users(o) {
        return false;
    }
    let goes_on = |x: &Object| match question(v, &x.id) {
        Some(op) => op.kind == OpKind::Permit { at: None },
        // It will be asked about, or go, as soon as somebody looks. With users it is their turn.
        None if waits(x) => is_named(x) && !has_users(x),
        None => crate::builtin::is_workload(&x.kind) && x.state == State::Retiring,
    };
    is_named(o) || !siblings(v, o).iter().any(goes_on)
}

/// Releases before this one let every delete begin at once and then asked, so the store may have objects on their way out
/// that nobody has permitted. These, and what the same plan ordered with them, go on as if nobody had ordered it. What
/// is missing of them comes back as after any other change: a class makes its parts again.
pub fn from_before(v: &View, o: &Object) -> Vec<Object> {
    let plan = v.work(&o.id).plan;
    let went = |x: &Object| {
        let w = v.work(&x.id);
        x.state == State::Retiring && x.owner.is_none() && !w.begun && w.plan == plan
    };
    if !went(o) {
        return vec![];
    }
    let mut all: Vec<Object> = siblings(v, o).into_iter().filter(went).chain([o.clone()]).collect();
    let is = |x: &Object, f: fn(&OpKind) -> bool| {
        let about = |op: &OpRow| !op.operation && op.plan == plan && f(&op.kind);
        parts(v, x).iter().any(|p| v.operations(&p.id).iter().any(about))
    };
    // Somebody has permitted it, or the thing itself is gone already.
    all.retain(|x| {
        !is(x, |k| matches!(k, OpKind::Permit { at: Some(_) })) && v.work(&x.id).removed.is_none()
    });
    if all.iter().any(|x| is(x, |k| matches!(k, OpKind::Permit { at: None }))) { all } else { vec![] }
}
/// The object and everything that it consists of.
fn parts(v: &View, o: &Object) -> Vec<Object> {
    let mut all = vec![o.clone()];
    let mut i = 0;
    while i < all.len() {
        let more = v.children(&all[i].id).into_iter().filter(|c| !all.iter().any(|x| x.id == c.id));
        let more: Vec<Object> = more.collect();
        all.extend(more);
        i += 1;
    }
    all
}
/// The object is wanted again, so its parts are as well, if nothing of their delete has happened yet. That does not depend
/// on whether its class names them again: one that only waits for a part to go would leave a question behind, and a permit
/// for it would delete a part of something that is wanted. The class can order such a delete anew with its next step.
/// What is on its way already, or lies in the trash, is a matter for the class.
pub fn parts_back(tx: &mut Tx, v: &View, o: &Object) {
    for p in parts(v, o).iter().skip(1).filter(|p| p.state == State::Retiring) {
        let mut w = v.work(&p.id);
        let away = matches!(p.status.get("state").and_then(Value::as_text), Some("Trashed" | "Kept"));
        let begun = !w.done.is_empty() || w.removed.is_some() || v.row::<Intent>(p.id.as_str()).is_some();
        // A machine that has left the list joins no second time.
        let left = p.kind == group::INSTANCE && !group::can_stay(v, p);
        if away || begun || left {
            continue;
        }
        let back = Object { state: State::Wanted, ..p.clone() };
        tx.save(Some(p), &back);
        w.restart(&w.plan.clone(), false);
        tx.put(w);
        drop_stale(tx, v, &p.id);
        tx.forget_delete(p);
        tx.audit(Some(&back), "its delete was taken back", Value::map([("with", o.label().into())]));
    }
}
/// One of them. If only a part of it was asked about, the question is about the whole from now on.
pub fn turn_back(tx: &mut Tx, v: &View, o: &Object) {
    tx.save(Some(o), &Object { state: State::Wanted, ..o.clone() });
    let mut w = v.work(&o.id);
    let order = Leave { plan: w.plan.clone(), surprise: w.surprise };
    w.restart(&order.plan, order.surprise);
    w.waits = Some(order.clone());
    w.over = "an older release began this delete, and nobody has permitted it".into();
    w.since = tx.now;
    tx.count_delete(v, o);
    let asked = v.operations(&o.id).iter().any(|op| is_delete(op, &w));
    let ends: Vec<OpRow> = parts(v, o).iter().skip(1).flat_map(|p| v.operations(&p.id)).collect();
    let ends = ends.into_iter().filter(|op| op.plan == order.plan && op.kind == OpKind::Permit { at: None });
    let ends: Vec<OpRow> = ends.collect();
    if !asked && !ends.is_empty() {
        ask(tx, v, o, &order, "remove", &Loss::Nothing, &w.over);
    }
    ends.into_iter().for_each(|op| tx.drop_row(op));
    parts_back(tx, v, o);
    tx.put(w);
    tx.audit(Some(o), "goes on until its delete is permitted", Value::Null);
}

/// Writes the order down. `why`: the step that needs a permit, what it loses, and the reason. `None`: it goes together
/// with those that need it, or the question comes when the first step is known. `over`: see `Work::over`.
pub fn wait(tx: &mut Tx, v: &View, o: &Object, order: Leave, why: Option<(&str, &Loss, &str)>, over: &str) {
    let mut w = v.work(&o.id);
    w.waits = Some(order.clone());
    w.over = over.into();
    w.signed = None;
    w.since = tx.now;
    tx.put(w);
    tx.count_delete(v, o);
    if let Some((step, loss, why)) = why {
        ask(tx, v, o, &order, step, loss, why);
    }
}
/// It is wanted again, or somebody says no. Nothing has happened, so nothing has to be put right.
pub fn take_back(tx: &mut Tx, v: &View, o: &Object) -> bool {
    let mut w = v.work(&o.id);
    if w.waits.is_none() {
        return false;
    }
    forget(tx, v, o);
    w.waits = None;
    w.over.clear();
    w.signed = None;
    w.since = 0;
    tx.put(w);
    true
}
/// After a restore. Whoever signed for a whole plan may have taken it back after the backup was made, and a signature
/// from after the backup was used already. Nobody here knows of either, so only a new one counts.
pub fn sign_again(v: &View, tx: &mut Tx) {
    for mut w in v.rows::<Work>("").into_iter().filter(|w| w.waits.is_some() || w.signed.is_some()) {
        w.signed = None;
        w.since = tx.now;
        tx.put(w);
    }
}
/// It stays, because somebody says so. What it names stays as well, and what it may need without naming it. Only what
/// was asked about for itself, and is not named, keeps its own question.
pub fn stay(tx: &mut Tx, v: &View, o: &Object) -> bool {
    let mut stays = BTreeSet::from([o.id.clone()]);
    let others = siblings(v, o);
    loop {
        let more = others.iter().filter(|x| !stays.contains(&x.id) && v.work(&x.id).waits.is_some());
        let more: Vec<&Object> = more
            .filter(|x| v.users(x).iter().any(|u| stays.contains(&u.id)) || !is_named(x) && !asks(v, &x.id))
            .collect();
        if more.is_empty() {
            break;
        }
        for x in more {
            take_back(tx, v, x);
            stays.insert(x.id.clone());
        }
    }
    take_back(tx, v, o)
}
/// The questions, and that it counted as a delete. The caller writes the row.
pub fn forget(tx: &mut Tx, v: &View, o: &Object) {
    let w = v.work(&o.id);
    v.operations(&o.id).into_iter().filter(|op| is_delete(op, &w)).for_each(|op| tx.drop_row(op));
    tx.forget_delete(o);
}

/// What to do now with an order that waits.
pub enum Now {
    /// Nothing. The object goes on.
    Stay,
    Begin,
    /// A permit was given and has run out.
    AskAgain(Box<OpRow>),
    /// Nobody was asked yet, and nobody else needs it any more. So the gate decides.
    Decide,
}
pub fn now(v: &View, o: &Object, at: u64) -> Now {
    if !is_free(v, o) {
        return Now::Stay;
    }
    match question(v, &o.id) {
        None => Now::Decide,
        Some(op) => match op.kind {
            OpKind::Permit { at: Some(t) } if covers_now(t, at) => Now::Begin,
            OpKind::Permit { at: Some(_) } => Now::AskAgain(Box::new(op)),
            _ => Now::Stay,
        },
    }
}
pub fn begin(tx: &mut Tx, v: &View, o: &Object, order: &Leave) {
    order_delete(tx, v, o, &order.plan, order.surprise);
}

/// A plan wrote an `Entry`. Its list counts from now on, or it waits for a permit: then the driver asks. `w`: the row
/// that the caller writes.
pub fn list(tx: &mut Tx, v: &View, old: Option<&Object>, new: &Object, w: &mut Work, plan: &str) {
    if new.kind != "Entry" {
        return;
    }
    let l = routes::allowed(new);
    let waits = l != routes::in_force(new);
    if waits && w.list.is_some() && old.is_some_and(|o| routes::allowed(o) == l) {
        return;
    }
    end_list(tx, v, new, w);
    match waits {
        true => w.list = Some(Leave { plan: plan.into(), surprise: false }),
        false => routes::taken_out(v, new).iter().for_each(|r| tx.count_delete(v, r)),
    }
}
/// It is in force, or somebody says no. The caller writes the row.
pub fn end_list(tx: &mut Tx, v: &View, o: &Object, w: &mut Work) {
    v.operations(&o.id).into_iter().filter(|op| is_list(op, w)).for_each(|op| tx.drop_row(op));
    w.list = None;
}
