//! `Volume`: one local disk. A delete first moves it aside, and only much later destroys it.
use super::{Context, Controller, call, change, next, one_role, refused, retiring, set, wait, write};
use crate::db::{View, VolumeRow};
use crate::{
    compile::size,
    limits::{self, Amounts},
    loads::{Need, Spread, Survives},
    nodes::MachineRow,
};
use kermanich_model::{Id, Loss, Object, Value, units};
use kermanich_proto::{
    BoxFuture,
    cluster::Counted,
    engine::{Effect, Next, Outcome, Perform, Reading, Step, Subject},
    node::{VolumeIs, VolumeWant},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub struct Volumes;

#[derive(Debug, Serialize, Deserialize)]
pub struct Seen {
    /// Bytes that were ordered last.
    bytes: u64,
    want: String,
    /// What the node said about the last order.
    state: Option<String>,
    text: String,
    node: String,
    trashed_at: u64,
    /// A person confirmed that the machine with the disk is off. It answers no order any more.
    #[serde(default)]
    dead: bool,
    /// It belongs to a numbered copy, and `replace` of the StatefulService decides about it.
    #[serde(default)]
    numbered: bool,
    /// `false` until the disk has been ordered.
    known: bool,
}
pub fn bytes(o: &Object) -> u64 {
    size_of(&o.spec)
}
/// Of a `Volume`, or of one entry of `volumes`.
pub fn size_of(spec: &Value) -> u64 {
    let text = match spec.get("size") {
        Some(Value::Text(t)) => t.clone(),
        Some(Value::Int(i)) => i.to_string(),
        _ => String::new(),
    };
    units::size(&text).unwrap_or(0)
}
fn filesystem(o: &Object) -> String {
    o.spec.get("filesystem").and_then(Value::as_text).unwrap_or("ext4").into()
}
pub fn keep_for(o: &Object) -> u64 {
    o.spec.get("keepAfterDelete").and_then(Value::as_text).and_then(units::duration).unwrap_or(7 * 86_400_000)
}

impl Controller for Volumes {
    const KIND: &'static str = "Volume";
    type Seen = Seen;
    fn look<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<Seen, Reading>> {
        Box::pin(async move {
            let v = c.db.view();
            let Some(r) = v.row::<VolumeRow>(s.object.id.as_str()) else {
                return Ok(Seen {
                    bytes: 0,
                    want: String::new(),
                    state: None,
                    text: String::new(),
                    node: String::new(),
                    trashed_at: 0,
                    dead: false,
                    numbered: false,
                    known: false,
                });
            };
            // Only an answer to the last order counts.
            let state = r.state.filter(|(order, _)| *order == r.order).map(|(_, s)| format!("{s:?}"));
            let (bytes, want) = match &r.want {
                VolumeWant::Exists { bytes, .. } => (*bytes, "exists"),
                VolumeWant::Trashed => (0, "trashed"),
                VolumeWant::Destroyed => (0, "destroyed"),
            };
            let node = r.node.to_string();
            Ok(Seen {
                bytes,
                want: want.into(),
                state,
                text: r.text,
                node,
                trashed_at: r.trashed_at,
                dead: is_dead(&v, &r.node),
                numbered: v
                    .owners(&s.object)
                    .iter()
                    .filter_map(|i| v.object(i))
                    .any(|o| o.kind == "StatefulService"),
                known: true,
            })
        })
    }
    fn next(&self, s: &Subject, seen: Seen) -> Next {
        let o = &s.object;
        let want = seen.want.as_str();
        let said = seen.state.as_deref();
        let busy = || {
            wait(
                60,
                if seen.text.is_empty() {
                    "the node is working on the disk".into()
                } else {
                    seen.text.clone()
                },
            )
        };
        // Kept, because an operation is told only once. A delete that is taken back forgets it.
        let hurry =
            o.engine_state.get("hurry") == Some(&true.into()) || s.operation.as_deref() == Some("destroy");
        let step = if retiring(s) {
            match (want, said) {
                ("", _) => Step::Gone,
                ("destroyed", Some("Destroyed" | "Missing")) => Step::Gone,
                ("trashed", Some("Missing")) => Step::Gone,
                // If the machine comes back after all, it still has the disk, and nobody orders it away.
                ("destroyed", _) if seen.dead => Step::Gone,
                ("destroyed", _) => busy(),
                ("trashed", it) if it == Some("Trashed") || seen.dead => {
                    let end = seen.trashed_at + keep_for(o);
                    if s.now < end && !hurry {
                        let days = (end - s.now).div_ceil(86_400_000);
                        let why = format!(
                            "the disk is kept for {days} more days: `kermanich undelete {}`",
                            o.label()
                        );
                        wait(((end - s.now) / 1000).min(3600), why)
                    } else {
                        call(
                            "destroy",
                            Effect::Delete,
                            Loss::Named("everything on the disk, for good".into()),
                            Value::Null,
                        )
                    }
                }
                ("trashed", _) => busy(),
                _ => {
                    let undo = o.spec.get("keepAfterDelete").and_then(Value::as_text).unwrap_or("7d");
                    let what = format!("everything on the disk. It can be undone for {undo}");
                    call("trash", Effect::Delete, Loss::Named(what), Value::Null)
                }
            }
        } else {
            match (want, said) {
                ("", _) => call("create", Effect::Create, Loss::Nothing, Value::Null),
                ("trashed" | "destroyed", _) => change("undelete", Value::Null),
                _ if seen.dead && !seen.numbered => Step::Ask {
                    code: "DataMissing".into(),
                    question: format!(
                        "the disk of {} was on a machine that is confirmed dead. Create a new, empty one elsewhere?",
                        o.label()
                    ),
                    answers: vec!["look-again".into(), "create-empty".into()],
                },
                (_, Some("Missing")) => Step::Ask {
                    code: "DataMissing".into(),
                    question: format!(
                        "the disk of {} cannot be found on its node. Create a new, empty one?",
                        o.label()
                    ),
                    answers: vec!["look-again".into(), "create-empty".into()],
                },
                _ if bytes(o) > seen.bytes => change("grow", Value::Null),
                (_, Some("Ready")) => Step::Settled { recheck_seconds: 3600 },
                _ => busy(),
            }
        };
        let answer = s.answers.get("DataMissing").map(String::as_str);
        let step = match (step, answer) {
            (Step::Ask { .. }, Some("create-empty")) => change("create-empty", Value::Null),
            (Step::Ask { .. }, Some(_)) => change("look-again", Value::Null),
            (s, _) => s,
        };
        let ready = matches!(step, Step::Settled { .. });
        let mut n = next(s, step);
        if hurry || o.engine_state != Value::Null {
            set(&mut n.engine_state, "hurry", (hurry && retiring(s)).into());
        }
        if seen.known {
            set(&mut n.status, "node", seen.node.as_str().into());
            set(&mut n.status, "state", said.unwrap_or("Working").into());
        }
        if ready {
            n.connection = Some(one_role(BTreeMap::new()));
        }
        n
    }
    fn act<'a>(&'a self, c: &'a Context, p: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            let o = &p.subject.object;
            let exists = |first| VolumeWant::Exists { bytes: bytes(o), filesystem: filesystem(o), first };
            let step = p.call.step.as_str();
            if step == "create" {
                return write(c, |v, tx| {
                    if v.row::<VolumeRow>(o.id.as_str()).is_some() {
                        return Ok(());
                    }
                    let node = place(c, v, o, tx.now)?;
                    let disk = Amounts::from([(Counted::Disk, bytes(o))]);
                    limits::take(v, tx, &o.namespace, &disk, 1)?;
                    tx.put(VolumeRow {
                        rev: 0,
                        volume: o.id.clone(),
                        node,
                        order: 1,
                        want: exists(true),
                        state: None,
                        text: String::new(),
                        trashed_at: 0,
                        holder: None,
                    });
                    Ok(())
                })
                .await;
            }
            let want = match step {
                "grow" | "undelete" | "look-again" => None,
                "create-empty" => Some(exists(true)),
                "trash" => Some(VolumeWant::Trashed),
                "destroy" => Some(VolumeWant::Destroyed),
                s => return refused("Bug", format!("unknown step {s}")),
            };
            write(c, |v, tx| {
                // `first` stays true until the node has once had the disk.
                let order = want.clone().unwrap_or_else(|| exists(first(v, &o.id)));
                let row = v.row::<VolumeRow>(o.id.as_str());
                let Some(mut r) =
                    row.filter(|r| r.want != order || step == "look-again" || is_dead(v, &r.node))
                else {
                    return Ok(());
                };
                if matches!(order, VolumeWant::Trashed | VolumeWant::Destroyed)
                    && let Some(h) = r.holder.as_ref().and_then(|h| v.copy(h)).filter(|h| !h.is_over())
                {
                    return Err(refused(
                        "VolumeInUse",
                        format!("the copy {} still writes to it", h.id.short()),
                    ));
                }
                if let (VolumeWant::Exists { bytes: new, .. }, VolumeWant::Exists { bytes: old, .. }) =
                    (&order, &r.want)
                    && new > old
                    && c.nodes.without_room(new - old, |n| coming(v, n)).contains(&r.node)
                {
                    let text = "the disk of its node has no room for a larger volume";
                    return Err(refused("NoRoom", text));
                }
                if let (VolumeWant::Exists { bytes: new, .. }, VolumeWant::Exists { bytes: old, .. }) =
                    (&order, &r.want)
                    && new > old
                {
                    let more = Amounts::from([(Counted::Disk, new - old)]);
                    limits::take(v, tx, &o.namespace, &more, 1)?;
                }
                // Its machine is gone for good, and a person said that an empty one may take its place.
                if step == "create-empty" && is_dead(v, &r.node) {
                    (r.node, r.state, r.holder) = (place(c, v, o, tx.now)?, None, None);
                }
                r.order += 1;
                if order == VolumeWant::Trashed {
                    r.trashed_at = tx.now;
                }
                r.want = order;
                tx.put(r);
                Ok(())
            })
            .await
        })
    }
}
fn is_dead(v: &View, node: &Id) -> bool {
    v.row::<MachineRow>(node.as_str()).is_some_and(|m| m.dead.is_some())
}
fn place(c: &Context, v: &View, o: &Object, now: u64) -> Result<Id, Outcome> {
    let near = Near::of(v, o)?;
    let need = Need {
        cpu_milli: near.cpu_milli,
        memory: near.memory,
        node: near.node.as_ref(),
        avoid: &near.avoid,
        full: &c.nodes.without_room(bytes(o), |n| coming(v, n)),
        spread: near.spread,
        ..Need::new(0, 0)
    };
    c.db.loads().choose(&need, &[], 0, now).map_err(|why| refused("NoNode", why))
}
/// Bytes of volumes that this node was told to make and has not answered for yet.
fn coming(v: &View, node: &Id) -> u64 {
    let open = v.rows::<VolumeRow>("").into_iter().filter(|r| r.node == *node && r.state.is_none());
    open.map(|r| if let VolumeWant::Exists { bytes, .. } = r.want { bytes } else { 0 }).sum()
}
/// Where a new disk belongs: beside the other disks of the program that will use it, where that
/// program has room, and for a copy with a number away from the others.
struct Near {
    node: Option<Id>,
    avoid: Vec<Id>,
    cpu_milli: u64,
    memory: u64,
    /// `Survives` is left out: a disk that lies badly is better than none.
    spread: Spread,
}
impl Near {
    fn of(v: &View, o: &Object) -> Result<Near, Outcome> {
        let numbered = |o: &Object| o.name.rsplit_once('-').and_then(|(_, n)| n.parse::<u32>().ok());
        let set = v.owners(o).into_iter().filter_map(|i| v.object(&i)).find(|s| s.kind == "StatefulService");
        let (user, together, others): (Option<Object>, Vec<Object>, Vec<Object>) = match set {
            Some(s) => {
                let disks = v.children(&s.id).into_iter().filter(|c| c.kind == "Volume");
                let (a, b) = disks.partition(|c| numbered(c) == numbered(o));
                (Some(s), a, b)
            }
            None => {
                let user = v.users(o).into_iter().find(|u| super::is_workload(&u.kind));
                let uses = user.iter().flat_map(|u| crate::refs::uses(&u.kind, &u.spec));
                let disks = uses.filter(|u| u.1.starts_with("Volume/"));
                let all = disks.filter_map(|u| v.named(&o.namespace, &u.1)).collect();
                (user, all, vec![])
            }
        };
        let row = |x: &Object| v.row::<VolumeRow>(x.id.as_str());
        let mut node = None;
        for x in together.iter().filter(|x| x.id != o.id && x.state == o.state) {
            match row(x) {
                // A disk on a dead machine holds nothing in place.
                Some(r) if is_dead(v, &r.node) => {}
                Some(r) => node = Some(r.node),
                // Two that are placed at the same moment must not go apart.
                None if x.id < o.id => {
                    return Err(refused("Waits", format!("{} is placed first", x.label())));
                }
                None => {}
            }
        }
        if node.is_none()
            && let Some(x) = others.iter().find(|x| row(x).is_none() && numbered(x) < numbered(o))
        {
            return Err(refused("Waits", format!("{} is placed first", x.label())));
        }
        let (cpu_milli, memory) = user.as_ref().map_or((0, 0), |u| size(&u.spec));
        Ok(Near {
            node,
            avoid: others.iter().filter_map(row).map(|r| r.node).collect(),
            cpu_milli,
            memory,
            spread: user
                .map(|u| Spread { survives: Survives::Process, ..Spread::of(&u) })
                .unwrap_or_default(),
        })
    }
}
fn first(v: &View, id: &Id) -> bool {
    let r = v.row::<VolumeRow>(id.as_str());
    r.is_none_or(|r| matches!(r.want, VolumeWant::Exists { first: true, .. }) && r.state.is_none())
}
/// After the node has reported a disk, it is never created again by itself.
pub fn reported(r: &mut VolumeRow, order: u64, state: VolumeIs, text: &str) {
    if state == VolumeIs::Ready
        && let VolumeWant::Exists { first, .. } = &mut r.want
    {
        *first = false;
    }
    (r.state, r.text) = (Some((order, state)), text.into());
}
