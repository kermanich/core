//! `kermanich connect`: from the computer of a person to one port of a copy, over the core and the agent. No port is
//! opened to the network, and no rule of a NetworkPolicy has to be loosened for it.
//!
//! Prior art: `kubectl port-forward` (kubernetes `staging/src/k8s.io/kubectl/pkg/cmd/portforward`) goes to one pod
//! and dies with it. Here every connection looks for a copy that works, so a rollout only ends those that were open.
use crate::db::View;
use kermanich_model::{Object, Value};
use kermanich_proto::Fault;
use std::collections::BTreeMap;

/// What the audit calls it.
pub const WHAT: &str = "connected from outside";
/// A browser opens many connections. One entry stands for all that a person opens in this time.
pub const ONE_ENTRY_MS: u64 = 10 * 60 * 1000;

/// Numbers that callers use, and those on which a container listens.
fn ports(o: &Object) -> BTreeMap<u16, u16> {
    let number = |v: &Value| v.as_int().and_then(|n| u16::try_from(n).ok()).filter(|n| *n > 0);
    let containers = o.spec.get("pod.containers").and_then(Value::as_map).into_iter().flatten();
    let own: BTreeMap<String, u16> = containers
        .filter_map(|(_, c)| c.get("ports")?.as_map())
        .flatten()
        .filter_map(|(name, n)| Some((name.clone(), number(n)?)))
        .collect();
    let mut out = BTreeMap::new();
    for p in o.spec.get("ports").and_then(Value::as_list).into_iter().flatten() {
        let to =
            p.get("to").and_then(|t| t.as_text().and_then(|t| own.get(t).copied()).or_else(|| number(t)));
        if let (Some(port), Some(to)) = (p.get("port").and_then(number), to) {
            out.insert(port, to);
        }
    }
    if out.is_empty() {
        out.extend(own.values().map(|n| (*n, *n)));
    }
    out
}

/// The object whose copies answer, the port that callers use, and that of the container. A database has its copies
/// in an object of its own.
pub fn end(v: &View, o: &Object, wanted: Option<u16>) -> Result<(Object, u16, u16), Fault> {
    let mut all = vec![o.clone()];
    all.extend(v.children(&o.id));
    let mut with: Vec<(Object, BTreeMap<u16, u16>)> = all
        .into_iter()
        .filter(|x| !v.copies(&x.id).is_empty())
        .map(|x| (ports(&x), x))
        .map(|(p, x)| (x, p))
        .collect();
    with.retain(|x| !x.1.is_empty());
    let label = o.label();
    let Some((of, ports)) = with.into_iter().next() else {
        return Err(Fault::new("NoPort", format!("{label} has no copy here that listens on a port")).fix(
            format!("kermanich why {label}. What runs outside of the installation is not reached this way"),
        ));
    };
    let list = || ports.keys().map(u16::to_string).collect::<Vec<_>>().join(", ");
    match wanted {
        Some(p) => match ports.get(&p).copied().or_else(|| ports.values().find(|n| **n == p).copied()) {
            Some(n) => Ok((of, p, n)),
            None => Err(Fault::new("NoPort", format!("{label} has no port {p}. It has {}", list()))),
        },
        None if ports.len() == 1 => {
            let (p, n) = ports.iter().next().map(|(p, n)| (*p, *n)).expect("there is one");
            Ok((of, p, n))
        }
        None => {
            Err(Fault::new("NoPort", format!("{label} has several ports: {}", list()))
                .fix("add --port <number>"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kermanich_model::{Id, Origin, State};
    fn blank() -> Object {
        Object {
            id: Id::fresh(),
            kind: String::new(),
            definition: String::new(),
            namespace: Id::fresh(),
            name: String::new(),
            owner: None,
            origin: Origin::default(),
            spec: Value::Null,
            spec_version: 1,
            status: Value::Null,
            engine_state: Value::Null,
            state: State::Wanted,
            conditions: vec![],
            revision: 0,
            created: 0,
        }
    }
    #[test]
    fn names_of_ports_lead_to_numbers() {
        let mut o = Object { kind: "Service".into(), name: "shop".into(), ..blank() };
        o.spec = Value::from_json(&serde_json::json!({
            "ports": [{"port": 80, "to": "http"}, {"port": 9000, "to": 9001}, {"port": 7, "to": "nobody"}],
            "pod": {"containers": {"main": {"ports": {"http": 8080, "admin": 9001}}}}
        }));
        assert_eq!(ports(&o), [(80, 8080), (9000, 9001)].into());
        o.spec = Value::from_json(
            &serde_json::json!({"pod": {"containers": {"main": {"ports": {"http": 8080}}}}}),
        );
        assert_eq!(ports(&o), [(8080, 8080)].into());
    }
}
