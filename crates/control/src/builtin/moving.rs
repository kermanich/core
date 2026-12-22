//! `Entry` with addresses that move between machines. The core only says which addresses there are and which
//! machines may have them. The machines settle the rest among themselves with VRRP (`node`, `vrrp.rs`), so an
//! address also moves while no core is there. What the core knows about it comes from their reports.
use super::{Context, aws, next, one_role, retiring, set, wait};
use crate::{
    db::{NodeRow, View},
    nodes::{self, MachineRow},
};
use kermanich_model::{Id, Object, State, Value};
use kermanich_proto::{
    engine::{Next, Step, Subject},
    node::{EdgeMachine, MOVES, Moving, MovingAddress, MovingHere, contains},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
};

/// A report that is older says nothing about now.
const RECENT: u64 = 12_000;

fn list(o: &Object) -> &[Value] {
    o.spec.get("addresses").and_then(Value::as_list).unwrap_or_default()
}
fn addresses(o: &Object) -> Vec<IpAddr> {
    list(o).iter().filter_map(|a| a.as_text()?.parse().ok()).collect()
}
fn first_number(o: &Object) -> usize {
    let n = o.spec.get("announce.l2.firstNumber").and_then(Value::as_int);
    n.and_then(|n| usize::try_from(n).ok()).unwrap_or(200)
}
/// What is wrong with it, besides what its definition finds.
pub fn check(v: &View, o: &Object) -> Vec<(String, String)> {
    let mut bad: Vec<(String, String)> = vec![];
    let mut say = |at: &str, text: String| bad.push((at.into(), text));
    let (all, l2) = (list(o), o.spec.get("announce.l2").is_some_and(|x| *x != Value::Null));
    if aws::is_class(o) {
        for k in ["addresses", "announce", "nodes"].iter().filter(|k| o.spec.get(k).is_some()) {
            say(&format!("spec.{k}"), "is not for the class aws, whose load balancer has its own".into());
        }
        return bad;
    }
    match (all.is_empty(), l2) {
        (false, false) => {
            say("spec.announce", "is missing. Without `l2: {}` nobody finds the addresses".into());
        }
        (true, true) => say("spec.addresses", "is missing: there is nothing to announce".into()),
        (true, false) if o.spec.get("nodes").is_some() => {
            say("spec.nodes", "is only for `addresses`".into());
        }
        _ => {}
    }
    if l2 && first_number(o) + all.len() > 256 {
        let text = format!("is too high: with {} addresses the numbers go beyond 255", all.len());
        say("spec.announce.l2.firstNumber", text);
    }
    let own: BTreeMap<IpAddr, String> = v
        .rows::<NodeRow>("")
        .into_iter()
        .flat_map(|n| n.hello.networks.into_iter().map(move |a| (a.0, n.hello.name.clone())))
        .collect();
    let mut seen = BTreeSet::new();
    for (i, a) in all.iter().enumerate() {
        let text = a.as_text().unwrap_or_default();
        let mut no = |why: String| say(&format!("spec.addresses.{i}"), format!("{text} {why}"));
        let Ok(a) = text.parse::<IpAddr>() else {
            no("is no address such as 10.0.0.80 or 2001:db8::80".into());
            continue;
        };
        let odd = match a {
            IpAddr::V4(a) => {
                let shared = a.octets()[0] == 100 && a.octets()[1] & 0xc0 == 64;
                a.is_loopback()
                    || a.is_multicast()
                    || a.is_unspecified()
                    || a.is_broadcast()
                    || a.is_link_local()
                    || shared
            }
            IpAddr::V6(a) => {
                a.is_loopback()
                    || a.is_multicast()
                    || a.is_unspecified()
                    || a.is_unicast_link_local()
                    || a.to_ipv4_mapped().is_some()
            }
        };
        if odd {
            no("cannot be an address for callers".into());
        } else if let Some(m) = own.get(&a) {
            no(format!("is the address of the machine {m} itself. Take one that nobody uses"));
        } else if !seen.insert(a) {
            no("is there twice".into());
        }
    }
    bad
}

/// The one `Entry` whose addresses move, if there is one.
fn entry(v: &View) -> Option<Object> {
    let mut all = v.of_kind("Entry").into_iter();
    all.find(|e| e.state != State::Retiring).filter(|e| !aws::is_class(e) && !addresses(e).is_empty())
}
/// Why a machine takes no addresses, although it could.
fn out(m: &MachineRow, now: u64) -> bool {
    // One that only does not answer us may serve callers all the same. The others hear whether it does.
    m.blocked.is_some() || m.draining(now) || m.dead.is_some()
}
/// The same for all nodes.
pub fn row(v: &View, now: u64) -> Moving {
    let Some(e) = entry(v) else {
        return Moving { revision: v.revision(), on_purpose_empty: true, ..Moving::default() };
    };
    let all = addresses(&e);
    let first = first_number(&e);
    let number = |i: usize| u8::try_from(first + i).unwrap_or(255);
    let labels = e.spec.get("nodes.labels").and_then(Value::as_map).cloned().unwrap_or_default();
    let fits = |m: &MachineRow| {
        labels.iter().all(|(k, x)| m.labels.get(k).map(String::as_str) == x.as_text()) && !m.gone()
    };
    // Only the networks that matter here, so that other cards of a machine change nothing.
    let six = all.iter().any(IpAddr::is_ipv6);
    let matters = |n: &(IpAddr, u8)| {
        all.iter().any(|a| contains(*n, *a))
            || six && matches!(n.0, IpAddr::V6(a) if a.is_unicast_link_local())
    };
    let machine = |m: MachineRow| {
        let hello = v.row::<NodeRow>(m.node.as_str())?.hello;
        hello.features.iter().any(|f| f == MOVES).then(|| EdgeMachine {
            out: out(&m, now),
            node: m.node,
            name: m.name,
            networks: hello.networks.into_iter().filter(matters).collect(),
            macs: hello.macs,
        })
    };
    let fit: Vec<MachineRow> = nodes::machines(v).into_iter().filter(fits).collect();
    // Without its keys a machine has no certificates and does not reach the copies on others. It is still better
    // than nobody.
    let locked: BTreeSet<Id> = fit.iter().filter(|m| m.locked.is_some()).map(|m| m.node.clone()).collect();
    let mut machines: Vec<EdgeMachine> = fit.into_iter().filter_map(machine).collect();
    if machines.iter().any(|m| !m.out && !locked.contains(&m.node)) {
        machines.iter_mut().filter(|m| locked.contains(&m.node)).for_each(|m| m.out = true);
    }
    machines.sort_by(|a, b| a.node.cmp(&b.node));
    Moving {
        revision: v.revision(),
        addresses: all
            .iter()
            .enumerate()
            .map(|(i, a)| MovingAddress { address: *a, number: number(i) })
            .collect(),
        machines,
        preempt: e.spec.get("announce.l2.preempt").and_then(Value::as_bool).unwrap_or(false),
        on_purpose_empty: false,
    }
}

/// What is known about one address.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Spot {
    pub address: IpAddr,
    pub on: Vec<String>,
    /// Machines without it, and why they could not take it.
    pub not: Vec<(String, String)>,
    /// Machines that could have it and have not said anything lately.
    pub silent: Vec<String>,
    pub stranger: Option<String>,
    /// Machines that have it and do not speak with the others, and why.
    pub but: Vec<(String, String)>,
}
impl Spot {
    /// `None`: nobody says so, and not everybody was heard.
    fn known(&self) -> Option<&str> {
        match (&self.on[..], self.silent.is_empty()) {
            ([], false) => None,
            ([], true) => Some(""),
            (l, _) => Some(&l[0]),
        }
    }
    pub fn nowhere(&self) -> bool {
        self.known() == Some("")
    }
    fn why(&self) -> String {
        let l: Vec<String> = self.not.iter().map(|(n, w)| format!("{n}: {w}")).collect();
        match l.is_empty() {
            true => "no machine has a network with it".into(),
            false => l.join("; "),
        }
    }
}
pub fn spots(c: &Context) -> Vec<Spot> {
    let (v, now) = (c.db.view(), c.db.world.now());
    let row = row(&v, now);
    let live: BTreeMap<Id, Vec<MovingHere>> =
        c.nodes.each(|id, l| (id.clone(), l.pulse.moving.clone())).into_iter().collect();
    let recent = |n: &Id| c.nodes.last_pulse(n).is_some_and(|t| t + RECENT > now);
    let spot = |a: &MovingAddress| {
        let mut s =
            Spot { address: a.address, on: vec![], not: vec![], silent: vec![], stranger: None, but: vec![] };
        for m in &row.machines {
            let here = live.get(&m.node).filter(|_| recent(&m.node));
            match here.and_then(|l| l.iter().find(|h| h.address == a.address)) {
                Some(h) => {
                    s.stranger = s.stranger.take().or(h.stranger.clone());
                    match h.holds {
                        true => {
                            s.but.extend((!h.but.is_empty()).then(|| (m.name.clone(), h.but.clone())));
                            s.on.push(m.name.clone());
                        }
                        false if h.why.is_empty() => {}
                        false => s.not.push((m.name.clone(), h.why.clone())),
                    }
                }
                None if !m.out && m.networks.iter().any(|n| contains(*n, a.address)) => {
                    s.silent.push(m.name.clone());
                }
                None => {}
            }
        }
        s
    };
    row.addresses.iter().map(spot).collect()
}

/// What a person should know. Key, text and what to do.
pub fn trouble(all: &[Spot]) -> Vec<(String, String, String)> {
    let mut out = vec![];
    for s in all {
        let a = s.address;
        if s.nowhere() {
            let text = format!("the address {a} is on no machine, so callers do not get in");
            out.push((format!("address:{a}"), text, "kermanich why Entry/<name>".into()));
        }
        if s.on.len() == 1 && !s.but.is_empty() {
            // The text of the machine is not sent to anybody, only shown by `why`.
            let text = format!("{} has the address {a} and cannot say so to the others", s.on[0]);
            let next = "let VRRP (protocol 112) out of that machine: kermanich why Entry/<name>";
            out.push((format!("address:{a}/mute"), text, next.into()));
        }
        if s.on.len() > 1 {
            let text = format!(
                "{} have the address {a} at the same time: they do not hear each other",
                s.on.join(" and ")
            );
            let next = "let VRRP (protocol 112, to 224.0.0.18 and ff02::12) through between them";
            out.push((format!("address:{a}/twice"), text, next.into()));
        }
        if let Some(m) = &s.stranger {
            let text = format!("somebody else in the network uses the address {a}: {m}");
            let next = "find the device with this hardware address, or take another address";
            out.push((format!("address:{a}/stranger"), text, next.into()));
        }
    }
    out
}

/// `None`: this `Entry` has no addresses.
pub fn decide(s: &Subject, all: &[Spot], routes: bool) -> Option<Next> {
    if retiring(s) || aws::is_class(&s.object) || addresses(&s.object).is_empty() {
        return None;
    }
    let before = |a: &IpAddr| {
        let l = s.object.status.get("addresses")?.as_map()?;
        l.get(&a.to_string()).cloned()
    };
    let mut places = BTreeMap::new();
    let mut waits = vec![];
    for p in all {
        // Nobody says anything new, so what was last known stands.
        let on = p.known().map(Value::text).or_else(|| before(&p.address)).unwrap_or_else(|| Value::text(""));
        if on.as_text() == Some("") {
            waits.push(match p.silent.is_empty() {
                true => format!("{} is on no machine. {}", p.address, p.why()),
                false => format!("{}: nobody has said yet that it is there", p.address),
            });
        }
        places.insert(p.address.to_string(), on);
    }
    // Without a route no proxy runs, and an address that leads nowhere helps nobody.
    let step = match waits.is_empty() || !routes {
        true => Step::Settled { recheck_seconds: 15 },
        false => wait(5, waits.join(". ")),
    };
    let mut warnings: Vec<String> = trouble(all).into_iter().map(|t| t.1).collect();
    warnings
        .extend(all.iter().flat_map(|p| &p.but).map(|(n, w)| format!("{n}: {w}")).collect::<BTreeSet<_>>());
    if !routes {
        warnings = vec!["there is no Route yet, so no machine takes the addresses".into()];
    }
    let mut n = next(s, step);
    set(&mut n.status, "addresses", Value::Map(places));
    let warning = if warnings.is_empty() { Value::Null } else { Value::text(warnings.join(". ")) };
    set(&mut n.status, "warning", warning);
    n.connection = Some(one_role(BTreeMap::new()));
    Some(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spot(on: &[&str], not: &[&str], silent: &[&str]) -> Spot {
        let own = |l: &[&str]| l.iter().map(|x| (*x).to_owned()).collect();
        Spot {
            address: "10.0.0.80".parse().unwrap(),
            on: own(on),
            not: not.iter().map(|n| ((*n).into(), "the proxy does not answer".into())).collect(),
            silent: own(silent),
            stranger: None,
            but: vec![],
        }
    }
    #[test]
    fn silence_is_not_the_same_as_nobody() {
        assert!(spot(&[], &["m1", "m2"], &[]).nowhere());
        let s = spot(&[], &["m1"], &["m2"]);
        assert!(!s.nowhere() && s.known().is_none(), "m2 may have it");
        assert_eq!(spot(&["m1"], &[], &["m2"]).known(), Some("m1"));
        let t = trouble(&[spot(&["m1", "m2"], &[], &[])]);
        assert!(t.len() == 1 && t[0].1.contains("m1 and m2"), "{t:?}");
        let mut s = spot(&["m1"], &[], &[]);
        assert!(trouble(std::slice::from_ref(&s)).is_empty());
        s.stranger = Some("02:00:00:00:00:07".into());
        assert!(trouble(&[s])[0].1.contains("02:00:00:00:00:07"));
    }
}
