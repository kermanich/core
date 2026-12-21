//! Which machines, copies and permissions a node needs to know: a pure function of one snapshot.
//!
//! Every node gets the same picture. A node that knew less could not refuse on behalf of the other
//! side, and with one picture there is one answer to "why was this refused?".
use crate::{
    db::{CopyRow, NodeRow, View},
    nodes::{self, MachineRow},
    refs, traffic,
};
use kermanich_model::{Id, Object, State, Value};
use kermanich_proto::{
    network::{Allow, CopyAt, End, NameEntry, NetworkState, Peer},
    node::{Hello, Role},
};
use std::collections::{BTreeMap, BTreeSet};

/// Where a rule was written, for people.
fn line(v: &View, o: &Object, path: &str) -> String {
    format!("{} in {}: {path}", o.label(), v.path(&o.namespace))
}
fn workload(o: &Object) -> bool {
    crate::builtin::is_workload(&o.kind)
}

/// What a text such as `Service/shop` or `Postgres/orders` leads to: the workloads behind it, with
/// the ports of their containers.
fn behind(v: &View, o: &Object, seen: &mut BTreeSet<Id>, out: &mut BTreeSet<(Id, Option<u16>, bool)>) {
    if !seen.insert(o.id.clone()) {
        return;
    }
    if workload(o) {
        let mut ports: BTreeMap<String, (u16, bool)> = BTreeMap::new();
        for t in v.templates(&o.id).iter().filter_map(|t| v.template(&o.id, t)) {
            let main = t.containers.into_iter().filter(|c| c.role == Role::Main);
            ports.extend(main.flat_map(|c| c.ports).map(|p| (p.name, (p.number, p.udp))));
        }
        for (_, _, to, _) in traffic::ports(o) {
            if let Some((n, udp)) = ports.get(&to) {
                out.insert((o.id.clone(), Some(*n), *udp));
            }
        }
        return;
    }
    // An add-on is reached through the parts it consists of.
    v.children(&o.id).iter().for_each(|c| behind(v, c, seen, out));
}
pub(crate) fn targets(v: &View, namespace: &Id, label: &str) -> BTreeSet<(Id, Option<u16>, bool)> {
    let mut out = BTreeSet::new();
    if let Some(o) = v.named(namespace, label) {
        behind(v, &o, &mut BTreeSet::new(), &mut out);
    }
    out
}
fn text<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)?.as_text()
}

/// Whether this address leads to the program: that of the service, or of one of its copies.
fn is_at(v: &View, o: &Object, at: std::net::Ipv4Addr) -> bool {
    traffic::address(o) == Some(at)
        || v.copies(&o.id)
            .iter()
            .any(|c| c.address == Some(at) || c.slot.as_ref().is_some_and(|s| s.address == at))
}
/// Everything that is allowed. Order says nothing, so the list is sorted.
pub fn allows(v: &View, now: u64) -> Vec<Allow> {
    let mut out: BTreeSet<Allow> = BTreeSet::new();
    let mut add = |from: End, to: (Id, Option<u16>, bool), because: String| {
        out.insert(Allow { from, to: End::Workload(to.0), port: to.1, udp: to.2, because });
    };
    let all: Vec<Object> = v.objects().filter(|o| o.state != State::Retiring).collect();
    for o in all.iter().filter(|o| workload(o)) {
        // Copies of one workload may talk to each other.
        let me = End::Workload(o.id.clone());
        for udp in [false, true] {
            add(me.clone(), (o.id.clone(), None, udp), line(v, o, "copies of the same program"));
        }
        for (path, label) in refs::uses(&o.kind, &o.spec) {
            for to in targets(v, &o.namespace, &label) {
                add(me.clone(), to, line(v, o, &path));
            }
        }
    }
    for o in all.iter().filter(|o| o.kind == "Route") {
        for (path, label) in refs::uses(&o.kind, &o.spec) {
            for to in targets(v, &o.namespace, &label) {
                add(End::Edge, to, line(v, o, &path));
            }
        }
    }
    // The program of an add-on that configures it, such as the Postgres engine, runs beside the core.
    for o in all.iter().filter(|o| !workload(o) && !v.child_ids(&o.id).is_empty()) {
        for to in targets(v, &o.namespace, &o.label()) {
            add(End::Nodes, to, line(v, o, "its engine"));
        }
    }
    // Spans go from the proxy of each machine to a service here, if that is where they are kept.
    for t in all.iter().filter(|o| o.kind == "Telemetry") {
        let place = traffic::tracing(&t.spec).ok().flatten();
        let Some(at) = place.and_then(|t| t.host.parse().ok()) else { continue };
        for o in all.iter().filter(|o| workload(o) && is_at(v, o, at)) {
            for to in targets(v, &o.namespace, &o.label()) {
                add(End::Nodes, to, line(v, t, "spec.alsoSend.0.to"));
            }
        }
    }
    for o in all.iter().filter(|o| o.kind == "NetworkPolicy") {
        let list = o.spec.get("allow").and_then(Value::as_list).unwrap_or_default();
        for (i, a) in list.iter().enumerate() {
            if text(a, "until").and_then(day).is_some_and(|end| end <= now) {
                continue;
            }
            let because = line(v, o, &format!("spec.allow.{i}"));
            let port = a.get("port").and_then(Value::as_int).and_then(|p| u16::try_from(p).ok());
            let udp = text(a, "protocol") == Some("udp");
            let end = |k: &str| ends(v, o, a.get(k).unwrap_or(&Value::Null));
            let home = v.path(&o.namespace);
            let own = |e: &End| match e {
                End::Workload(id) => v.object(id).is_some_and(|w| below(&home, &v.path(&w.namespace))),
                _ => false,
            };
            // `any` means everything that this policy may decide about.
            let mine = |l: Vec<End>| match l[..] {
                [End::AnyWorkload] if home != "/" => {
                    let l = all.iter().filter(|w| workload(w)).map(|w| End::Workload(w.id.clone()));
                    l.filter(own).collect()
                }
                _ => l,
            };
            let (from, to) = (end("from"), mine(end("to")));
            // Who receives decides. A way out of the installation is the business of who calls.
            let leaves = |e: &End| matches!(e, End::Outside | End::Addresses(_));
            let from = if to.iter().any(leaves) { mine(from) } else { from };
            for from in from {
                for to in to.iter().filter(|t| home == "/" || own(if leaves(t) { &from } else { t })).cloned()
                {
                    let because = because.clone();
                    out.insert(Allow { from: from.clone(), to, port, udp, because });
                }
            }
        }
    }
    // Nobody closed these, so everything goes on as before there were policies.
    let closed = closed(v);
    for o in all.iter().filter(|o| workload(o)) {
        let path = v.path(&o.namespace);
        if closed.covers(&path) {
            continue;
        }
        let me = End::Workload(o.id.clone());
        let because = format!("no NetworkPolicy covers {path}");
        for udp in [false, true] {
            let mut open = |from: End, to: End| {
                out.insert(Allow { from, to, port: None, udp, because: because.clone() });
            };
            for from in [End::AnyWorkload, End::Outside, End::Nodes, End::Edge] {
                open(from, me.clone());
            }
            open(me.clone(), End::Outside);
        }
    }
    let mut seen = BTreeSet::new();
    // One reason is enough for each way.
    out.into_iter().filter(|a| seen.insert((a.from.clone(), a.to.clone(), a.port, a.udp))).collect()
}
/// One end of a written rule. An end that leads nowhere allows nothing.
fn ends(v: &View, policy: &Object, end: &Value) -> Vec<End> {
    match end.as_text() {
        Some("outside") => return vec![End::Outside],
        Some("any") => return vec![End::AnyWorkload],
        Some(label) => {
            let to = targets(v, &policy.namespace, label);
            let ids: BTreeSet<Id> = to.into_iter().map(|t| t.0).collect();
            // A program without ports has no target and can still be the calling end.
            let own = v.named(&policy.namespace, label).filter(workload).map(|o| o.id);
            return ids
                .into_iter()
                .chain(own)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .map(End::Workload)
                .collect();
        }
        None => {}
    }
    if let Some(path) = text(end, "namespace") {
        let in_it = |o: &Object| workload(o) && below(path, &v.path(&o.namespace));
        return v.all_objects().into_iter().filter(in_it).map(|o| End::Workload(o.id)).collect();
    }
    let list = end.get("addresses").and_then(Value::as_list).unwrap_or_default();
    list.iter().filter_map(|a| Some(End::Addresses(a.as_text()?.into()))).collect()
}
/// Milliseconds since 1970 of the end of a day such as `2027-03-31`.
pub fn day(s: &str) -> Option<u64> {
    let mut p = s.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, d) = (p.next()??, p.next()??, p.next()??);
    if p.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) || y < 1970 {
        return None;
    }
    // Days from civil, with the year starting in March.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d - 1 - 719_468;
    Some((days as u64 + 1) * 86_400_000)
}
pub(crate) fn below(above: &str, path: &str) -> bool {
    path == above || path.starts_with(&format!("{}/", above.trim_end_matches('/')))
}
/// Where connections without a permission are refused.
pub struct Closed {
    /// Namespaces with a policy of their own, with everything below them. So nobody closes the programs of
    /// others, and nobody opens them.
    policies: BTreeSet<String>,
    default: bool,
    /// Namespaces with a policy that only reports. It lifts the default, never another policy.
    lifted: BTreeSet<String>,
}
impl Closed {
    pub fn by_policy(&self, path: &str) -> bool {
        self.policies.iter().any(|c| below(c, path))
    }
    pub fn covers(&self, path: &str) -> bool {
        self.by_policy(path) || self.default && !self.lifted.iter().any(|c| below(c, path))
    }
    fn anywhere(&self) -> bool {
        self.default || !self.policies.is_empty()
    }
}
pub fn closed(v: &View) -> Closed {
    let mut c = Closed { policies: BTreeSet::new(), default: v.closed_by_default(), lifted: BTreeSet::new() };
    for o in v.of_kind("NetworkPolicy").iter().filter(|o| o.state != State::Retiring) {
        let list = if text(&o.spec, "mode") == Some("report") { &mut c.lifted } else { &mut c.policies };
        list.insert(v.path(&o.namespace));
    }
    c
}

fn peer(m: &MachineRow, h: &Hello, lasting: Vec<std::net::Ipv4Addr>) -> Option<Peer> {
    (!h.tunnel_key.is_empty()).then(|| Peer {
        node: m.node.clone(),
        name: m.name.clone(),
        key: h.tunnel_key.clone(),
        endpoint: h.endpoint,
        address: m.address,
        lasting,
    })
}
/// The same for all nodes; `for_node` takes out what one does not need.
pub fn picture(v: &View, installation: &str, now: u64) -> NetworkState {
    let copies: Vec<CopyRow> =
        v.rows::<CopyRow>("").into_iter().filter(|c| !c.is_over() && !c.is_finished()).collect();
    let hellos: BTreeMap<Id, Hello> =
        v.rows::<NodeRow>("").into_iter().map(|n| (n.hello.node.clone(), n.hello)).collect();
    let mut lasting: BTreeMap<&Id, Vec<std::net::Ipv4Addr>> = BTreeMap::new();
    for c in copies.iter().filter(|c| c.phase.is_some()) {
        if let Some(s) = &c.slot {
            lasting.entry(&c.node).or_default().push(s.address);
        }
    }
    let mut machines = nodes::machines(v);
    machines.sort_by(|a, b| a.node.cmp(&b.node));
    let peers: Vec<Peer> = machines
        .iter()
        .filter_map(|m| peer(m, hellos.get(&m.node)?, lasting.remove(&m.node).unwrap_or_default()))
        .collect();
    let at = |c: &CopyRow| {
        let address = c.slot.as_ref().map(|s| s.address).or(c.address)?;
        Some(CopyAt { copy: c.id.clone(), node: c.node.clone(), address, workload: c.workload.clone() })
    };
    let mut names: Vec<NameEntry> = vec![];
    for c in copies.iter().filter(|c| c.serves()) {
        let Some(s) = &c.slot else { continue };
        let Some(o) = v.object(&c.workload) else { continue };
        let name = format!("{}.{}", s.name, traffic::names(v, &o, installation)[0]);
        names.push(NameEntry { name, addresses: vec![s.address] });
    }
    names.extend(crate::builtin::domain::names(v, installation));
    names.sort_by(|a, b| a.name.cmp(&b.name));
    let enforce = closed(v).anywhere();
    NetworkState {
        revision: v.revision(),
        enforce,
        packet_size: hellos.values().map(|h| h.packet_size).filter(|p| *p > 0).min().unwrap_or(0),
        peers,
        copies: copies.iter().filter_map(at).collect(),
        allows: if enforce { allows(v, now) } else { vec![] },
        names,
        host: None,
        on_purpose_empty: false,
    }
}
pub fn for_node(mut s: NetworkState, node: &Id) -> NetworkState {
    s.peers.retain(|p| p.node != *node);
    s.on_purpose_empty = s.peers.is_empty() && s.copies.is_empty() && s.allows.is_empty();
    s
}
/// Why one program may or may not connect to another, for `why`.
pub fn explain(v: &View, from: &Object, to: &Object, now: u64) -> Result<Vec<String>, String> {
    if !closed(v).anywhere() {
        return Ok(vec!["no NetworkPolicy is there, so every program may reach every other".into()]);
    }
    let goal: BTreeSet<Id> = targets(v, &to.namespace, &to.label()).into_iter().map(|t| t.0).collect();
    let fits = |a: &Allow| {
        let sends = a.from == End::AnyWorkload || a.from == End::Workload(from.id.clone());
        let gets = match &a.to {
            End::Workload(w) => goal.contains(w) || *w == to.id,
            End::AnyWorkload => true,
            _ => false,
        };
        sends && gets
    };
    let found: Vec<String> = allows(v, now)
        .into_iter()
        .filter(fits)
        .map(|a| match a.port {
            Some(p) => format!("port {p}: {}", a.because),
            None => format!("all ports: {}", a.because),
        })
        .collect();
    if found.is_empty() {
        let (f, t) = (from.label(), to.label());
        return Err(format!(
            "{f} may not connect to {t}: no `uses` of {f} names it, and no NetworkPolicy allows it"
        ));
    }
    Ok(found)
}
