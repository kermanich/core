//! `Workflow`, `TargetSet` and `Promotion`: descriptions that other parts of the core carry out.
//! There is nothing to make, so being read is all it takes to be ready.
use super::{Context, Controller, next, retiring, service, set};
use crate::{db::PromotedRow, promote::stopped};
use kermanich_model::{Object, Value, units};
use kermanich_proto::{
    BoxFuture, Fault,
    change::Phase,
    engine::{Next, Outcome, Perform, Reading, Step, Subject},
};
use std::collections::BTreeSet;

pub struct Recipes<const N: usize>;
pub const KINDS: [&str; 3] = ["Workflow", "TargetSet", "Promotion"];

impl<const N: usize> Controller for Recipes<N> {
    const KIND: &'static str = KINDS[N];
    type Seen = Option<PromotedRow>;
    fn look<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<Self::Seen, Reading>> {
        Box::pin(async { Ok(c.db.view().row::<PromotedRow>(s.object.id.as_str())) })
    }
    fn next(&self, s: &Subject, seen: Self::Seen) -> Next {
        if retiring(s) {
            return next(s, Step::Gone);
        }
        let Some(r) = seen else { return next(s, Step::Settled { recheck_seconds: 3600 }) };
        let step = if stopped(r.phase) && r.phase != Phase::Done {
            let text = format!("run {} stopped. {}", r.run, r.text);
            let again =
                format!("commit a version that works, or `kermanich workflow run {}`", s.object.label());
            Step::Failed(Fault::new("Stopped", text).fix(again))
        } else {
            Step::Settled { recheck_seconds: 3600 }
        };
        let mut n = next(s, step);
        let run = [
            ("id", r.run.as_str().into()),
            ("home", r.home.as_str().into()),
            ("phase", format!("{:?}", r.phase).into()),
            ("step", r.step.as_str().into()),
            ("text", r.text.as_str().into()),
        ];
        set(&mut n.status, "run", Value::map(run));
        n
    }
    fn act<'a>(&'a self, _: &'a Context, _: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async {
            Outcome::Refused { fault: Fault::new("Bug", "there is nothing to do"), permanent: true }
        })
    }
}

type Problems = Vec<(String, String)>;
fn bad(path: impl Into<String>, what: impl Into<String>) -> (String, String) {
    (path.into(), what.into())
}
/// What a definition cannot say about `Workflow`, `TargetSet` and the rollout of a `Service`.
/// `written` is the spec without defaults.
pub fn problems(o: &Object, written: &Value) -> Problems {
    match o.kind.as_str() {
        "Workflow" => {
            kermanich_types::workflow::check(&o.spec).into_iter().map(|p| (p.path, p.what)).collect()
        }
        "TargetSet" => groups(o),
        "Service" => service(o, written),
        _ => vec![],
    }
}
fn groups(o: &Object) -> Problems {
    let mut out = vec![];
    let (mut names, mut folders) = (BTreeSet::new(), BTreeSet::new());
    let list = o.spec.get("groups").and_then(Value::as_list).unwrap_or_default();
    if list.is_empty() {
        out.push(bad("spec.groups", "needs at least one group"));
    }
    for (i, g) in list.iter().enumerate() {
        if !names.insert(g.get("name").and_then(Value::as_text).unwrap_or_default()) {
            out.push(bad(format!("spec.groups.{i}.name"), "is used twice"));
        }
        let targets = g.get("targets").and_then(Value::as_list).unwrap_or_default();
        if targets.is_empty() {
            out.push(bad(format!("spec.groups.{i}.targets"), "needs at least one folder"));
        }
        for t in targets.iter().filter_map(Value::as_text) {
            let parts = t.trim_matches('/').split('/');
            if t.is_empty() || parts.clone().any(|p| p.is_empty() || p == "." || p == "..") {
                out.push(bad(format!("spec.groups.{i}.targets"), format!("`{t}` is no folder")));
            } else if !folders.insert(t.trim_matches('/')) {
                out.push(bad(format!("spec.groups.{i}.targets"), format!("`{t}` is there twice")));
            }
        }
    }
    out
}
fn service(o: &Object, written: &Value) -> Problems {
    let mut out = vec![];
    let one_only = service::one_only(o);
    let int = |p: &str| o.spec.get(p).and_then(Value::as_int);
    if o.spec.get("scale").is_some_and(|s| *s != Value::Null) {
        if written.get("copies").is_some() {
            out.push(bad("spec.scale", "and `copies` exclude each other. Take `copies` out"));
        }
        if int("scale.min") > int("scale.max") {
            out.push(bad("spec.scale.min", "is more than `max`"));
        }
        if one_only && int("scale.max") > Some(1) {
            let why = "must be 1: only one copy may run, because of `oneVersionOnly`";
            out.push(bad("spec.scale.max", why));
        }
    }
    let steps = o.spec.get("rollout.steps").and_then(Value::as_list).unwrap_or_default();
    let mut last = 0;
    for (i, s) in steps.iter().enumerate() {
        match s.as_text().and_then(units::share) {
            Some(p) if p > last && p < 100 => last = p,
            Some(_) => {
                out.push(bad(
                    format!("spec.rollout.steps.{i}"),
                    "must be more than the step before, and below 100%",
                ));
            }
            None => out.push(bad(format!("spec.rollout.steps.{i}"), "must be a share such as 5%")),
        }
    }
    if one_only && !steps.is_empty() {
        out.push(bad("spec.rollout.steps", "need two versions at once, and this service allows only one"));
    }
    for (i, c) in o.spec.get("rollout.checks").and_then(Value::as_list).into_iter().flatten().enumerate() {
        let max = c.get("errorRate.max").and_then(Value::as_text);
        if max.is_some_and(|m| service::millionths(m).is_none()) {
            out.push(bad(format!("spec.rollout.checks.{i}.errorRate.max"), "must be a share such as 0.5%"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::new_object;
    fn found(kind: &str, yaml: &str) -> Vec<String> {
        let v = kermanich_file::parse("t", yaml.as_bytes()).unwrap().remove(0).value;
        let id = || kermanich_model::Id::from_parts(1, 1);
        let o = new_object(id(), kind, id(), "x", v.clone(), 1);
        problems(&o, &v).into_iter().map(|(p, w)| format!("{p} {w}")).collect()
    }
    #[test]
    fn mistakes_are_found_in_the_plan() {
        let s = "rollout: {steps: [5%, 25%], checks: [{errorRate: {max: 0.5%}}]}";
        assert_eq!(found("Service", s), Vec::<String>::new());
        for (yaml, what) in [
            ("rollout: {steps: [25%, 5%]}", "steps.1 must be more"),
            ("rollout: {steps: [100%]}", "below 100%"),
            ("rollout: {steps: [3]}", "a share such as"),
            ("rollout: {checks: [{errorRate: {max: low}}]}", "errorRate.max must"),
            ("{copies: 2, scale: {min: 1, max: 3}}", "exclude each other"),
            ("scale: {min: 4, max: 3}", "more than `max`"),
            ("{oneVersionOnly: true, rollout: {steps: [5%]}}", "only one"),
        ] {
            let f = found("Service", yaml).join("\n");
            assert!(f.contains(what), "{yaml}: {f}");
        }
        assert!(
            found("TargetSet", "groups: [{name: a, targets: [x]}, {name: a, targets: [x, ../y]}]").len() == 3
        );
        assert!(!found("Workflow", "steps: [{id: a, wait: 5m}]").is_empty());
    }
}
