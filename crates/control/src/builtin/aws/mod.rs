//! Base resources whose class is `aws`. Each one describes ordinary `AWS::…` objects as its parts, so that
//! plans, drift, owner marks and the gate treat them like objects from a file. No code here calls AWS:
//! what is real comes from the status of the parts.
pub mod bucket;
pub mod certificate;
pub mod domain;
pub mod entry;
pub mod group;
pub mod volume;

use crate::{cloud, db::View};
use kermanich_model::{Action, Answer, Object, PlanLine, State, Value};
use kermanich_proto::engine::{Child, Step, Subject};

pub const KIND: &str = "aws";
/// True when AWS does the work for this object.
pub fn is_class(o: &Object) -> bool {
    o.spec.get("class").and_then(Value::as_text) == Some(KIND)
}
fn part(kind: &str, name: impl Into<String>, spec: Value) -> Child {
    Child { kind: kind.into(), name: name.into(), spec, shared: false }
}
fn child<'a>(s: &'a Subject, kind: &str, name: &str) -> Option<&'a Object> {
    s.children.iter().find(|c| c.kind == kind && c.name == name)
}
/// Is this part ordered like this, defaults aside?
fn is_there(s: &Subject, w: &Child) -> bool {
    let full = |kind: &str, spec: &Value| kermanich_types::get(kind).and_then(|d| d.check(spec).ok());
    child(s, &w.kind, &w.name).is_some_and(|c| {
        c.state == State::Wanted && (c.spec == w.spec || full(&w.kind, &w.spec) == Some(c.spec.clone()))
    })
}
/// True when exactly these parts are ordered.
fn have(s: &Subject, want: &[Child]) -> bool {
    let same = want.iter().all(|w| is_there(s, w));
    same && s.children.iter().filter(|c| c.state == State::Wanted).count() == want.len()
}
fn not_ready(s: &Subject) -> Option<Step> {
    let c = s.children.iter().find(|c| !c.is_ready())?;
    let why = c.condition("Ready").filter(|r| r.answer != Answer::Yes).map_or("", |r| &r.text);
    Some(super::wait(15, format!("{} is not ready. {why}", c.label()).trim_end().to_owned()))
}
/// The end of an object that consists of parts only: they go first, each past the gate.
fn retire(s: &Subject) -> Step {
    if s.children.iter().any(|c| c.state == State::Wanted) {
        return Step::Children(vec![]);
    }
    match s.children.first() {
        Some(c) => super::wait(15, format!("waits until {} has gone", c.label())),
        None => Step::Gone,
    }
}

/// `{from: Kind/name, field: …}`
fn link(kind: &str, name: &str, field: &str) -> Value {
    let from = ("from", Value::text(format!("{kind}/{name}")));
    if field.is_empty() { Value::map([from]) } else { Value::map([from, ("field", field.into())]) }
}

/// What is wrong with an object of this class, besides what its definition finds.
pub fn check(v: &View, old: Option<&Object>, o: &Object, account: Option<&str>) -> Vec<(String, String)> {
    let mut bad: Vec<(String, String)> = vec![];
    let mut say = |at: &str, text: &str| bad.push((at.into(), text.into()));
    if old.is_some_and(is_class) && !is_class(o) {
        say("spec.class", "cannot be taken away: what callers use would vanish. Remove the object instead");
    }
    if !is_class(o) {
        if o.spec.get(KIND).is_some() {
            say("spec.aws", "is only for the class aws");
        }
        return bad;
    }
    // A core of the release before knows no parts of these kinds.
    if v.format() < 2 {
        say("spec.class", "finish the upgrade first: `kermanich upgrade finish`");
    }
    match account {
        None => say("spec.class", "lives in a cloud, and target.yaml does not say in which account"),
        Some(KIND) => {}
        Some(other) => say("spec.class", &format!("is aws, and the account of this target is of {other}")),
    }
    if !matches!(o.kind.as_str(), "Bucket" | "Volume") && o.spec.get(KIND).is_none() {
        say("spec.aws", "is required for the class aws");
    }
    let more = match o.kind.as_str() {
        "Entry" => entry::check(o),
        "Domain" => domain::check(v, o),
        "Bucket" => bucket::check(o),
        "Volume" => volume::check(old, o),
        _ => vec![],
    };
    more.into_iter().for_each(|(at, text)| say(&at, &text));
    bad
}

/// What an object of the class `aws` will consist of, as far as its files say it.
pub fn parts(o: &Object) -> Vec<Child> {
    match o.kind.as_str() {
        _ if !is_class(o) => vec![],
        group::KIND => group::parts(o, None, &Default::default()),
        "Entry" => entry::parts(o, &[]),
        "Bucket" => bucket::parts(o),
        "Volume" => volume::parts(o),
        "Domain" => domain::parts(o, "", &domain::Lead::default(), Some("")),
        _ => vec![],
    }
}
/// Lines of the plan for parts that do not exist yet, and for what a change of the parent means for them.
pub fn lines(v: &View, old: Option<&Object>, new: &Object) -> Vec<PlanLine> {
    if !is_class(new) {
        return vec![];
    }
    if new.kind == group::KIND {
        return group::lines(v, old, new);
    }
    let have: Vec<String> =
        old.map(|o| v.children(&o.id)).unwrap_or_default().iter().map(Object::label).collect();
    let parts = parts(new);
    let loss = old.filter(|_| new.kind == "Bucket").and_then(|old| bucket::loss(old, new));
    let new_ones = parts.into_iter().map(|c| format!("{}/{}", c.kind, c.name)).filter(|l| !have.contains(l));
    new_ones
        .map(|label| {
            let mut l = PlanLine::new(label, Action::Create);
            l.why = format!("part of {}", new.label());
            l
        })
        .chain(loss)
        .collect()
}
/// Parts of a deleted object that go with it and live in a cloud.
pub fn goes_too(v: &View, o: &Object) -> Vec<Object> {
    v.children(&o.id).into_iter().filter(|c| cloud::in_cloud(&c.kind)).collect()
}
