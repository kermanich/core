//! Which objects a spec refers to. An entry in `access` gives a right and is not a dependency.
use kermanich_model::{Field, Link, Type, Value};

/// Where the logins for registries are.
pub const LOGINS: &str = "spec.pod.logins.";

/// Path in the spec and reference text such as `Postgres/orders`, in a fixed order.
pub fn uses(kind: &str, spec: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(d) = kermanich_types::get(kind) {
        walk(&d.spec, spec, "spec", &mut out);
    }
    // The records of a public name may not outlive what they lead to.
    if kind == "Domain"
        && spec.get("class").is_some()
        && let Some(to) = spec.get("to").and_then(Value::as_text)
    {
        out.push(("spec.to".into(), to.into()));
    }
    // A certificate cannot be renewed without the one that signs it.
    if kind == "Domain"
        && let Some(a) = spec.get("certificate.authority").and_then(Value::as_text)
        && a.starts_with("Authority/")
    {
        out.push(("spec.certificate.authority".into(), a.into()));
    }
    for (i, u) in spec.get("uses").and_then(Value::as_list).unwrap_or_default().iter().enumerate() {
        if let Some(r) = u.get("ref").and_then(Value::as_text) {
            out.push((format!("spec.uses.{i}.ref"), r.into()));
        }
    }
    for (i, l) in spec.get("pod.logins").and_then(Value::as_list).unwrap_or_default().iter().enumerate() {
        if let Some(l) = l.as_text() {
            out.push((format!("{LOGINS}{i}"), l.into()));
        }
    }
    for (c, x) in spec.get("pod.containers").and_then(Value::as_map).into_iter().flatten() {
        for (k, e) in x.get("env").and_then(Value::as_map).into_iter().flatten() {
            if let Some(r) = e.get("from").and_then(Value::as_text) {
                out.push((format!("spec.pod.containers.{c}.env.{k}.from"), r.into()));
            }
        }
    }
    out
}
fn walk(f: &Field, v: &Value, at: &str, out: &mut Vec<(String, String)>) {
    // Data of any shape, such as a policy, can hold links at any depth.
    if f.links && (matches!(f.shape(), Type::Any) || Link::of(v).is_some()) {
        let mut all = vec![];
        kermanich_model::cloud::links(v, at, &mut all);
        return out.extend(all.into_iter().map(|(p, l)| (p, l.from)));
    }
    match (f.shape(), v) {
        (Type::Ref(_), Value::Text(r)) => out.push((at.into(), r.clone())),
        (Type::List(f), Value::List(l)) => {
            l.iter().enumerate().for_each(|(i, x)| walk(f, x, &format!("{at}.{i}"), out));
        }
        (Type::Map(f), Value::Map(m)) => m.iter().for_each(|(k, x)| walk(f, x, &format!("{at}.{k}"), out)),
        (Type::Object(fields), Value::Map(m)) => {
            for (k, x) in m.iter().filter(|(k, _)| *k != "access") {
                if let Some(f) = fields.get(k) {
                    walk(f, x, &format!("{at}.{k}"), out);
                }
            }
        }
        _ => {}
    }
}
/// `access` entries: who, and as what.
pub fn access(spec: &Value) -> impl Iterator<Item = (&str, &str)> {
    spec.get("access").and_then(Value::as_list).unwrap_or_default().iter().filter_map(|a| {
        Some((a.get("to")?.as_text()?, a.get("role").and_then(Value::as_text).unwrap_or("read")))
    })
}
