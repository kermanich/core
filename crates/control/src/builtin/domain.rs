//! `Domain`: one more name inside the installation. Nodes get it with their network state and answer it
//! themselves. The oldest object keeps a name that two of them want.
use super::*;
use crate::{
    db::View,
    outside::{self, Shares},
};
use kermanich_proto::network::NameEntry;
use serde::Deserialize;
use std::net::Ipv4Addr;

pub struct Domains;

#[derive(Debug, Serialize, Deserialize)]
pub struct Seen {
    /// Who has the name, if it is another one.
    pub taken: Option<String>,
    /// Nobody gave this zone to the namespace, or took it away again.
    #[serde(default)]
    pub foreign: bool,
    address: Option<Ipv4Addr>,
    /// Only for public names.
    #[serde(default)]
    pub lead: Option<aws::domain::Lead>,
    #[serde(default)]
    pub certificate: certificate::Need,
}
pub fn name(o: &Object) -> Option<String> {
    let n = o.spec.get("dnsName")?.as_text()?.trim_end_matches('.').to_ascii_lowercase();
    // Only for a certificate: nobody can be answered with "all names".
    let base = n.strip_prefix("*.").filter(|_| is_public(o) && !aws::is_class(o)).unwrap_or(&n);
    valid(base).then_some(n)
}
pub fn valid(n: &str) -> bool {
    let part = |p: &str| {
        (1..=63).contains(&p.len())
            && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !p.starts_with('-')
            && !p.ends_with('-')
    };
    n.len() <= 253 && n.contains('.') && n.split('.').all(part)
}
/// Of those that may have it.
fn owner(v: &View, n: &str, shares: &Shares, installation: &str) -> Option<Object> {
    let mut all: Vec<Object> = v.of_kind("Domain");
    all.retain(|o| o.state != State::Retiring && name(o).as_deref() == Some(n));
    all.retain(|o| outside::named(shares, v, o, n, installation));
    all.into_iter().min_by(|a, b| a.id.cmp(&b.id))
}
fn address(v: &View, o: &Object) -> Option<Ipv4Addr> {
    let to = v.named(&o.namespace, o.spec.get("to")?.as_text()?)?;
    to.status.get("address")?.as_text()?.parse().ok()
}
/// What the nodes answer.
pub fn names(v: &View, installation: &str) -> Vec<NameEntry> {
    let shares = Shares::of(v);
    let mut out: Vec<NameEntry> = vec![];
    for o in v.of_kind("Domain") {
        let Some(n) = name(&o) else { continue };
        // What everybody gets from the DNS outside is not another thing in here.
        if !is_public(&o)
            && owner(v, &n, &shares, installation).is_some_and(|x| x.id == o.id)
            && let Some(a) = address(v, &o)
        {
            out.push(NameEntry { name: n, addresses: vec![a] });
        }
    }
    out
}

impl Controller for Domains {
    const KIND: &'static str = "Domain";
    const CHILDREN: &'static [&'static str] = &[aws::domain::RECORD];
    type Seen = Seen;
    fn look<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<Seen, Reading>> {
        Box::pin(async move {
            let (v, o) = (c.db.view(), &s.object);
            let shares = Shares::of(&v);
            let n = name(o);
            let foreign = n.as_ref().is_some_and(|n| !outside::named(&shares, &v, o, n, &s.installation));
            let by = n.and_then(|n| owner(&v, &n, &shares, &s.installation)).filter(|x| x.id != o.id);
            let taken = by.map(|x| format!("{} in {}", x.label(), v.path(&x.namespace)));
            let public = aws::is_class(o);
            let to = o.spec.get("to").and_then(Value::as_text).filter(|_| public);
            let lead = to.and_then(|t| v.named(&o.namespace, t)).and_then(|t| aws::domain::lead(&t));
            let certificate = certificate::look(c, &v, o, s.now);
            Ok(Seen { taken, foreign, address: address(&v, o), lead, certificate })
        })
    }
    fn next(&self, s: &Subject, seen: Seen) -> Next {
        if aws::is_class(&s.object) {
            return aws::domain::decide(s, &seen);
        }
        let row = seen.certificate.row.as_ref();
        if retiring(s) {
            return next(s, certificate::end(row, s.now).unwrap_or(Step::Gone));
        }
        if is_public(&s.object) {
            return outside(s, &seen);
        }
        let step = match (&seen.taken, seen.address) {
            _ if seen.foreign => wait(60, "this namespace has no share of the zone: kermanich share zone"),
            (Some(by), _) => wait(30, format!("{by} has this name")),
            (None, None) => wait(5, "what it leads to has no address yet"),
            (None, Some(_)) => Step::Settled { recheck_seconds: 60 },
        };
        let mut n = next(s, step);
        if let Some(a) = seen.address {
            set(&mut n.status, "address", a.to_string().into());
        }
        n
    }
    fn act<'a>(&'a self, c: &'a Context, p: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            let name = name(&p.subject.object).unwrap_or_default();
            certificate::act(c, p, &name).await
        })
    }
}
fn is_public(o: &Object) -> bool {
    o.spec.get("visibility").and_then(Value::as_text) == Some("public")
}
/// A public name whose records somebody else keeps. We say where it should lead, and care for the certificate.
fn outside(s: &Subject, seen: &Seen) -> Next {
    let (o, need) = (&s.object, &seen.certificate);
    let step = match &seen.taken {
        _ if seen.foreign => wait(60, "this namespace has no share of the zone: kermanich share zone"),
        Some(by) => wait(30, format!("{by} has this name")),
        None => match certificate::next(o, need, s.now, None) {
            Ok(step) => step,
            Err(x) => certificate::rest(o, need.row.as_ref(), s.now, x),
        },
    };
    let mut n = next(s, step);
    set(&mut n.status, "certificate", certificate::status(need, s.now));
    // For the person who keeps the records.
    if let Some(a) = seen.address {
        set(&mut n.status, "address", a.to_string().into());
    }
    n
}

/// `Authority`: a `Domain` reads it when it needs a certificate.
pub struct Authorities;
impl Controller for Authorities {
    const KIND: &'static str = "Authority";
    type Seen = ();
    fn look<'a>(&'a self, _: &'a Context, _: &'a Subject) -> BoxFuture<'a, Result<(), Reading>> {
        Box::pin(async { Ok(()) })
    }
    fn next(&self, s: &Subject, (): ()) -> Next {
        next(s, if retiring(s) { Step::Gone } else { Step::Settled { recheck_seconds: 3600 } })
    }
    fn act<'a>(&'a self, _: &'a Context, _: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async { refused("Bug", "an Authority has no steps") })
    }
}
