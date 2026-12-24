//! `StatefulService`: copies with a number. Name, address and disks belong to the number, and there
//! are never two copies of one number, not even for a moment.
//!
//! Compared with Kubernetes 1218fe6f, pkg/controller/statefulset/stateful_set_control.go
//! (`updateStatefulSet`, `slowStartBatch`): at most one copy per identity, disks stay by default, one
//! change at a time. Different: a broken copy is replaced first and blocks nobody, the size of a disk
//! may grow, and a number whose disk is gone for good is never used again.
use super::{
    Context, Controller, call, change, ids, next, one_role, place,
    place::{Copy, Start},
    refused, retiring, set, wait, write,
};
use crate::{
    compile::compile,
    db::{Slot, VolumeRow},
    nodes::MachineRow,
    traffic,
};
use kermanich_model::{Id, Loss, Object, State, Value, units};
use kermanich_proto::{
    BoxFuture, Fault,
    engine::{Child, Effect, Next, Outcome, Perform, Reading, Step, Subject},
    node::{Mount, VolumeWant},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::Ipv4Addr,
};

/// A copy that started this often without getting ready does not work.
const STARTS: u32 = 3;
/// A new copy counts after it has been ready for so long.
const STABLE_MS: u64 = 30_000;
const DEADLINE_MS: u64 = 600_000;
/// `100.104.0.0/13`, for addresses that follow a copy.
const FIRST_LASTING: u32 = 0x6468_0000;
const LASTING: u32 = 1 << 19;

pub struct Sets;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    version: Result<String, (String, bool)>,
    copies: Vec<Copy>,
    templates: Vec<String>,
    names: Vec<String>,
    /// Numbers with a disk on a machine, and what a person or the core says about that machine.
    places: BTreeMap<u32, Where>,
    up_since: u64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Where {
    node: String,
    /// `ready`, `lost` …
    state: String,
    /// A person has confirmed that the machine is off.
    dead: bool,
    /// Why a copy cannot start there now.
    #[serde(default)]
    blocked: Option<String>,
    /// All its disks can go to another machine.
    #[serde(default)]
    follow: bool,
    /// Its disks are ordered away for good, so they do not come back with their machine.
    #[serde(default)]
    destroyed: bool,
    /// There is such a machine now. Only known while this one is being emptied.
    #[serde(default)]
    may_go: bool,
}
/// Kept between turns.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Numbers {
    /// Those that should run.
    now: BTreeSet<u32>,
    /// The next one that was never used.
    next: u32,
    /// No longer run. Their disks stay until a person decides.
    retired: BTreeSet<u32>,
    /// Those of the retired whose machine is confirmed dead. Their disks go the way of a deleted `Volume`: a
    /// signature, the days for which it is kept, another signature. Else that machine could not be forgotten
    /// for as long as this object exists.
    lost: BTreeSet<u32>,
    /// All have been ready once, so a later start needs no order.
    complete: bool,
    version: String,
    /// Last time that another copy of this version got ready.
    progress: u64,
    ready: usize,
    failed: Option<String>,
}

fn volumes(o: &Object) -> impl Iterator<Item = (&String, &Value)> {
    o.spec.get("volumes").and_then(Value::as_map).into_iter().flatten()
}
fn disk(o: &Object, volume: &str, n: u32) -> String {
    format!("{}-{volume}-{n}", o.name)
}
fn address(o: &Object, n: u32) -> Option<Ipv4Addr> {
    o.status.get("addresses")?.as_map()?.get(&n.to_string())?.as_text()?.parse().ok()
}
/// Every disk of these numbers. One that is not named goes, so those that have retired are named as well.
fn children(o: &Object, all: impl Iterator<Item = u32>) -> Vec<Child> {
    all.flat_map(|n| {
        volumes(o).map(move |(name, spec)| {
            let mut s: BTreeMap<String, Value> = spec.as_map().cloned().unwrap_or_default();
            let its = ["class", "ceph", "size", "filesystem", "keepAfterDelete", "snapshots", "backup"];
            s.retain(|k, _| its.contains(&k.as_str()));
            Child { kind: "Volume".into(), name: disk(o, name, n), spec: Value::Map(s), shared: false }
        })
    })
    .collect()
}

impl Controller for Sets {
    const KIND: &'static str = "StatefulService";
    const CHILDREN: &'static [&'static str] = &["Volume"];
    type Seen = Seen;
    fn look<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<Seen, Reading>> {
        Box::pin(async move {
            let (v, o, now) = (c.db.view(), &s.object, c.db.world.now());
            let compiled = compile(&v, o, &c.installation);
            let mut places: BTreeMap<u32, Where> = BTreeMap::new();
            for d in v.children(&o.id).iter().filter(|d| d.kind == "Volume") {
                let number = d.name.rsplit_once('-').and_then(|(_, n)| n.parse().ok());
                let row = v.row::<VolumeRow>(d.id.as_str());
                let m = row.as_ref().and_then(|r| v.row::<MachineRow>(r.node.as_str()));
                let follows = row.as_ref().is_some_and(super::ceph::has);
                let row_want = row.as_ref().map(|r| r.want.clone());
                if let (Some(n), Some(m)) = (number, m) {
                    let holder = row.and_then(|r| r.holder).and_then(|h| v.copy(&h)).filter(|h| !h.is_over());
                    let taken = holder.map(|_| "another copy still writes to its disk".to_owned());
                    let room = || {
                        let t = compiled.as_ref().ok()?;
                        Some(place::full(c, o, t, Some(&m.node), &[], now)?.why)
                    };
                    let old = places.get(&n);
                    let before = old.and_then(|w| w.blocked.clone());
                    let follow = follows && old.is_none_or(|w| w.follow);
                    let may_go = follow
                        && m.draining(now)
                        && old.is_none_or(|w| w.may_go)
                        && super::volume::can_move(c, &v, &d.id, now);
                    let destroyed = old.is_some_and(|w| w.destroyed)
                        || row_want.is_some_and(|w| w == VolumeWant::Destroyed);
                    let w = Where {
                        follow,
                        destroyed,
                        may_go,
                        blocked: before.or(taken).or_else(room),
                        node: m.name.clone(),
                        state: m.word().into(),
                        dead: m.gone(),
                    };
                    places.insert(n, w);
                }
            }
            Ok(Seen {
                version: compiled.map(|c| c.template.version).map_err(|b| (b.text, b.later)),
                copies: Copy::all(&v, &o.id, now),
                templates: v.templates(&o.id),
                names: traffic::names(&v, o, &c.installation),
                places,
                up_since: c.up_since,
            })
        })
    }

    fn next(&self, s: &Subject, seen: Seen) -> Next {
        let o = &s.object;
        let mut state: Numbers = o.engine_state.parse().unwrap_or_default();
        let step = decide(s, &seen, &mut state);
        let mut n = next(s, step);
        n.engine_state = Value::from_typed(&state).expect("plain data");
        let ready = seen.copies.iter().filter(|c| c.ready).count() as i64;
        let live = seen.copies.iter().filter(|c| c.live()).count() as i64;
        let numbers = |s: &BTreeSet<u32>| Value::List(s.iter().map(|n| i64::from(*n).into()).collect());
        for (k, x) in [
            ("copies", live.into()),
            ("ready", ready.into()),
            ("version", state.version.as_str().into()),
            ("numbers", numbers(&state.now)),
            ("retired", numbers(&state.retired)),
        ] {
            set(&mut n.status, k, x);
        }
        set(&mut n.status, "names", Value::List(seen.names.iter().map(|x| x.as_str().into()).collect()));
        if let (Some(a), true) = (traffic::address(o), state.complete) {
            let mut keys = BTreeMap::from([
                ("host".into(), seen.names[0].as_str().into()),
                ("address".into(), a.to_string().into()),
            ]);
            if let Some(p) = traffic::ports(o).first() {
                keys.insert("port".into(), i64::from(p.1).into());
            }
            n.connection = Some(one_role(keys));
        }
        n
    }

    fn act<'a>(&'a self, c: &'a Context, p: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            let (o, r) = (&p.subject.object, &p.call.request);
            match p.call.step.as_str() {
                "start" => {
                    let version = r.get("version").and_then(Value::as_text).unwrap_or_default();
                    let n = r.get("number").and_then(Value::as_int).unwrap_or(-1);
                    let Ok(n) = u32::try_from(n) else { return refused("Bug", "no number") };
                    let slot = match slot(c, o, n) {
                        Ok(s) => s,
                        Err(e) => return e,
                    };
                    let mut env = vec![
                        ("COPY_NAME".to_owned(), slot.name.clone()),
                        ("COPY_NUMBER".into(), n.to_string()),
                        ("COPY_ADDRESS".into(), slot.address.to_string()),
                    ];
                    if let Some(m) = slot.mounts.first() {
                        env.push(("COPY_DATA_ID".into(), m.volume.to_string()));
                    }
                    let s = Start { version, count: 1, run: None, env, deadline_seconds: None };
                    place::start_as(c, p, s, Some(slot), None, |_, _| Ok(())).await
                }
                "stop" | "delete" => {
                    let why = r.get("why").and_then(Value::as_text).unwrap_or_default();
                    let which = ids(r.get("copies"));
                    write(c, |v, tx| {
                        place::stop(v, tx, &which, why);
                        Ok(())
                    })
                    .await
                }
                "clear" => {
                    let keep: Vec<String> =
                        r.get("keep").and_then(Value::as_text).map(str::to_owned).into_iter().collect();
                    write(c, |v, tx| {
                        place::clear(v, tx, o, &keep);
                        Ok(())
                    })
                    .await
                }
                "address" => super::service::give_address(c, &o.id).await,
                "addresses" => {
                    let all = r.get("numbers").and_then(Value::as_list).unwrap_or_default();
                    let all: Vec<u32> =
                        all.iter().filter_map(|n| n.as_int()).filter_map(|n| n.try_into().ok()).collect();
                    give_addresses(c, &o.id, &all).await
                }
                other => refused("Bug", format!("unknown step {other}")),
            }
        })
    }
}

/// Name, address and disks of one number, as the store has them now.
fn slot(c: &Context, o: &Object, n: u32) -> Result<Slot, Outcome> {
    let v = c.db.view();
    let o = v.object(&o.id).ok_or_else(|| refused("Gone", "the object is gone"))?;
    let address = address(&o, n).ok_or_else(|| refused("NoAddress", "the number has no address yet"))?;
    let main = || {
        let all = o.spec.get("pod.containers").and_then(Value::as_map).into_iter().flatten();
        let role = |c: &Value| c.get("role").and_then(Value::as_text).map(str::to_owned);
        all.into_iter().find(|(_, c)| role(c).is_none_or(|r| r == "main")).map(|(k, _)| k.clone())
    };
    let mut mounts = vec![];
    for (name, spec) in volumes(&o) {
        let text = |k: &str| spec.get(k).and_then(Value::as_text).map(str::to_owned);
        let label = format!("Volume/{}", disk(&o, name, n));
        let d = v.named(&o.namespace, &label).filter(|d| d.owner.as_ref() == Some(&o.id));
        let d = d.ok_or_else(|| refused("VolumeMissing", format!("{label} does not exist")))?;
        mounts.push(Mount {
            volume: d.id,
            container: text("container").or_else(main).unwrap_or_else(|| "main".into()),
            path: text("mount").unwrap_or_default(),
            read_only: false,
        });
    }
    Ok(Slot { number: n, name: format!("{}-{n}", o.name), address, mounts })
}
async fn give_addresses(c: &Context, id: &Id, numbers: &[u32]) -> Outcome {
    let from = c.db.world.below(u64::from(LASTING)) as u32;
    write(c, |v, tx| {
        let Some(o) = v.object(id) else { return Ok(()) };
        let mut have = o.status.get("addresses").and_then(Value::as_map).cloned().unwrap_or_default();
        let mut free = (0..LASTING)
            .map(|i| Ipv4Addr::from(FIRST_LASTING + (from + i) % LASTING))
            .filter(|a| !matches!(a.octets()[3], 0 | 255) && !v.address_taken(*a));
        for n in numbers.iter().filter(|n| address(&o, **n).is_none()) {
            let Some(a) = free.next() else {
                return Err(refused("NoAddress", "all lasting addresses are in use"));
            };
            tx.take_address(a, id);
            have.insert(n.to_string(), a.to_string().into());
        }
        let mut new = o.clone();
        set(&mut new.status, "addresses", Value::Map(have));
        tx.save(Some(&o), &new);
        Ok(())
    })
    .await
}

fn stop(c: &[&Copy], why: &str) -> Step {
    let list = Value::List(c.iter().map(|c| c.id.as_str().into()).collect());
    change("stop", Value::map([("copies", list), ("why", why.into())]))
}
fn failed(code: &str, text: &str, fix: &str) -> Step {
    Step::Failed(Fault::new(code, text).fix(fix))
}

/// The whole logic, as a pure function.
fn decide(s: &Subject, seen: &Seen, st: &mut Numbers) -> Step {
    let (o, now) = (&s.object, s.now);
    if seen.copies.iter().any(|c| c.over) {
        return change("clear", Value::map([("keep", st.version.as_str().into())]));
    }
    let live: Vec<&Copy> = seen.copies.iter().filter(|c| c.live()).collect();
    if retiring(s) {
        if !live.is_empty() {
            let list = Value::List(live.iter().map(|c| c.id.as_str().into()).collect());
            let r = Value::map([("copies", list), ("why", "the service is being deleted".into())]);
            return call("delete", Effect::Delete, Loss::Nothing, r);
        }
        if !seen.copies.is_empty() {
            return wait(60, format!("waits until {} copies have stopped", seen.copies.len()));
        }
        return if s.children.iter().any(|c| c.state == State::Wanted) {
            Step::Children(vec![])
        } else {
            Step::Gone
        };
    }

    // Which numbers there should be.
    let want = o.spec.get("copies").and_then(Value::as_int).unwrap_or(1) as usize;
    if s.operation.as_deref() == Some("replace") {
        // One whose disks are elsewhere has lost nothing with its machine.
        let dead = |n: &u32| seen.places.get(n).is_some_and(|p| p.dead && !p.follow);
        let gone: Vec<u32> = st.now.iter().copied().filter(dead).collect();
        st.now.retain(|n| !gone.contains(n));
        st.retired.extend(gone);
    }
    while st.now.len() < want {
        // Never an old number: its disks may hold something that others believe to be lost.
        st.now.insert(st.next);
        st.next += 1;
    }
    let extra: Vec<u32> = st.now.iter().rev().take(st.now.len() - want).copied().collect();
    st.now.retain(|n| !extra.contains(n));
    st.retired.extend(extra);

    if !traffic::ports(o).is_empty() && traffic::address(o).is_none() {
        return call("address", Effect::Create, Loss::Nothing, Value::Null);
    }
    let without: Vec<Value> =
        st.now.iter().filter(|n| address(o, **n).is_none()).map(|n| i64::from(*n).into()).collect();
    if !without.is_empty() {
        let r = Value::map([("numbers", Value::List(without))]);
        return call("addresses", Effect::Create, Loss::Nothing, r);
    }
    // If the machine comes back in time, they are wanted again, and nothing on them was touched.
    st.lost.retain(|n| seen.places.get(n).is_none_or(|p| p.dead || p.destroyed));
    st.lost.extend(st.retired.iter().filter(|n| seen.places.get(n).is_some_and(|p| p.dead && !p.follow)));
    let parts = children(o, st.now.iter().chain(st.retired.difference(&st.lost)).copied());
    // With all defaults, so that a line that is taken away counts as well. What cannot be read is said by whoever makes them.
    let same = |p: &Child| {
        kermanich_types::get(&p.kind).is_some_and(|d| {
            d.check(&p.spec).is_ok_and(|want| {
                let mut all = s.children.iter();
                all.any(|c| {
                    c.name == p.name && c.state == State::Wanted && d.changes(&c.spec, &want).is_empty()
                })
            })
        })
    };
    if !parts.iter().all(same) {
        return Step::Children(parts);
    }

    // Numbers that should not run any more.
    let odd: Vec<&Copy> =
        live.iter().copied().filter(|c| c.number.is_none_or(|n| !st.now.contains(&n))).collect();
    if !odd.is_empty() {
        return stop(&odd, "its number is not wanted any more");
    }

    let target = match &seen.version {
        Ok(v) => v.clone(),
        Err((why, false)) => return failed("CannotStart", why, "correct the object and commit"),
        // What runs goes on, and a copy that ended starts again as it was.
        Err((why, true)) if st.version.is_empty() || !seen.templates.contains(&st.version) => {
            return wait(60, why.clone());
        }
        Err(_) => st.version.clone(),
    };
    if st.version != target {
        (st.version, st.progress, st.ready, st.failed) = (target.clone(), now, 0, None);
    }
    let of = |n: u32| seen.copies.iter().filter(move |c| c.number == Some(n));
    let disks_ready =
        |n: u32| volumes(o).all(|(v, _)| s.children.iter().any(|c| c.name == disk(o, v, n) && c.is_ready()));
    let good = |c: &Copy| c.live() && c.ready && c.version == target;
    let ready = live.iter().filter(|c| good(c)).count();
    if ready > st.ready {
        st.progress = now;
    }
    st.ready = ready;

    // 1. Numbers without a copy. The first time possibly one after the other.
    let in_order = !st.complete && o.spec.get("start").and_then(Value::as_text) == Some("oneByOne");
    let mut waits: Option<String> = None;
    for n in &st.now {
        if of(*n).next().is_none() {
            let away = |p: &&Where| !p.follow && ["lost", "dead", "off"].contains(&p.state.as_str());
            let lost = seen.places.get(n).filter(away);
            if let Some(p) = lost {
                if p.state == "off" {
                    waits.get_or_insert(format!(
                        "the disks of number {n} are on {0}, which was switched off. They cannot move: \
                         `kermanich node power on {0}`, or `kermanich node confirm-dead` if it never comes back",
                        p.node
                    ));
                    continue;
                }
                waits.get_or_insert(format!(
                    "the disks of number {n} are on {}, which is {}. They cannot move. If it never comes back: \
                     `kermanich operate StatefulService/{} replace`",
                    p.node, p.state, o.name
                ));
                continue;
            }
            if !disks_ready(*n) {
                waits.get_or_insert(format!("waits for the disks of number {n}"));
                continue;
            }
            // The others do not have to wait for it, unless one has to come after the other.
            if let Some(w) = seen.places.get(n)
                && let Some(why) = &w.blocked
            {
                waits.get_or_insert(format!(
                    "number {n} cannot start on {}, where its disks are: {why}",
                    w.node
                ));
                if in_order {
                    break;
                }
                continue;
            }
            let r = Value::map([("version", target.as_str().into()), ("number", i64::from(*n).into())]);
            return call("start", Effect::Create, Loss::Nothing, r);
        }
        if in_order && !of(*n).any(good) {
            waits.get_or_insert(format!("number {n} has to be ready before the next one starts"));
            break;
        }
    }

    // 2. Broken copies of an older version: they are down anyway, and waiting would not help them.
    let broken: Vec<&Copy> =
        live.iter().copied().filter(|c| c.version != target && !c.ready && c.reason != "NodeLost").collect();
    if !broken.is_empty() {
        return stop(&broken, "it does not work, and there is a new version");
    }

    // 3. Copies that work, a few at a time, and only while the new version is fine.
    let young = live.iter().find(|c| good(c) && now.saturating_sub(c.ready_since) < STABLE_MS);
    let old: Vec<&Copy> = live.iter().copied().filter(|c| c.version != target).collect();
    // A copy without disks can leave a machine that is being emptied, and one whose disks go with it.
    let goes = |c: &&Copy| {
        volumes(o).next().is_none()
            || c.number.and_then(|n| seen.places.get(&n)).is_some_and(|p| p.follow && p.may_go)
    };
    let away: Vec<&Copy> =
        live.iter().copied().filter(|c| c.away && c.version == target && goes(c)).collect();
    if st.failed.is_none() {
        let bad = live.iter().find(|c| c.version == target && !c.ready && c.restarts >= STARTS);
        let late = now > st.progress.max(seen.up_since) + DEADLINE_MS;
        let slow = live.iter().find(|c| c.version == target && !c.ready && c.reason != "NodeLost");
        st.failed = bad.or(slow.filter(|_| late)).map(|c| c.trouble());
    } else if live.iter().all(|c| c.ready) {
        st.failed = None;
    }
    if let Some(why) = st.failed.as_ref().filter(|_| !old.is_empty()) {
        // Not back by itself: the old program may not be able to read what the new one has written.
        let text = format!("the update has stopped, {} copies keep the old version: {why}", old.len());
        return failed("UpdateStopped", &text, "correct the version or take the change back, and commit");
    }
    let mut go: Vec<&Copy> = old.into_iter().chain(away).filter(|c| c.ready).collect();
    if !go.is_empty() {
        if let Some(c) = young {
            let left = STABLE_MS.saturating_sub(now.saturating_sub(c.ready_since)).div_ceil(1000);
            let n = c.number.unwrap_or_default();
            return wait(left, format!("number {n} has to stay ready for {left} more seconds"));
        }
        // Planned and unplanned together.
        let up = live.iter().filter(|c| c.ready).count();
        let down = want.saturating_sub(up);
        let most = o.spec.get("maxDown").and_then(Value::as_int).unwrap_or(1) as usize;
        if down >= most {
            let why = waits.unwrap_or_else(|| "a copy is down, and it has to come back first".into());
            return wait(30, why);
        }
        go.sort_by_key(|c| std::cmp::Reverse(c.number));
        go.truncate(most - down);
        return stop(&go, "replaced one after the other");
    }
    if ready == want {
        st.complete = true;
        return Step::Settled { recheck_seconds: 300 };
    }
    let trouble = || {
        let c = seen.copies.iter().find(|c| !good(c))?;
        let n = c.number.unwrap_or_default();
        Some(match c.reason.as_str() {
            "NodeLost" => format!(
                "number {n} may still run on a machine that nobody reaches: {}. Once the machine is off for \
                 sure: `kermanich node confirm-dead`",
                c.text
            ),
            _ if c.stopping => format!("number {n} is stopping"),
            _ => format!("number {n}: {}", c.trouble()),
        })
    };
    let why = waits.or_else(trouble).unwrap_or_else(|| "waits for its copies".into());
    wait(30, format!("{ready} of {want} copies are ready: {why}"))
}

/// The disks of one copy as Volumes, by their names in the set.
pub fn disks(o: &Object) -> Vec<(String, Object)> {
    let named = volumes(o).map(|(name, _)| name.clone());
    let child = |c: Child| Object { kind: c.kind, name: c.name, spec: c.spec, ..o.clone() };
    named.zip(children(o, [0].into_iter()).into_iter().map(child)).collect()
}
/// Mistakes that only this kind can make.
pub fn check(o: &Object) -> Vec<(String, String)> {
    let mut out = vec![];
    let copies = o.spec.get("copies").and_then(Value::as_int).unwrap_or(1);
    let containers = || o.spec.get("pod.containers").and_then(Value::as_map).into_iter().flatten();
    let main = |c: &Value| c.get("role").and_then(Value::as_text).is_none_or(|r| r == "main");
    if copies > 1 && !containers().any(|(_, c)| main(c) && c.get("checks.ready").is_some()) {
        let text =
            "needs `checks.ready` on its main container, because copies are changed one after the other";
        out.push(("spec.pod".into(), text.into()));
    }
    for (name, v) in volumes(o) {
        let at = format!("spec.volumes.{name}");
        if !v.get("mount").and_then(Value::as_text).is_some_and(|m| m.starts_with('/') && m.len() > 1) {
            out.push((format!("{at}.mount"), "must be a whole path such as /data".into()));
        }
        if v.get("size").and_then(Value::as_text).and_then(units::size).is_none() {
            out.push((format!("{at}.size"), "must be a size such as 10Gi".into()));
        }
        let c = v.get("container").and_then(Value::as_text);
        if c.is_some_and(|c| !containers().any(|(k, _)| k == c)) {
            out.push((format!("{at}.container"), "is no container of `pod`".into()));
        }
        if name.contains('-') {
            // `pg-data-1` has to have one meaning.
            out.push((at, "a name of a disk has no dash".into()));
        }
    }
    out
}
