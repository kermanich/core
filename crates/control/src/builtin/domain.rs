//! `Domain`: one more name inside the installation. Nodes get it with their network state and answer it
//! themselves. The oldest object keeps a name that two of them want.
use super::*;
use crate::db::View;
use kermanich_proto::network::NameEntry;
use serde::Deserialize;
use std::net::Ipv4Addr;

pub struct Domains;

#[derive(Debug, Serialize, Deserialize)]
pub struct Seen {
    /// Who has the name, if it is another one.
    taken: Option<String>,
    address: Option<Ipv4Addr>,
}
fn name(o: &Object) -> Option<String> {
    let n = o.spec.get("dnsName")?.as_text()?.trim_end_matches('.').to_ascii_lowercase();
    valid(&n).then_some(n)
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
fn owner(v: &View, n: &str) -> Option<Object> {
    let mut all: Vec<Object> = v.of_kind("Domain");
    all.retain(|o| o.state != State::Retiring && name(o).as_deref() == Some(n));
    all.into_iter().min_by(|a, b| a.id.cmp(&b.id))
}
fn address(v: &View, o: &Object) -> Option<Ipv4Addr> {
    let to = v.named(&o.namespace, o.spec.get("to")?.as_text()?)?;
    to.status.get("address")?.as_text()?.parse().ok()
}
/// What the nodes answer.
pub fn names(v: &View) -> Vec<NameEntry> {
    let mut out: Vec<NameEntry> = vec![];
    for o in v.of_kind("Domain") {
        let Some(n) = name(&o) else { continue };
        if owner(v, &n).is_some_and(|x| x.id == o.id)
            && let Some(a) = address(v, &o)
        {
            out.push(NameEntry { name: n, addresses: vec![a] });
        }
    }
    out
}

impl Controller for Domains {
    const KIND: &'static str = "Domain";
    type Seen = Seen;
    fn look<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<Seen, Reading>> {
        Box::pin(async move {
            let (v, o) = (c.db.view(), &s.object);
            let by = name(o).and_then(|n| owner(&v, &n)).filter(|x| x.id != o.id);
            let taken = by.map(|x| format!("{} in {}", x.label(), v.path(&x.namespace)));
            Ok(Seen { taken, address: address(&v, o) })
        })
    }
    fn next(&self, s: &Subject, seen: Seen) -> Next {
        if retiring(s) {
            return next(s, Step::Gone);
        }
        let step = match (&seen.taken, seen.address) {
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
    fn act<'a>(&'a self, _: &'a Context, _: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async { done() })
    }
}
