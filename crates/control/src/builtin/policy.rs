//! `NetworkPolicy`: nodes get its meaning with their network state (`network.rs`). Here it only says
//! whether its ends exist.
use super::{Context, Controller, done, next, retiring, wait};
use crate::network::{below, day};
use kermanich_model::Value;
use kermanich_proto::{
    BoxFuture,
    engine::{Next, Outcome, Perform, Reading, Step, Subject},
};
use serde::{Deserialize, Serialize};

pub struct Policies;

#[derive(Debug, Serialize, Deserialize)]
pub struct Seen {
    missing: Vec<String>,
    /// A node that goes on with older rules.
    #[serde(default)]
    behind: Option<String>,
}
impl Controller for Policies {
    const KIND: &'static str = "NetworkPolicy";
    type Seen = Seen;
    fn look<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<Seen, Reading>> {
        Box::pin(async move {
            let (v, o) = (c.db.view(), &s.object);
            let rules = o.spec.get("allow").and_then(Value::as_list).unwrap_or_default();
            let ends = rules.iter().flat_map(|r| [r.get("from"), r.get("to")]).flatten();
            let names = ends.filter_map(Value::as_text).filter(|t| t.contains('/'));
            let missing = names.filter(|n| v.named(&o.namespace, n).is_none()).map(str::to_owned);
            Ok(Seen { missing: missing.collect(), behind: c.nodes.behind() })
        })
    }
    fn next(&self, s: &Subject, seen: Seen) -> Next {
        if retiring(s) {
            return next(s, Step::Gone);
        }
        next(
            s,
            match seen.missing.first() {
                Some(m) => wait(60, format!("{m} does not exist, so its rule opens nothing")),
                None if seen.behind.is_some() => {
                    let who = seen.behind.unwrap_or_default();
                    wait(60, format!("a node refused the last rules and still has older ones: {who}"))
                }
                None => Step::Settled { recheck_seconds: 3600 },
            },
        )
    }
    fn act<'a>(&'a self, _: &'a Context, _: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async { done() })
    }
}

/// Mistakes in the rules, with their path. The node refuses a list that it cannot read, so such a
/// thing must not get that far.
pub fn check(spec: &Value, home: &str) -> Vec<(String, String)> {
    let mut out = vec![];
    let space = |r: &Value, k: &str| Some(r.get(k)?.get("namespace")?.as_text()?.to_owned());
    for (i, r) in spec.get("allow").and_then(Value::as_list).unwrap_or_default().iter().enumerate() {
        for k in ["from", "to"] {
            let at = format!("spec.allow.{i}.{k}");
            let Some(e) = r.get(k) else { continue };
            let addresses = e.get("addresses").and_then(Value::as_list);
            let fine = match e.as_text() {
                Some(t) => t == "outside" || t == "any" || t.contains('/'),
                None => e.get("namespace").and_then(Value::as_text).is_some() != addresses.is_some(),
            };
            if !fine {
                out.push((at.clone(), "is no end of a connection. See `explain NetworkPolicy`".into()));
            }
            for (n, a) in addresses.unwrap_or_default().iter().enumerate() {
                if !a.as_text().is_some_and(block) {
                    out.push((format!("{at}.addresses.{n}"), "is no block such as 10.20.0.0/16".into()));
                }
            }
        }
        // Whoever receives a connection allows it. `network::allows` holds to the same.
        if let Some(to) = space(r, "to").filter(|to| !below(home, to)) {
            let text = format!("{to} is not below {home}. A policy there, or in /, opens it");
            out.push((format!("spec.allow.{i}.to"), text));
        }
        if r.get("until").and_then(Value::as_text).is_some_and(|t| day(t).is_none()) {
            out.push((format!("spec.allow.{i}.until"), "is no day such as 2027-03-31".into()));
        }
    }
    out
}
fn block(s: &str) -> bool {
    let Some((a, bits)) = s.split_once('/') else { return false };
    let (Ok(a), Ok(bits)) = (a.parse::<std::net::Ipv4Addr>(), bits.parse::<u32>()) else { return false };
    let host = u32::MAX.checked_shr(bits).unwrap_or(0);
    bits <= 32 && u32::from(a) & host == 0
}
