//! What nodes get to know about services and routes: pure functions of one store snapshot.
use crate::{
    compile::domain,
    db::{CopyRow, View},
    rollout::RolloutRow,
    routes,
};
use kermanich_model::{Id, Object, State, Value, units};
use kermanich_proto::{
    node::{Edge, EdgeHost, EdgeRule, Part, Role, Service, ServicePort, Services, Target, Tracing},
    secrets::{PlacedCopy, VersionRef},
};
use std::{collections::BTreeMap, net::Ipv4Addr};

pub fn names(v: &View, o: &Object, installation: &str) -> Vec<String> {
    vec![format!("{}.{}", o.name, domain(&v.path(&o.namespace), installation))]
}
pub fn address(o: &Object) -> Option<Ipv4Addr> {
    o.status.get("address")?.as_text()?.parse().ok()
}
/// Ports by name, as callers see them. A port without a name is called like its protocol.
pub fn ports(o: &Object) -> Vec<(String, u16, String, String)> {
    let text = |p: &Value, k: &str| p.get(k).and_then(Value::as_text).map(str::to_owned);
    let list = o.spec.get("ports").and_then(Value::as_list).unwrap_or_default();
    list.iter()
        .filter_map(|p| {
            let protocol = text(p, "protocol").unwrap_or_else(|| "tcp".into());
            let name = text(p, "name").unwrap_or_else(|| protocol.clone());
            Some((name, p.get("port")?.as_int()?.try_into().ok()?, text(p, "to")?, protocol))
        })
        .collect()
}

pub fn services(v: &View, installation: &str) -> Services {
    let mut objects = v.of_kind("Service");
    objects.extend(v.of_kind("StatefulService"));
    objects.extend(v.of_kind("NodeService"));
    let mut out = Vec::new();
    for o in &objects {
        let Some(address) = address(o) else { continue };
        let copies = v.copies(&o.id);
        let serving: Vec<&CopyRow> = copies.iter().filter(|c| c.serves()).collect();
        // The number behind the name of a port may differ between versions.
        let mut numbers: BTreeMap<&str, BTreeMap<String, u16>> = BTreeMap::new();
        for c in &serving {
            numbers.entry(&c.version).or_insert_with(|| {
                let t = v.template(&o.id, &c.version);
                let main = t.into_iter().flat_map(|t| t.containers).find(|c| c.role == Role::Main);
                main.into_iter().flat_map(|m| m.ports).map(|p| (p.name, p.number)).collect()
            });
        }
        let target = |c: &CopyRow, to: &str| {
            Some(Target {
                copy: c.id.clone(),
                address: c.slot.as_ref().map(|s| s.address).or(c.address)?,
                port: *numbers[c.version.as_str()].get(to)?,
                version: c.version.clone(),
                node: Some(c.node.clone()),
            })
        };
        let ports: Vec<ServicePort> = ports(o)
            .into_iter()
            .map(|(_, port, to, protocol)| ServicePort {
                port,
                udp: protocol == "udp",
                targets: serving.iter().filter_map(|c| target(c, &to)).collect(),
                protocol,
            })
            .collect();
        let scaled = o.spec.get("copies") == Some(&Value::Int(0));
        let no_targets_because = match () {
            () if !serving.is_empty() => None,
            () if o.state == State::Retiring => Some("the service is being deleted".into()),
            () if scaled => Some("scaled to zero".into()),
            () if copies.iter().any(|c| c.stop.is_some()) => Some("all copies are being replaced".into()),
            () => None,
        };
        out.push(Service {
            id: o.id.clone(),
            names: names(v, o, installation),
            address,
            ports,
            no_targets_because,
            split: split(v, o, &serving),
            same_node_only: o.kind == "NodeService",
        });
    }
    // A service without an address is too new to be called by anyone.
    let on_purpose_empty = objects.iter().all(|o| address(o).is_none());
    Services { revision: v.revision(), on_purpose_empty, services: out }
}

/// Do enough copies serve, so that a bad version can do without traffic?
pub fn enough(good: usize, want: usize) -> bool {
    good > 0 && good * 4 >= want
}
/// The shares that a rollout ordered. Empty: all copies get the same.
fn split(v: &View, o: &Object, serving: &[&CopyRow]) -> Vec<Part> {
    let Some(r) = v.row::<RolloutRow>(o.id.as_str()) else { return vec![] };
    if r.split.iter().any(|p| p.weight.is_some()) {
        let weight = |p: &crate::rollout::Part| p.weight.unwrap_or(0);
        return r.split.iter().map(|p| Part { version: p.version.clone(), weight: weight(p) }).collect();
    }
    let Some(bad) = &r.avoid else { return vec![] };
    let mut good: BTreeMap<&str, u32> = BTreeMap::new();
    for c in serving.iter().filter(|c| c.version != *bad) {
        *good.entry(&c.version).or_default() += 1;
    }
    let now = serving.iter().map(|c| c.ready_since).max().unwrap_or(0);
    let want = crate::builtin::service::wanted(v, o, now);
    if !enough(good.values().sum::<u32>() as usize, want) || serving.iter().all(|c| c.version != *bad) {
        return vec![];
    }
    let part = |(v, n): (&str, u32)| Part { version: v.into(), weight: n };
    good.into_iter().map(part).chain([Part { version: bad.clone(), weight: 0 }]).collect()
}

/// Rules of a route in the order they were written.
pub fn rules(v: &View, o: &Object) -> Result<Vec<EdgeRule>, String> {
    let empty = Value::Null;
    let mut all: Vec<&Value> =
        o.spec.get("rules").and_then(Value::as_list).unwrap_or_default().iter().collect();
    if o.spec.get("to").is_some() {
        all.push(&o.spec);
    }
    let mut out = Vec::new();
    for r in all {
        let to = r.get("to").unwrap_or(&empty).as_text().unwrap_or_default();
        let s = v.named(&o.namespace, to).ok_or_else(|| format!("{to} does not exist"))?;
        let ports = ports(&s);
        let port = match r.get("port").and_then(Value::as_text) {
            Some(n) => {
                ports.iter().find(|p| p.0 == n).ok_or_else(|| format!("{to} has no port named `{n}`"))?
            }
            None if ports.len() == 1 => &ports[0],
            None => return Err(format!("{to} has {} ports, so the route must name one", ports.len())),
        };
        let time = r.get("timeout").and_then(Value::as_text).and_then(units::duration).unwrap_or(60_000);
        out.push(EdgeRule {
            path: r.get("match.path").and_then(Value::as_text).unwrap_or("/").into(),
            service: s.id,
            port: port.1,
            timeout_ms: time.min(u32::MAX.into()) as u32,
            namespace: None,
        });
    }
    Ok(out)
}
pub fn edge(v: &View) -> Edge {
    let entry = routes::entry(v);
    let port = |k: &str, d| {
        entry.as_ref().and_then(|e| e.spec.get(k)?.as_int()).and_then(|p| p.try_into().ok()).unwrap_or(d)
    };
    Edge {
        revision: v.revision(),
        http_port: port("httpPort", 80),
        https_port: port("httpsPort", 443),
        hosts: routes::edge_hosts(v, None),
        allow: entry.as_ref().and_then(routes::in_force),
        tracing: v
            .of_kind("Telemetry")
            .iter()
            .filter(|t| t.state != State::Retiring)
            .find_map(|t| tracing(&t.spec).ok().flatten()),
        roots: crate::builtin::own::roots(v),
        proofs: crate::builtin::certificate::proofs(v),
    }
}
/// Only a machine that takes requests from outside gets the keys of certificates. The others keep the routes:
/// callers inside use them, and then see a certificate that the machine has signed itself.
/// To give every machine every key, let this be true for all.
pub fn may_have_keys(v: &View, m: &crate::nodes::MachineRow) -> bool {
    let entry = routes::entry(v);
    // A balancer of a cloud reaches all.
    !m.gone()
        && entry.is_none_or(|e| crate::builtin::aws::is_class(&e) || crate::builtin::moving::fits(&e, m))
}
/// Which machine gets the key of which certificate: exactly those that are served.
pub fn keys(v: &View) -> Vec<PlacedCopy> {
    let served = edge(v).hosts.into_iter().flat_map(|h| h.certificates).map(|c| (c.holder().clone(), c.what));
    let served: std::collections::BTreeSet<_> = served.collect();
    if served.is_empty() {
        return vec![];
    }
    let machines = crate::nodes::machines(v).into_iter().filter(|m| may_have_keys(v, m));
    let nodes: Vec<Id> = machines.map(|m| m.node).collect();
    let one = |((holder, what), node): (&(Id, VersionRef), &Id)| PlacedCopy {
        copy: holder.clone(),
        node: node.clone(),
        secrets: vec![what.clone()],
        identity: None,
        audiences: vec![],
        workload: String::new(),
    };
    served.iter().flat_map(|w| nodes.iter().map(move |n| (w, n))).map(one).collect()
}
/// What a `Telemetry` says about spans. `None`: they go nowhere.
pub fn tracing(spec: &Value) -> Result<Option<Tracing>, (&'static str, String)> {
    let share = spec.get("traces.sample").and_then(Value::as_text).unwrap_or("100%");
    let sample = crate::builtin::service::millionths(share)
        .ok_or_else(|| ("spec.traces.sample", "is no share such as 10% or 0.1%".to_owned()))?;
    let places = spec.get("alsoSend").and_then(Value::as_list).unwrap_or_default();
    if places.len() > 1 {
        return Err(("spec.alsoSend", "has more than one place, and that is not supported yet".into()));
    }
    let Some(p) = places.first().filter(|_| sample > 0) else { return Ok(None) };
    let to = p.get("to").and_then(Value::as_text).unwrap_or_default();
    let http = p.get("protocol").and_then(Value::as_text) == Some("http");
    Tracing::at(to, http, sample as u32).map(Some).map_err(|e| ("spec.alsoSend.0.to", e))
}
pub fn digest(h: &EdgeHost) -> String {
    Value::from_typed(h).expect("plain data").digest()
}
pub type Routes = BTreeMap<String, String>;
/// For each route the hash of all in which it has a part.
pub fn digests(hosts: &[EdgeHost]) -> Routes {
    let mut all: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for h in hosts {
        h.route.split(',').for_each(|id| all.entry(id).or_default().push(digest(h)));
    }
    let one = |l: Vec<String>| match l.as_slice() {
        [d] => d.clone(),
        more => Value::from(more.join(" ")).digest(),
    };
    all.into_iter().map(|(id, l)| (id.to_owned(), one(l))).collect()
}
/// Everything that a machine says it has in force: the routes, and the answers for authorities.
pub fn in_force(e: &Edge) -> Routes {
    let proofs = e.proofs.iter().map(|p| (proof(&p.token), String::new()));
    digests(&e.hosts).into_iter().chain(proofs).collect()
}
/// Under this name a machine that has taken over a picture is known to answer for the token.
pub fn proof(token: &str) -> String {
    format!("proof:{token}")
}
pub fn volume_orders(v: &View, node: &Id) -> Vec<crate::db::VolumeRow> {
    v.rows::<crate::db::VolumeRow>("").into_iter().filter(|r| r.node == *node).collect()
}
