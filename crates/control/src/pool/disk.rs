//! Disks of test environments, and when one may go without a signature: `spec15-test-environments.md`, sections 6 to 8.
use super::{EnvRow, EnvStage, of_namespace};
use crate::{
    builtin::{Context, call, change, refused, retiring, set, volume, wait, write},
    capture::Disk,
    db::{NodeRow, View, VolumeRow},
    gate::TrialFacts,
    limits::{self, Amounts},
    mode::TestMode,
    nodes::MachineRow,
};
use kermanich_model::{Id, Loss, Object, State, Value};
use kermanich_proto::{
    Fault,
    cluster::Counted,
    disk::{self, BASE, COPIES, Mark, Source},
    engine::{Effect, Next, Outcome, Perform, Step, Subject},
    node::{VolumeIs, VolumeWant},
    secrets::{Recipe, Request, VersionRef},
};
use serde::{Deserialize, Serialize};

/// What the steps of a `Volume` need to know when it belongs to an environment.
#[derive(Debug, Serialize, Deserialize)]
pub struct Seen {
    known: bool,
    state: Option<String>,
    pub(crate) text: String,
    /// Ordered to go.
    going: bool,
    /// Its machine was told to open it for nobody, and says that nobody has it open.
    closing: bool,
    closed: bool,
    dead: bool,
    bytes: u64,
    /// The machine has said, from LVM, what lies there.
    listed: bool,
    /// The disk of a capture. It goes only with its environment.
    stays: bool,
    has_key: bool,
}

/// The mark of the copies of this volume, with the number that is in use.
pub fn mark(v: &View, e: &EnvRow, volume: &Id, empty: bool) -> Option<Mark> {
    Some(Mark {
        installation: v.identity()?,
        pool: e.pool.clone(),
        environment: e.id.clone(),
        volume: volume.clone(),
        number: if empty { BASE } else { e.number },
        empty,
    })
}
pub fn source(d: &Disk) -> Source {
    Source::Capture { is: d.is.clone(), key: d.key.clone() }
}
/// What the machine says to the last order, and to no earlier one.
pub fn answer(r: &VolumeRow) -> Option<VolumeIs> {
    r.state.filter(|(order, _)| *order == r.order).map(|s| s.1)
}
/// Its machine has said to the last order that nobody has it open, and that it opens it for nobody.
pub fn is_closed(r: &VolumeRow) -> bool {
    r.closed_for.is_some() && r.closed == r.closed_for && answer(r).is_some()
}
pub fn is_dead(v: &View, node: &Id) -> bool {
    v.row::<MachineRow>(node.as_str()).is_some_and(|m| m.gone())
}

/// `None`: it belongs to no environment, or to one that somebody keeps. Then it is a volume as any other.
pub fn look(v: &View, o: &Object) -> Option<Seen> {
    let e = of_namespace(v, &o.namespace).filter(|e| !e.kept)?;
    let r = v.row::<VolumeRow>(o.id.as_str());
    let stays = e.captured(o).is_some() && e.stage != EnvStage::Leaving;
    Some(match r {
        None => Seen {
            known: false,
            state: None,
            text: String::new(),
            going: false,
            closing: false,
            closed: false,
            listed: false,
            dead: false,
            bytes: 0,
            stays,
            has_key: false,
        },
        Some(r) => Seen {
            known: true,
            state: answer(&r).map(|s| format!("{s:?}")),
            going: matches!(r.want, VolumeWant::CopyGone { .. }),
            closing: r.closed_for.is_some(),
            closed: is_closed(&r),
            listed: r.copies.is_some(),
            dead: is_dead(v, &r.node),
            bytes: if let VolumeWant::Copy { bytes, .. } = r.want { bytes } else { 0 },
            stays,
            has_key: r.key.is_some(),
            text: crate::builtin::newer::text(v, &r),
        },
    })
}
pub fn next(s: &Subject, seen: &Seen) -> Next {
    let step = decide(s, seen);
    let ready = matches!(step, Step::Settled { .. });
    let mut n = crate::builtin::next(s, step);
    set(&mut n.status, "state", seen.state.as_deref().unwrap_or("Working").into());
    if ready {
        n.connection = Some(crate::builtin::one_role(Default::default()));
    }
    n
}
fn decide(s: &Subject, seen: &Seen) -> Step {
    let said = seen.state.as_deref();
    let busy = || wait(5, if seen.text.is_empty() { "its machine works on the disk" } else { &seen.text });
    if retiring(s) {
        let forget = seen.has_key && !s.done.iter().any(|d| d.step == "forget-key");
        let gone = || if forget { change("forget-key", Value::Null) } else { Step::Gone };
        return match () {
            () if !seen.known => Step::Gone,
            // If its machine comes back after all, it still has the disk, and nobody orders it away.
            () if seen.dead => gone(),
            () if seen.stays => wait(60, "its disk is one of the environment, and goes only with it"),
            () if seen.going && matches!(said, Some("Destroyed" | "Missing")) => gone(),
            () if seen.going => busy(),
            () if !seen.closing => change("close", Value::Null),
            () if !seen.closed || !seen.listed => busy(),
            () => {
                let what = "what a test wrote onto this disk of an environment".to_owned();
                call("discard", Effect::Delete, Loss::Named(what), Value::Null)
            }
        };
    }
    match said {
        _ if !seen.known => call("create", Effect::Create, Loss::Nothing, Value::Null),
        // It is thrown away with its environment, and nobody has to say what becomes of it.
        _ if seen.dead || said == Some("Missing") => Step::Failed(
            Fault::new("DiskGone", "its disk is not there any more").fix("take another environment"),
        ),
        _ if volume::bytes(&s.object) > seen.bytes && !seen.going && !seen.closing => {
            change("grow", Value::Null)
        }
        Some("Ready") => Step::Settled { recheck_seconds: 3600 },
        _ => busy(),
    }
}
/// The first and only key of its copies. `Forget` takes it away with them.
fn key_of(o: &Object) -> VersionRef {
    VersionRef { namespace: o.namespace.clone(), secret: o.id.clone(), version: 1 }
}
pub async fn act(c: &Context, p: &Perform) -> Outcome {
    let o = &p.subject.object;
    let gone = || refused("Changed", "its environment is gone");
    let row = |v: &View| v.row::<VolumeRow>(o.id.as_str()).ok_or_else(gone);
    match p.call.step.as_str() {
        "create" => {
            // The key is there before anything names it. To ask again for the same one changes nothing.
            let keys = vec![("key".into(), Recipe::Bytes(volume::KEY_BYTES))];
            if let Err(fault) = c.courier.ask(Request::Generate { what: key_of(o), keys }).await {
                return Outcome::Refused { fault, permanent: false };
            }
            write(c, |v, tx| {
                if v.row::<VolumeRow>(o.id.as_str()).is_some() {
                    return Ok(());
                }
                let e = of_namespace(v, &o.namespace).ok_or_else(gone)?;
                let d = e.captured(o);
                let (node, from) = match d {
                    Some(d) => (d.node.clone(), source(d)),
                    None => (volume::place(c, v, o, tx.now, true, None, None)?, Source::Nothing),
                };
                if !crate::nodes::knows(v, &node, COPIES) {
                    return Err(refused("TooOld", "the agent there does not know test environments"));
                }
                let mark = mark(v, &e, &o.id, d.is_none()).ok_or_else(gone)?;
                let disk = Amounts::from([(Counted::Disk, volume::bytes(o))]);
                limits::take(v, tx, &o.namespace, &disk, 1)?;
                tx.put(new_row(o, node, mark, from));
                Ok(())
            })
            .await
        }
        "grow" => {
            write(c, |v, tx| {
                let mut r = row(v)?;
                if let VolumeWant::Copy { bytes, .. } = &mut r.want {
                    *bytes = volume::bytes(o).max(*bytes);
                    r.order += 1;
                    tx.put(r);
                }
                Ok(())
            })
            .await
        }
        "close" => {
            write(c, |v, tx| {
                let r = row(v)?;
                if let Some(h) = r.holder.as_ref().and_then(|h| v.copy(h)).filter(|h| !h.is_over()) {
                    return Err(refused(
                        "VolumeInUse",
                        format!("the copy {} still writes to it", h.id.short()),
                    ));
                }
                if r.closed_for.is_none() {
                    tx.put(VolumeRow {
                        closed_for: Some(o.id.clone()),
                        closed: None,
                        order: r.order + 1,
                        ..r
                    });
                }
                Ok(())
            })
            .await
        }
        "discard" => {
            write(c, |v, tx| {
                let r = row(v)?;
                // Kept since the gate has looked. Then it is a volume as any other, and `keep` changes this row too.
                let e = of_namespace(v, &o.namespace).filter(|e| !e.kept).ok_or_else(gone)?;
                tx.put(e);
                let (mark, from) = match r.want.clone() {
                    VolumeWant::Copy { mark, from, .. } | VolumeWant::Base { mark, from, .. } => (mark, from),
                    VolumeWant::CopyGone { .. } => return Ok(()),
                    _ => return Err(refused("NotACopy", "this is no disk of an environment")),
                };
                tx.put(VolumeRow { want: VolumeWant::CopyGone { mark, from }, order: r.order + 1, ..r });
                Ok(())
            })
            .await
        }
        "forget-key" => {
            let ask = Request::Forget { what: vec![key_of(o)], permit: p.token.clone() };
            match c.courier.ask(ask).await {
                Ok(_) => crate::builtin::done(),
                Err(fault) => Outcome::Refused { fault, permanent: false },
            }
        }
        s => refused("Bug", format!("unknown step {s}")),
    }
}
fn new_row(o: &Object, node: Id, mark: Mark, from: Source) -> VolumeRow {
    VolumeRow {
        rev: 0,
        volume: o.id.clone(),
        node,
        order: 1,
        want: VolumeWant::Copy {
            mark,
            bytes: volume::bytes(o),
            filesystem: volume::filesystem(o),
            first: true,
            key: Some(key_of(o)),
            from,
            gone_below: 0,
        },
        state: None,
        text: String::new(),
        trashed_at: 0,
        holder: None,
        key: Some(key_of(o)),
        encrypted: None,
        snapshots: vec![],
        trim: None,
        cloud: None,
        closed_for: None,
        closed: None,
        copies: None,
    }
}

/// Is this one of the two steps that a pool may do without a signature?
pub fn is_ours(o: &Object, step: &str) -> bool {
    matches!((o.kind.as_str(), step), ("Volume", "discard") | (super::KIND, "drop-used"))
}
/// Everything that has to hold before a disk goes without a signature, read again right before the order. `None`: this
/// is no such call, and then a loss needs one as always.
pub fn facts(v: &View, mode: Option<&TestMode>, o: &Object, step: &str) -> Option<TrialFacts> {
    if !is_ours(o, step) {
        return None;
    }
    let used = step == "drop-used";
    let e = if used { v.row::<EnvRow>(o.id.as_str())? } else { of_namespace(v, &o.namespace)? };
    let disks = if used { e.volumes(v).into_iter().map(|d| d.0).collect() } else { vec![o.clone()] };
    let pool = v.object(&e.pool).is_some_and(|p| p.kind == super::POOL);
    let mut f = TrialFacts {
        mode: mode.cloned(),
        made_by_pool: Some(pool && !disks.is_empty()),
        kept: Some(e.kept),
        used_up: Some(true),
        closed: Some(true),
        marked: Some(true),
        origin: Some(true),
    };
    for d in &disks {
        one(v, &e, d, used, &mut f);
    }
    Some(f)
}
/// The worst answer of all disks counts: no before "cannot tell", and that before yes.
fn also(all: &mut Option<bool>, one: Option<bool>) {
    *all = match (*all, one) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (None, _) | (_, None) => None,
        _ => Some(true),
    };
}
/// The order for this disk names exactly this environment. `None`: nobody can say it.
pub fn ordered_as_copy(v: &View, e: &EnvRow, o: &Object) -> Option<bool> {
    let mine = mark(v, e, &o.id, e.captured(o).is_none());
    match v.row::<VolumeRow>(o.id.as_str())?.want {
        VolumeWant::Copy { mark, .. } | VolumeWant::Base { mark, .. } | VolumeWant::CopyGone { mark, .. } => {
            mine.map(|m| m.with(mark.number) == mark)
        }
        _ => Some(false),
    }
}
fn one(v: &View, e: &EnvRow, o: &Object, used: bool, f: &mut TrialFacts) {
    let d = e.captured(o);
    let Some(r) = v.row::<VolumeRow>(o.id.as_str()) else { return also(&mut f.made_by_pool, Some(false)) };
    let known = v.row::<NodeRow>(r.node.as_str()).is_some();
    let mine = mark(v, e, &o.id, d.is_none());
    also(&mut f.made_by_pool, ordered_as_copy(v, e, o));
    // Used copies: the new ones are there and work. Otherwise the whole volume goes, so nobody may want it any more.
    also(
        &mut f.used_up,
        Some(match used {
            true => {
                d.is_some() && matches!(&r.want, VolumeWant::Copy { mark, .. } if mark.number == e.number)
            }
            false => o.state == State::Retiring && (d.is_none() || e.stage == EnvStage::Leaving),
        }),
    );
    // The copies that are not in use were closed before the switch, and the machine never opens one of them again.
    let closed = if used { answer(&r) == Some(VolumeIs::Ready) } else { is_closed(&r) };
    also(&mut f.closed, if known { Some(closed) } else { None });
    let there = r.copies.as_ref().filter(|_| known && answer(&r).is_some());
    also(
        &mut f.marked,
        there.zip(mine.as_ref()).map(|(l, m)| l.iter().all(|c| m.with(c.mark.number) == c.mark)),
    );
    let from = |c: &kermanich_proto::disk::CopyIs| match (d, c.mark.number) {
        (None, _) => c.origin.is_empty(),
        (Some(d), BASE) => c.origin == disk::capture(&d.is),
        (Some(_), _) => c.origin == disk::base(&o.id),
    };
    // What is in the files of the environment and not in the capture was added by a patch, and by nothing else.
    let known = d.is_some() || o.origin.target.as_ref() == Some(e.target());
    also(&mut f.origin, there.map(|l| known && l.iter().all(from)));
}
