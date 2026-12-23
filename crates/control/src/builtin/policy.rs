//! `NetworkPolicy`: nodes get its meaning with their network state (`network.rs`). Here it only says
//! whether its ends exist.
use super::{Context, Controller, done, next, retiring, wait};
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

pub use kermanich_types::policy::check;
