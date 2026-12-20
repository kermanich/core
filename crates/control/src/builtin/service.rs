//! `Service`: copies, one stable address, and replacement in batches with the first copy alone.
//!
//! Compared with Kubernetes 1218fe6f, pkg/controller/deployment/rolling.go: the same two limits and
//! the same care for copies that do not work. Different: one new copy has to prove itself alone,
//! and a rollout that fails stops instead of waiting for ever.
use super::{
    Context, Controller, call, change, ids, next, one_role, place,
    place::{Copy, Start},
    refused, retiring, set, wait, write,
};
use crate::{compile::compile, db::CopyRow, traffic};
use kermanich_model::{Id, Loss, Value, units};
use kermanich_proto::{
    BoxFuture, Fault,
    engine::{Effect, Next, Outcome, Perform, Reading, Step, Subject},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, net::Ipv4Addr};

/// A copy that started this often without getting ready does not work.
const STARTS: u32 = 3;
/// `100.112.0.0/14`
const FIRST_ADDRESS: u32 = 0x6470_0000;
const ADDRESSES: u32 = 1 << 18;

pub struct Services;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    /// The version that the spec and everything it uses add up to, or why there is none.
    version: Result<String, (String, bool)>,
    /// Writes to a disk, so two versions can never run at once.
    writes: bool,
    copies: Vec<Copy>,
    /// Versions that can still be started.
    templates: Vec<String>,
    names: Vec<String>,
    up_since: u64,
}
/// Kept between turns.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rollout {
    version: String,
    /// Last time that another new copy got ready.
    progress: u64,
    ready: usize,
    /// The first copy has been healthy long enough.
    proven: bool,
    failed: Option<String>,
    /// Last version that ran with all its copies.
    good: Option<String>,
}

impl Controller for Services {
    const KIND: &'static str = "Service";
    type Seen = Seen;
    fn look<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<Seen, Reading>> {
        Box::pin(async move {
            let (v, o) = (c.db.view(), &s.object);
            let compiled = compile(&v, o, &c.installation);
            Ok(Seen {
                writes: compiled.as_ref().is_ok_and(|c| !c.writes.is_empty()),
                version: compiled.map(|c| c.template.version).map_err(|b| (b.text, b.later)),
                copies: Copy::all(&v, &o.id, c.db.world.now()),
                templates: v.templates(&o.id),
                names: traffic::names(&v, o, &c.installation),
                up_since: c.up_since,
            })
        })
    }

    fn next(&self, s: &Subject, seen: Seen) -> Next {
        let mut state: Rollout = s.object.engine_state.parse().unwrap_or_default();
        let step = decide(s, &seen, &mut state);
        let mut n = next(s, step);
        n.engine_state = Value::from_typed(&state).expect("plain data");
        let ready = seen.copies.iter().filter(|c| c.ready).count() as i64;
        let live = seen.copies.iter().filter(|c| c.live()).count() as i64;
        let version = state.good.clone().unwrap_or_else(|| state.version.clone());
        for (k, x) in [("copies", live.into()), ("ready", ready.into()), ("version", version.into())] {
            set(&mut n.status, k, x);
        }
        set(&mut n.status, "names", Value::List(seen.names.iter().map(|x| x.as_str().into()).collect()));
        if let (Some(a), true) = (traffic::address(&s.object), state.good.is_some()) {
            let mut keys = BTreeMap::from([
                ("host".into(), seen.names[0].as_str().into()),
                ("address".into(), a.to_string().into()),
            ]);
            if let Some(p) = traffic::ports(&s.object).first() {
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
                    let count = r.get("count").and_then(Value::as_int).unwrap_or(0) as usize;
                    let s = Start { version, count, run: None, env: vec![], deadline_seconds: None };
                    place::start(c, p, s, |_, _| Ok(())).await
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
                    let keep: Vec<String> = r
                        .get("keep")
                        .and_then(Value::as_list)
                        .unwrap_or_default()
                        .iter()
                        .filter_map(|k| k.as_text().map(str::to_owned))
                        .collect();
                    write(c, |v, tx| {
                        place::clear(v, tx, o, &keep);
                        Ok(())
                    })
                    .await
                }
                "address" => give_address(c, &o.id).await,
                other => refused("Bug", format!("unknown step {other}")),
            }
        })
    }
}

pub async fn give_address(c: &Context, id: &Id) -> Outcome {
    let from = c.db.world.below(u64::from(ADDRESSES)) as u32;
    write(c, |v, tx| {
        let Some(o) = v.object(id) else { return Ok(()) };
        if traffic::address(&o).is_some() {
            return Ok(());
        }
        // Addresses that end in 0 or 255 confuse some programs.
        let all = (0..ADDRESSES).map(|i| Ipv4Addr::from(FIRST_ADDRESS + (from + i) % ADDRESSES));
        let Some(a) = all.filter(|a| !matches!(a.octets()[3], 0 | 255)).find(|a| !v.address_taken(*a)) else {
            return Err(refused("NoAddress", "all service addresses are in use"));
        };
        tx.take_address(a, id);
        let mut new = o.clone();
        set(&mut new.status, "address", a.to_string().into());
        tx.save(Some(&o), &new);
        Ok(())
    })
    .await
}

fn list(c: &[&Copy]) -> Value {
    Value::List(c.iter().map(|c| c.id.as_str().into()).collect())
}
fn stop(c: &[&Copy], why: &str) -> Step {
    change("stop", Value::map([("copies", list(c)), ("why", why.into())]))
}
fn start(version: &str, count: usize) -> Step {
    let r = Value::map([("version", version.into()), ("count", (count as i64).into())]);
    call("start", Effect::Create, Loss::Nothing, r)
}
fn duration(spec: &Value, path: &str, default: u64) -> u64 {
    spec.get(path).and_then(Value::as_text).and_then(units::duration).unwrap_or(default)
}
/// A number or a share of the copies.
pub fn count(v: Option<&Value>, of: usize, up: bool) -> usize {
    match v {
        Some(Value::Int(i)) => *i as usize,
        Some(Value::Text(t)) => match units::share(t) {
            Some(p) if up => (of * p as usize).div_ceil(100),
            Some(p) => of * p as usize / 100,
            None => t.parse().unwrap_or(0),
        },
        _ => 0,
    }
}

/// The whole logic, as a pure function.
fn decide(s: &Subject, seen: &Seen, state: &mut Rollout) -> Step {
    let (o, now) = (&s.object, s.now);
    if seen.copies.iter().any(|c| c.over) {
        let keep = [Some(state.version.as_str()), state.good.as_deref()];
        let keep = Value::List(keep.into_iter().flatten().map(Into::into).collect());
        return change("clear", Value::map([("keep", keep)]));
    }
    let live: Vec<&Copy> = seen.copies.iter().filter(|c| c.live()).collect();
    let stopping = seen.copies.len() - live.len();
    if retiring(s) {
        return match (live.len(), stopping) {
            (0, 0) => Step::Gone,
            (0, n) => wait(60, format!("waits until {n} copies have stopped")),
            _ => {
                let r = Value::map([("copies", list(&live)), ("why", "the service is being deleted".into())]);
                call("delete", Effect::Delete, Loss::Nothing, r)
            }
        };
    }
    if !traffic::ports(o).is_empty() && traffic::address(o).is_none() {
        return call("address", Effect::Create, Loss::Nothing, Value::Null);
    }
    let want = o.spec.get("copies").and_then(Value::as_int).unwrap_or(1) as usize;
    let target = match &seen.version {
        Ok(v) => v.clone(),
        Err((why, later)) => {
            // Keep the copies that there are at full number, with the version they have.
            if let Some(g) = state.good.as_ref().filter(|g| live.len() < want && seen.templates.contains(g)) {
                return start(g, want - live.len());
            }
            return if *later {
                wait(60, why.clone())
            } else {
                failed("CannotStart", why, "correct the object and commit")
            };
        }
    };
    let (new, old): (Vec<&Copy>, Vec<&Copy>) = live.iter().partition(|c| c.version == target);
    if state.version != target {
        let good = state.good.take();
        // Going back to what worked, or starting for the first time, needs no proof.
        let proven = old.is_empty() || good.as_ref() == Some(&target);
        *state = Rollout { version: target.clone(), progress: now, proven, good, ..Rollout::default() };
    }
    let ready_new = new.iter().filter(|c| c.ready).count();
    if ready_new > state.ready {
        state.progress = now;
    }
    state.ready = ready_new;

    if new.len() > want {
        // First those whose node is being emptied, then those that do not serve, then the youngest.
        let mut extra = new.clone();
        extra.sort_by(|a, b| (!a.away, a.ready, &b.id).cmp(&(!b.away, b.ready, &a.id)));
        extra.truncate(new.len() - want);
        // A copy that has to leave its node stays until its replacement serves.
        let moving = new.iter().any(|c| c.away);
        if !moving || ready_new - extra.iter().filter(|c| c.ready).count() >= want {
            let why = if moving { "its node is being emptied" } else { "fewer copies are wanted" };
            return stop(&extra, why);
        }
        if new.iter().all(|c| !c.away || c.ready) {
            let bad = new.iter().find(|c| !c.ready).map_or_else(String::new, |c| c.trouble());
            return wait(30, format!("copies move to another node, and their replacements get ready: {bad}"));
        }
    }
    if old.is_empty() || want == 0 {
        if !old.is_empty() {
            return stop(&old, "scaled to zero");
        }
        if new.len() < want && !(seen.writes && stopping > 0) && !(one_only(s, seen) && stopping > 0) {
            return start(&target, want - new.len());
        }
        let away = new.iter().filter(|c| c.away).count();
        // A disk stays where it is, and so does its copy.
        if away > 0 && !seen.writes && new.len() == want {
            if one_only(s, seen) {
                let all: Vec<&Copy> = new.iter().copied().filter(|c| c.away).collect();
                return stop(&all, "its node is being emptied, and only one may run at a time");
            }
            return start(&target, away);
        }
        if ready_new == want && new.len() == want {
            (state.good, state.proven) = (Some(target), true);
            return Step::Settled { recheck_seconds: 300 };
        }
        let bad = new
            .iter()
            .find(|c| !c.ready)
            .map_or_else(|| "waits until old copies have stopped".into(), |c| c.trouble());
        return wait(60, format!("{ready_new} of {want} copies are ready: {bad}"));
    }
    if one_only(s, seen) {
        return stop(&old, "only one version may run at a time");
    }

    let deadline = duration(&o.spec, "rollout.deadline", 600_000);
    let first_for = duration(&o.spec, "rollout.firstCopyFor", 60_000);
    if state.failed.is_none() {
        let broken = new.iter().find(|c| !c.ready && c.restarts >= STARTS);
        let late =
            now > state.progress.max(seen.up_since) + deadline + if state.proven { 0 } else { first_for };
        let slow = new.iter().find(|c| !c.ready).filter(|_| late);
        state.failed = broken.or(slow).map(|c| c.trouble());
    }
    if let Some(why) = &state.failed {
        // The old copies keep serving, and a lost one is replaced by its own version.
        if let Some(g) = state.good.as_ref().filter(|g| old.len() < want && seen.templates.contains(g)) {
            return start(g, want - old.len());
        }
        let text = format!(
            "the rollout has stopped, {} old copies keep serving. A new copy does not work: {why}",
            old.len()
        );
        return failed(
            "RolloutStopped",
            &text,
            "correct the version or take the change back, and commit. `kermanich logs` shows its output",
        );
    }
    if !state.proven {
        let Some(first) = new.first() else { return start(&target, 1) };
        let healthy = now.saturating_sub(first.ready_since);
        if !first.ready {
            return wait(30, format!("the first new copy has to get ready: {}", first.trouble()));
        }
        if healthy < first_for {
            let left = (first_for - healthy).div_ceil(1000);
            return wait(left, format!("the first new copy has to stay healthy for {left} more seconds"));
        }
        (state.proven, state.progress) = (true, now);
    }
    let extra = count(o.spec.get("maxExtra"), want, true).max(1);
    let least = want.saturating_sub(count(o.spec.get("maxDown"), want, false));
    let ready_old: Vec<&Copy> = old.iter().copied().filter(|c| c.ready).collect();
    let spare = (ready_new + ready_old.len()).saturating_sub(least);
    // Old copies that do not serve go first: nobody misses them. New ones that are not ready yet
    // count as missing, so that they cannot push out old ones that may come back.
    let unready_new = new.len() - ready_new;
    let room = live.len().saturating_sub(least + unready_new);
    let mut go: Vec<&Copy> = old.iter().copied().filter(|c| !c.ready).take(room).collect();
    go.extend(ready_old.iter().take(spare));
    if !go.is_empty() {
        return stop(&go, "replaced by a new version");
    }
    let add = (want - new.len()).min((want + extra).saturating_sub(live.len() + stopping));
    if add > 0 {
        return start(&target, add);
    }
    wait(30, format!("replacing copies: {ready_new} of {want} run the new version"))
}
fn one_only(s: &Subject, seen: &Seen) -> bool {
    seen.writes || s.object.spec.get("oneVersionOnly") == Some(&Value::Bool(true))
}
fn failed(code: &str, text: &str, fix: &str) -> Step {
    Step::Failed(Fault::new(code, text).fix(fix))
}

/// Keeps only what `Copies` shows to people.
pub fn describe(c: &CopyRow, node: &str) -> Value {
    let state = match (&c.stop, c.phase) {
        (Some(_), _) => "Stopping".into(),
        (None, None) => "Assigned".into(),
        (None, Some(p)) => format!("{p:?}"),
    };
    Value::map([
        ("id", c.id.as_str().into()),
        ("version", c.version.as_str().into()),
        ("node", node.into()),
        ("state", state.into()),
        ("ready", c.serves().into()),
        ("address", c.address.map_or(Value::Null, |a| a.to_string().into())),
        ("restarts", i64::from(c.restarts).into()),
        ("exitCode", c.exit_code.map_or(Value::Null, |e| i64::from(e).into())),
        ("reason", c.reason.as_str().into()),
        ("text", c.text.as_str().into()),
        ("lastOutput", c.last_output.as_str().into()),
        ("created", (c.created as i64).into()),
    ])
}
