//! `Domain` with the class `aws`: a public name on Route 53. Two records are parts of it: one that leads to
//! the balancer, and a mark for people who look into the zone. A third proves the name to the authority that
//! signs the certificate, and stays for the next time.
//!
//! A record is never emptied: while nobody knows where the name leads, the last answer stays. The engine
//! compares before it writes, does not take over a record that somebody else has made, and puts every
//! deletion before the gate. Those limits are the brake.
use super::{child, have, is_class, not_ready, part, retire};
use crate::{
    builtin::{certificate, domain::Seen, next, retiring, set, wait},
    db::View,
};
use kermanich_model::{Object, State, Value};
use kermanich_proto::engine::{Child, Next, Step, Subject};
use serde::{Deserialize, Serialize};

pub const RECORD: &str = "AWS::Route53::RecordSet";

/// Where the name leads: the name of a balancer, and the zone that AWS keeps for its address.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Lead {
    pub address: String,
    pub zone: String,
}
/// What an `Entry` says about itself.
pub fn lead(to: &Object) -> Option<Lead> {
    let text = |k: &str| to.status.get(k)?.as_text().filter(|t| !t.is_empty()).map(str::to_owned);
    Some(Lead { address: text("address")?, zone: text("zone")? })
}
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Memory {
    lead: Option<Lead>,
    /// The last text for the authority, and since when its record is in force.
    proof: Option<String>,
    shown: Option<(String, u64)>,
}

pub fn check(v: &View, o: &Object) -> Vec<(String, String)> {
    let mut bad: Vec<(String, String)> = vec![];
    let mut say = |at: &str, text: String| bad.push((at.into(), text));
    if o.spec.get("visibility").and_then(Value::as_text) != Some("public") {
        say("spec.visibility", "has to be public for the class aws".into());
    }
    let n = crate::builtin::domain::name(o);
    let other = |x: &Object| {
        x.id != o.id
            && (&x.namespace, &x.name) != (&o.namespace, &o.name)
            && is_class(x)
            && x.state != State::Retiring
            && n.is_some()
            && crate::builtin::domain::name(x) == n
    };
    if let Some(x) = v.of_kind("Domain").into_iter().find(other) {
        say("spec.dnsName", format!("already belongs to {} in {}", x.label(), v.path(&x.namespace)));
    }
    bad
}
/// What is wrong with the thing that the name leads to, and with a public name without a class.
pub fn leads(o: &Object, to: Option<&Object>) -> Option<(String, String)> {
    let public = o.spec.get("visibility").and_then(Value::as_text) == Some("public");
    let (at, text) = match to {
        _ if !is_class(o) && !public && o.spec.get("certificate").is_some() => (
            "spec.certificate",
            "is only for public names. The installation signs the others itself: kermanich authority",
        ),
        Some(t) if !is_class(o) && public && t.kind != "Entry" => {
            ("spec.to", "has to be an Entry: callers from outside arrive there, and a Route leads them on")
        }
        Some(t) if is_class(o) && (t.kind != "Entry" || !is_class(t)) => {
            ("spec.to", "has to be an Entry of the class aws, because others have no public address yet")
        }
        _ => return None,
    };
    Some((at.into(), text.into()))
}

/// `proof` is the text for the authority.
pub fn parts(o: &Object, installation: &str, to: &Lead, proof: Option<&str>) -> Vec<Child> {
    let name = crate::builtin::domain::name(o).unwrap_or_default();
    let zone = o.spec.get("aws.zone").cloned().unwrap_or(Value::Null);
    let record = |at: String, kind: &str, more: Vec<(&'static str, Value)>| {
        let all = [("HostedZoneId", zone.clone()), ("Name", Value::text(at)), ("Type", kind.into())];
        Value::map(all.into_iter().chain(more))
    };
    let text = |t: &str, ttl: &str| {
        vec![
            ("TTL", Value::text(ttl)),
            ("ResourceRecords", Value::List(vec![Value::text(format!("\"{t}\""))])),
        ]
    };
    let alias = Value::map([
        ("DNSName", Value::text(to.address.as_str())),
        ("HostedZoneId", Value::text(to.zone.as_str())),
        // With one target there is nothing else to answer.
        ("EvaluateTargetHealth", false.into()),
    ]);
    let mark = format!("kermanich installation={installation} object={}", o.id);
    let mut out = vec![
        part(RECORD, o.name.as_str(), record(name.clone(), "A", vec![("AliasTarget", alias)])),
        part(
            RECORD,
            format!("{}-mark", o.name),
            record(format!("_kermanich.{name}"), "TXT", text(&mark, "300")),
        ),
    ];
    if let Some(p) = proof.filter(|_| certificate::authority(o).is_some()) {
        let spec = record(format!("_acme-challenge.{name}"), "TXT", text(p, "60"));
        out.push(part(RECORD, format!("{}-proof", o.name), spec));
    }
    out
}

pub fn decide(s: &Subject, seen: &Seen) -> Next {
    let o = &s.object;
    let row = seen.certificate.row.as_ref();
    if retiring(s) {
        let step = match retire(s) {
            Step::Gone => certificate::end(row, s.now).unwrap_or(Step::Gone),
            step => step,
        };
        return next(s, step);
    }
    let mut m: Memory = o.engine_state.parse().unwrap_or_default();
    m.lead = seen.lead.clone().or(m.lead);
    if let Some(open) = row.and_then(|r| r.open.as_ref()) {
        m.proof = Some(open.order.proof.clone());
    }
    let missing = if seen.lead.is_none() && m.lead.is_some() {
        Value::text("what it leads to says no address, so the last answer stays")
    } else {
        Value::Null
    };
    let step = match (&seen.taken, &m.lead) {
        _ if seen.foreign => wait(60, "this namespace has no share of the zone: kermanich share zone"),
        (Some(by), _) => wait(30, format!("{by} has this name")),
        (None, None) => wait(10, "what it leads to has no address yet"),
        (None, Some(lead)) => {
            let want = parts(o, &s.installation, lead, m.proof.as_deref());
            if !have(s, &want) {
                Step::Children(want)
            } else if let Some(step) = not_ready(s) {
                step
            } else {
                let proof = child(s, RECORD, &format!("{}-proof", o.name)).and(m.proof.clone());
                if let Some(p) = proof.filter(|p| m.shown.as_ref().is_none_or(|x| x.0 != *p)) {
                    m.shown = Some((p, s.now));
                }
                let shown = m.shown.as_ref().filter(|x| m.proof.as_ref() == Some(&x.0)).map(|x| x.1);
                match certificate::next(o, &seen.certificate, s.now, shown) {
                    Ok(step) => step,
                    Err(x) => certificate::rest(o, row, s.now, x),
                }
            }
        }
    };
    let mut n = next(s, step);
    if let Some(l) = &m.lead {
        set(&mut n.status, "address", Value::text(l.address.as_str()));
    }
    set(&mut n.status, "warning", missing);
    set(&mut n.status, "certificate", certificate::status(&seen.certificate, s.now));
    n.engine_state = Value::from_typed(&m).expect("plain data");
    n
}
