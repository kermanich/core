//! `Config`: the version is the hash of the content. Its users notice and roll out by themselves.
use super::{Context, Controller, next, one_role, retiring, set};
use crate::compile::config_file;
use kermanich_model::{Object, Value};
use kermanich_proto::{
    BoxFuture, Fault,
    engine::{Next, Outcome, Perform, Reading, Step, Subject},
};
use std::collections::BTreeMap;

pub struct Configs;

pub fn version(o: &Object) -> String {
    let part = |k: &str| o.spec.get(k).cloned().unwrap_or_default();
    Value::List(vec![part("values"), part("files")]).digest()[..12].to_owned()
}
/// What a definition cannot say about the content.
pub fn problems(o: &Object) -> Vec<(String, String)> {
    let mut out = vec![];
    let empty = |k: &str| o.spec.get(k).and_then(Value::as_map).is_none_or(BTreeMap::is_empty);
    if empty("values") && empty("files") && o.spec.get("empty") != Some(&Value::Bool(true)) {
        out.push(("spec".into(), "has no content. If that is meant, write `empty: true`".into()));
    }
    for (n, f) in o.spec.get("files").and_then(Value::as_map).into_iter().flatten() {
        if n.contains('/') || n.starts_with('.') {
            out.push((format!("spec.files.{n}"), "is a file name without folders".into()));
        }
        if let Err(b) = config_file(n, f) {
            out.push((format!("spec.files.{n}"), b.text));
        }
        if references(f.get("data").unwrap_or(&Value::Null)) {
            out.push((
                format!("spec.files.{n}"),
                "`from` inside a file is not supported yet. It comes with build 2".into(),
            ));
        }
    }
    match o.spec.get("values") {
        None | Some(Value::Map(_) | Value::Null) => {}
        Some(_) => out.push(("spec.values".into(), "must be a map".into())),
    }
    out
}
fn references(v: &Value) -> bool {
    match v {
        Value::Map(m) if m.len() == 2 && m.contains_key("from") && m.contains_key("key") => true,
        Value::Map(m) => m.values().any(references),
        Value::List(l) => l.iter().any(references),
        _ => false,
    }
}

impl Controller for Configs {
    const KIND: &'static str = "Config";
    type Seen = ();
    fn look<'a>(&'a self, _: &'a Context, _: &'a Subject) -> BoxFuture<'a, Result<(), Reading>> {
        Box::pin(async { Ok(()) })
    }
    fn next(&self, s: &Subject, (): ()) -> Next {
        if retiring(s) {
            return next(s, Step::Gone);
        }
        let mut n = next(s, Step::Settled { recheck_seconds: 3600 });
        set(&mut n.status, "version", version(&s.object).into());
        let values = s.object.spec.get("values").and_then(Value::as_map).cloned().unwrap_or_default();
        n.connection = Some(one_role(values));
        n
    }
    fn act<'a>(&'a self, _: &'a Context, _: &'a Perform) -> BoxFuture<'a, Outcome> {
        let fault = Fault::new("Bug", "a Config has no steps");
        Box::pin(async { Outcome::Refused { fault, permanent: true } })
    }
}
