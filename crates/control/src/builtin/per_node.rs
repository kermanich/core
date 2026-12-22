//! `NodeService`: one copy on every node that matches.
//!
//! Compared with Kubernetes 1218fe6f, pkg/controller/daemon/update.go (`rollingUpdate`): the same two
//! ways to replace a copy. Different: the first node goes alone, and a node that is being emptied
//! loses this copy last.
use super::{
    Context, Controller, call, change, ids, next, one_role, place,
    place::{Copy, Start},
    refused, retiring, set, wait, write,
};
use crate::{compile::compile, nodes, traffic};
use kermanich_model::{Id, Loss, Object, Value, units};
use kermanich_proto::{
    BoxFuture, Fault,
    engine::{Effect, Next, Outcome, Perform, Reading, Step, Subject},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const STARTS: u32 = 3;

pub struct PerNode;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    version: Result<String, (String, bool)>,
    copies: Vec<Copy>,
    /// Nodes that match and are not lost.
    nodes: Vec<Place>,
    names: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Place {
    node: Id,
    name: String,
    /// Takes new copies.
    open: bool,
    /// It takes no programs, and this service has not asked for such machines. What runs there stays until
    /// there is a new version: Kubernetes does the same for a taint with `NoSchedule`.
    #[serde(default)]
    closed: bool,
    /// It is being emptied, and nothing else runs on it any more.
    empty: bool,
    /// Why another copy does not fit there.
    #[serde(default)]
    full: Option<String>,
    /// It fits once the copy that is there has gone.
    #[serde(default)]
    instead: bool,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Wave {
    version: String,
    /// The first copy has been healthy long enough.
    proven: bool,
}
fn matches(o: &Object, labels: &BTreeMap<String, String>) -> bool {
    let want = o.spec.get("nodes.labels").and_then(Value::as_map).into_iter().flatten();
    want.into_iter().all(|(k, x)| labels.get(k).map(String::as_str) == x.as_text())
}

/// Whether a copy of it belongs on this machine, as far as labels and closing say.
pub fn belongs(o: &Object, m: &nodes::MachineRow) -> bool {
    let also = o.spec.get("nodes.alsoClosed").and_then(Value::as_bool).unwrap_or(false);
    m.dead.is_none() && (also || m.closed.is_none()) && matches(o, &m.labels)
}

impl Controller for PerNode {
    const KIND: &'static str = "NodeService";
    type Seen = Seen;
    fn look<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<Seen, Reading>> {
        Box::pin(async move {
            let (v, o, now) = (c.db.view(), &s.object, c.db.world.now());
            let same_kind = |w: &Id| *w == o.id || v.object(w).is_some_and(|x| x.kind == "NodeService");
            let also = o.spec.get("nodes.alsoClosed").and_then(Value::as_bool).unwrap_or(false);
            let (compiled, copies) = (compile(&v, o, &c.installation), Copy::all(&v, &o.id, now));
            let place = |m: nodes::MachineRow| {
                let open = m.open(now).is_ok();
                let here = copies.iter().filter(|c| c.node.as_ref() == Some(&m.node) && !c.over);
                let here: Vec<Id> = here.map(|c| c.id.clone()).collect();
                let t = compiled.as_ref().ok().filter(|_| open);
                let full = t.and_then(|t| place::full(c, o, t, Some(&m.node), &here, now));
                Place {
                    closed: m.closed.is_some() && !also,
                    open,
                    empty: m.draining(now) && nodes::on(&v, &m.node).iter().all(|c| same_kind(&c.workload)),
                    instead: full.as_ref().is_some_and(|f| !f.instead.is_empty()),
                    full: full.map(|f| f.why),
                    node: m.node,
                    name: m.name,
                }
            };
            let all = nodes::machines(&v).into_iter();
            let has =
                |m: &nodes::MachineRow| copies.iter().any(|c| c.live() && c.node.as_ref() == Some(&m.node));
            let all = all.filter(|m| also || m.closed.is_none() || has(m));
            let all = all.filter(|m| m.state != nodes::NodeState::Lost && matches(o, &m.labels));
            Ok(Seen {
                nodes: all.map(place).collect(),
                version: compiled.map(|c| c.template.version).map_err(|b| (b.text, b.later)),
                copies,
                names: traffic::names(&v, o, &c.installation),
            })
        })
    }
    fn next(&self, s: &Subject, seen: Seen) -> Next {
        let o = &s.object;
        let mut state: Wave = o.engine_state.parse().unwrap_or_default();
        let step = decide(s, &seen, &mut state);
        let mut n = next(s, step);
        n.engine_state = Value::from_typed(&state).expect("plain data");
        let ready = seen.copies.iter().filter(|c| c.ready).count() as i64;
        for (k, x) in [
            ("nodes", (seen.nodes.len() as i64).into()),
            ("ready", ready.into()),
            ("version", state.version.as_str().into()),
        ] {
            set(&mut n.status, k, x);
        }
        set(&mut n.status, "names", Value::List(seen.names.iter().map(|x| x.as_str().into()).collect()));
        if let (Some(a), true) = (traffic::address(o), state.proven) {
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
                    let Some(node) = r.get("node").and_then(Value::as_text).and_then(Id::parse) else {
                        return refused("Bug", "no node");
                    };
                    let s = Start { version, count: 1, run: None, env: vec![], deadline_seconds: None };
                    place::start_as(c, p, s, None, Some(&node), |_, _| Ok(())).await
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
                    write(c, |v, tx| {
                        place::clear(v, tx, o, &[]);
                        Ok(())
                    })
                    .await
                }
                "address" => super::service::give_address(c, &o.id).await,
                other => refused("Bug", format!("unknown step {other}")),
            }
        })
    }
}
fn copies(c: &[&Copy], why: &str) -> Value {
    let list = Value::List(c.iter().map(|c| c.id.as_str().into()).collect());
    Value::map([("copies", list), ("why", why.into())])
}

fn decide(s: &Subject, seen: &Seen, st: &mut Wave) -> Step {
    let (o, now) = (&s.object, s.now);
    if seen.copies.iter().any(|c| c.over) {
        return change("clear", Value::Null);
    }
    let live: Vec<&Copy> = seen.copies.iter().filter(|c| c.live()).collect();
    if retiring(s) {
        return match (live.len(), seen.copies.len()) {
            (0, 0) => Step::Gone,
            (0, n) => wait(60, format!("waits until {n} copies have stopped")),
            _ => call("delete", Effect::Delete, Loss::Nothing, copies(&live, "the service is being deleted")),
        };
    }
    if !traffic::ports(o).is_empty() && traffic::address(o).is_none() {
        return call("address", Effect::Create, Loss::Nothing, Value::Null);
    }
    let place = |c: &Copy| seen.nodes.iter().find(|p| Some(&p.node) == c.node.as_ref());
    let odd: Vec<&Copy> =
        live.iter().copied().filter(|c| c.reason != "NodeLost" && place(c).is_none_or(|p| p.empty)).collect();
    if !odd.is_empty() {
        return change("stop", copies(&odd, "it does not belong on this node any more"));
    }
    let target = match &seen.version {
        Ok(v) => v.clone(),
        Err((why, true)) => return wait(60, why.clone()),
        Err((why, false)) => {
            return Step::Failed(Fault::new("CannotStart", why).fix("correct the object and commit"));
        }
    };
    if st.version != target {
        *st = Wave { version: target.clone(), proven: false };
    }
    let on =
        |p: &Place| live.iter().copied().filter(|c| c.node.as_ref() == Some(&p.node)).collect::<Vec<_>>();
    let (mut missing, mut outdated, mut done, mut busy, mut full) = (vec![], vec![], vec![], vec![], vec![]);
    let mut last = vec![];
    for p in seen.nodes.iter().filter(|p| !p.empty) {
        let here = on(p);
        let new = here.iter().find(|c| c.version == target);
        let old: Vec<&Copy> = here.iter().copied().filter(|c| c.version != target).collect();
        let leaving = seen.copies.iter().any(|c| c.stopping && c.node.as_ref() == Some(&p.node));
        match new {
            Some(n) if n.ready && old.is_empty() => done.push(*n),
            Some(n) if n.ready => return change("stop", copies(&old, "replaced by a new version")),
            Some(n) => busy.push((p, n.trouble(), n.restarts)),
            None if p.closed => last.extend(old),
            None if !p.open => {}
            None if leaving && replace_first(o) && old.is_empty() => {
                busy.push((p, "the old copy is stopping".into(), 0));
            }
            // One node without room must not keep the others waiting.
            None if p.full.is_some() && old.is_empty() => full.push(p),
            None if p.full.is_some() && !(p.instead && replace_first(o)) && old.iter().any(|c| c.ready) => {
                full.push(p);
            }
            None if old.iter().any(|c| c.ready) => outdated.push((p, old)),
            // Nothing works there, so nothing is lost by going first.
            None if !old.is_empty() => return change("stop", copies(&old, "it does not work")),
            None => missing.push(p),
        }
    }
    let start = |p: &Place| {
        let r = Value::map([("version", target.as_str().into()), ("node", p.node.as_str().into())]);
        call("start", Effect::Create, Loss::Nothing, r)
    };
    let first_for = o.spec.get("firstCopyFor").and_then(Value::as_text).and_then(units::duration);
    let healthy = done.iter().map(|c| now.saturating_sub(c.ready_since)).max().unwrap_or(0);
    // Without an older version there is nothing to lose.
    st.proven |= outdated.is_empty() || healthy >= first_for.unwrap_or(60_000);
    let most = if st.proven {
        super::service::count(o.spec.get("atOnce"), seen.nodes.len(), false).max(1)
    } else {
        1
    };
    if let Some((p, why, _)) = busy.iter().find(|b| b.2 >= STARTS).filter(|_| !outdated.is_empty()) {
        let text = format!("the new version does not work on {}: {why}. No other node changes", p.name);
        return Step::Failed(Fault::new("RolloutStopped", text).fix("correct the version and commit"));
    }
    if let Some(p) = missing.first().filter(|_| outdated.is_empty() || busy.len() < most) {
        return start(p);
    }
    if let Some((p, old)) = outdated.first() {
        if busy.len() >= most || (!st.proven && !done.is_empty()) {
            return wait(10, format!("{} of {} nodes have the new version", done.len(), seen.nodes.len()));
        }
        if replace_first(o) {
            return change("stop", copies(old, "replaced by a new version"));
        }
        return start(p);
    }
    if !last.is_empty() && busy.is_empty() {
        let why = "this machine is closed for programs, and there is a new version";
        return change("stop", copies(&last, why));
    }
    let ready: BTreeSet<&Id> = done.iter().filter_map(|c| c.node.as_ref()).collect();
    match seen.nodes.iter().find(|p| !p.empty && !ready.contains(&p.node)) {
        // On a machine that is being emptied it goes last, and nothing says when the others have gone.
        None if seen.nodes.iter().any(|p| !p.open && !p.empty) => Step::Settled { recheck_seconds: 15 },
        None => Step::Settled { recheck_seconds: 300 },
        Some(p) => {
            let many = format!("{} of {} nodes are ready", done.len(), seen.nodes.len());
            if let Some(f) = full.first() {
                let why = f.full.as_deref().unwrap_or_default();
                let more =
                    if full.len() > 1 { format!(" and {} more", full.len() - 1) } else { String::new() };
                let fix = if f.instead { ". `update: replace` needs no room for a second copy" } else { "" };
                return wait(30, format!("{many}: no room on {}{more}: {why}{fix}", f.name));
            }
            let why = busy.iter().find(|b| b.0.node == p.node).map_or("takes nothing new now", |b| &b.1);
            wait(30, format!("{many}: {} {why}", p.name))
        }
    }
}
fn replace_first(o: &Object) -> bool {
    o.spec.get("update").and_then(Value::as_text) == Some("replace")
}
