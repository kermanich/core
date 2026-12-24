//! Which machines, copies and permissions a node needs to know: a pure function of one snapshot.
//!
//! Every node gets the same picture. A node that knew less could not refuse on behalf of the other
//! side, and with one picture there is one answer to "why was this refused?".
use crate::{
    builtin::aws::group,
    db::{CopyRow, NodeRow, View},
    nodes::{self, MachineRow},
    refs, traffic,
};
use kermanich_model::{Id, Object, State, Value};
use kermanich_proto::{
    network::{Allow, CopyAt, End, NameEntry, NetworkState, Peer, WayOut, is_host},
    node::{CoreAt, Hello, Role, WAYS_OUT},
};
pub use kermanich_types::policy::{below, day};
use std::collections::{BTreeMap, BTreeSet};

/// Where a rule was written, for people.
fn line(v: &View, o: &Object, path: &str) -> String {
    format!("{} in {}: {path}", o.label(), v.path(&o.namespace))
}
fn workload(o: &Object) -> bool {
    crate::builtin::is_workload(&o.kind)
}

/// What a text such as `Service/shop` or `Postgres/orders` leads to: the workloads behind it, with
/// the ports of their containers. `all`: also those that the workload does not publish.
fn behind(
    v: &View,
    o: &Object,
    all: bool,
    seen: &mut BTreeSet<Id>,
    out: &mut BTreeSet<(Id, Option<u16>, bool)>,
) {
    if !seen.insert(o.id.clone()) {
        return;
    }
    if workload(o) {
        let mut ports: BTreeMap<String, (u16, bool)> = BTreeMap::new();
        for t in v.templates(&o.id).iter().filter_map(|t| v.template(&o.id, t)) {
            let main = t.containers.into_iter().filter(|c| c.role == Role::Main);
            ports.extend(main.flat_map(|c| c.ports).map(|p| (p.name, (p.number, p.udp))));
        }
        let published: BTreeSet<String> = traffic::ports(o).into_iter().map(|p| p.2).collect();
        for (_, (n, udp)) in ports.into_iter().filter(|(name, _)| all || published.contains(name)) {
            out.insert((o.id.clone(), Some(n), udp));
        }
        return;
    }
    // An add-on is reached through the parts it consists of.
    v.children(&o.id).iter().for_each(|c| behind(v, c, all, seen, out));
}
pub(crate) fn targets(v: &View, namespace: &Id, label: &str) -> BTreeSet<(Id, Option<u16>, bool)> {
    let mut out = BTreeSet::new();
    if let Some(o) = v.named(namespace, label) {
        behind(v, &o, false, &mut BTreeSet::new(), &mut out);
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
/// The machines with a core, as the sender of an `Allow`. `End` has no name for them, because an agent that does not know
/// one would refuse the whole picture. So `picture` gives their addresses as if they were copies of a program with this ID.
pub fn cores() -> Id {
    Id::from_parts(0, 0x6b65_726d)
}
/// Ports that a part of an add-on has and does not publish, such as the one where the copy of a database takes orders.
/// They are for its engine alone, which works wherever the core leads.
struct Inner {
    ports: BTreeSet<(u16, bool)>,
    published: BTreeSet<(u16, bool)>,
    because: String,
}
fn inner(v: &View) -> BTreeMap<Id, Inner> {
    let mut out: BTreeMap<Id, Inner> = BTreeMap::new();
    for o in v.objects().filter(|o| !workload(o) && !v.child_ids(&o.id).is_empty()) {
        let of = |all: bool| {
            let mut l = BTreeSet::new();
            behind(v, &o, all, &mut BTreeSet::new(), &mut l);
            l.into_iter().filter_map(|(id, port, udp)| Some((id, (port?, udp)))).collect::<BTreeSet<_>>()
        };
        let published = of(false);
        for (id, port) in of(true).difference(&published) {
            let mine = || published.iter().filter(|p| p.0 == *id).map(|p| p.1).collect();
            let because = || line(v, &o, "its engine");
            let new = || Inner { ports: BTreeSet::new(), published: mine(), because: because() };
            out.entry(id.clone()).or_insert_with(new).ports.insert(*port);
        }
    }
    out
}
/// A rule that people write, or a namespace without rules, opens what is published and never an inner port.
fn without_inner(a: Allow, inner: &BTreeMap<Id, Inner>) -> Vec<Allow> {
    let End::Workload(to) = &a.to else { return vec![a] };
    let Some(i) = inner.get(to).filter(|_| a.from != a.to && a.from != End::Workload(cores())) else {
        return vec![a];
    };
    match a.port {
        Some(p) if i.ports.contains(&(p, a.udp)) => vec![],
        Some(_) => vec![a],
        None => {
            let open = i.published.iter().filter(|p| p.1 == a.udp);
            open.map(|p| Allow { port: Some(p.0), ..a.clone() }).collect()
        }
    }
}
/// `any` as a goal is a range of addresses for an agent. Where that would open an inner port, each program is named.
fn each_goal(v: &View, all: Vec<Allow>) -> Vec<Allow> {
    let inner = inner(v);
    if inner.is_empty() {
        return all;
    }
    let ids: Vec<Id> = v.objects().filter(workload).map(|o| o.id).collect();
    let opens = |a: &Allow| {
        let hits = |p: u16| inner.values().any(|i| i.ports.contains(&(p, a.udp)));
        a.to == End::AnyWorkload && a.port.is_none_or(hits)
    };
    let one = |a: Allow| -> Vec<Allow> {
        if !opens(&a) {
            return vec![a];
        }
        let to = |id: &Id| without_inner(Allow { to: End::Workload(id.clone()), ..a.clone() }, &inner);
        ids.iter().flat_map(to).collect()
    };
    let out: BTreeSet<Allow> = all.into_iter().flat_map(one).collect();
    out.into_iter().collect()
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
    // The program of an add-on that configures it, such as the Postgres engine, runs beside the core that leads.
    // Also for one that is on its way out: the engine still has to end what is in it.
    for o in v.objects().filter(|o| !workload(o) && !v.child_ids(&o.id).is_empty()) {
        let mut parts = BTreeSet::new();
        behind(v, &o, false, &mut BTreeSet::new(), &mut parts);
        for to in parts {
            add(End::Nodes, to, line(v, &o, "its engine"));
        }
    }
    let inner = inner(v);
    for (id, i) in &inner {
        for (port, udp) in &i.ports {
            add(End::Workload(cores()), (id.clone(), Some(*port), *udp), i.because.clone());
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
    let out = out.into_iter().flat_map(|a| without_inner(a, &inner));
    let mut seen = BTreeSet::new();
    // One reason is enough for each way.
    out.filter(|a| seen.insert((a.from.clone(), a.to.clone(), a.port, a.udp))).collect()
}
/// Server and port that a database gives its backups to.
fn keeper(o: &Object) -> Option<(String, u16)> {
    let to = o.spec.get("backup.to").filter(|_| o.kind == "Postgres")?;
    let host = text(to, "endpoint")?.trim_end_matches('.').to_ascii_lowercase();
    let port = to.get("port").and_then(Value::as_int).unwrap_or(443);
    Some((host, u16::try_from(port).ok()?)).filter(|(h, p)| is_host(h) && *p > 0)
}
/// Ways out that follow from what an object says it needs, so that nobody writes them a second time: `backup.to`.
/// They are for its own programs alone, and lead to one port of one server. A database that goes keeps its way until
/// its last program has ended, because that one still sends the end of the log.
pub fn ways_out(v: &View) -> Vec<WayOut> {
    let closed = closed(v);
    let mut out = BTreeSet::new();
    for o in v.objects().filter(|o| o.kind == "Postgres") {
        if !closed.covers(&v.path(&o.namespace)) {
            continue;
        }
        let mut add = |to: Option<(String, u16)>, kinds: &[&str], because: String| {
            let Some((host, port)) = to else { return };
            for c in v.children(&o.id).iter().filter(|c| kinds.contains(&c.kind.as_str())) {
                let (host, because) = (host.clone(), because.clone());
                out.insert(WayOut { from: c.id.clone(), host, port, because });
            }
        };
        add(keeper(&o), &["StatefulService", "Job"], line(v, &o, "spec.backup.to"));
        // A new one reads the backups of the other, where they are. Once it has its content that is over.
        if o.engine_state.get("system").is_some() {
            continue;
        }
        for (_, other) in crate::origin::given(v, &o) {
            add(keeper(&other), &["StatefulService"], line(v, &o, "spec.from"));
        }
    }
    let mut seen = BTreeSet::new();
    out.into_iter().filter(|w| seen.insert((w.from.clone(), w.host.clone(), w.port))).collect()
}
/// What a plan says about it, only where nothing gets out without a permission. `from`: whose backups it begins with.
pub fn new_way_out(v: &View, old: Option<&Object>, new: &Object, from: Option<&Object>) -> Vec<String> {
    let (before, after) = (old.and_then(keeper), keeper(new));
    let reads = from.filter(|_| old.is_none()).and_then(keeper).filter(|r| after.as_ref() != Some(r));
    if before == after && reads.is_none() {
        return vec![];
    }
    let mut out = vec![];
    if after.is_some() || reads.is_some() {
        let all = v.rows::<NodeRow>("").into_iter().map(|n| n.hello);
        let old: Vec<_> = all.filter(|h| !h.features.iter().any(|f| f == WAYS_OUT)).map(|h| h.name).collect();
        if !old.is_empty() {
            let text =
                "too old to open the way to a backup server by itself. Upgrade it, or write a NetworkPolicy";
            out.push(format!("{}: the agent of {} is {text}", new.label(), old.join(", ")));
        }
    }
    if let Some((h, p)) = reads {
        out.push(format!(
            "{}: its programs may connect to {h}, port {p}, until the restore is done",
            new.label()
        ));
    }
    if before == after {
        return out;
    }
    let say = |to: Option<(String, u16)>, how: &str| {
        to.map(|(h, p)| {
            format!("{}: its programs may {how} connect to {h}, port {p} (`backup.to`)", new.label())
        })
    };
    out.extend([say(before, "no longer"), say(after, "now")].into_iter().flatten());
    out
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
///
/// `members`: where the cores are, by the last list that was known: whoever keeps it lets an empty one change nothing. If
/// none was ever known, every machine of the installation counts, or a database could be out of reach for its engine.
/// Nothing but machines ever counts, and what an inner port takes is signed.
pub fn picture(v: &View, members: &[CoreAt], installation: &str, now: u64) -> NetworkState {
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
    let enforce = closed(v).anywhere();
    machines.sort_by(|a, b| a.node.cmp(&b.node));
    let peers: Vec<Peer> = machines
        .iter()
        .filter_map(|m| peer(m, hellos.get(&m.node)?, lasting.remove(&m.node).unwrap_or_default()))
        .collect();
    let at = |c: &CopyRow| {
        let address = c.slot.as_ref().map(|s| s.address).or(c.address)?;
        Some(CopyAt { copy: c.id.clone(), node: c.node.clone(), address, workload: c.workload.clone() })
    };
    let allows = if enforce { each_goal(v, allows(v, now)) } else { vec![] };
    let mut copies_at: Vec<CopyAt> = copies.iter().filter_map(at).collect();
    if allows.iter().any(|a| a.from == End::Workload(cores())) {
        let has_core = |m: &&MachineRow| {
            let hosts = group::hosts(v, &m.node, None);
            members.is_empty() || group::hosts_core(members, m.key.as_ref(), &hosts) == Some(true)
        };
        let as_copy = |m: &MachineRow| {
            let (copy, node) = (m.node.clone(), m.node.clone());
            CopyAt { copy, node, address: m.address, workload: cores() }
        };
        copies_at.extend(machines.iter().filter(has_core).map(as_copy));
    }
    let mut names: Vec<NameEntry> = vec![];
    for c in copies.iter().filter(|c| c.serves()) {
        let Some(s) = &c.slot else { continue };
        let Some(o) = v.object(&c.workload) else { continue };
        let name = format!("{}.{}", s.name, traffic::names(v, &o, installation)[0]);
        names.push(NameEntry { name, addresses: vec![s.address] });
    }
    names.extend(crate::builtin::domain::names(v, installation));
    names.sort_by(|a, b| a.name.cmp(&b.name));
    NetworkState {
        revision: v.revision(),
        enforce,
        packet_size: hellos.values().map(|h| h.packet_size).filter(|p| *p > 0).min().unwrap_or(0),
        peers,
        copies: copies_at,
        allows,
        ways_out: if enforce { ways_out(v) } else { vec![] },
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
