//! `Route` and `Entry`: what the proxy of a node serves to the outside. And `Telemetry`: where it sends
//! what it saw.
use super::{Context, Controller, aws, moving, next, one_role, own, refused, retiring, set, wait};
use crate::routes;
use kermanich_model::{State, Value};
use kermanich_proto::{
    BoxFuture, Fault,
    engine::{Next, Outcome, Perform, Reading, Step, Subject},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub struct Routes;
#[derive(Debug, Serialize, Deserialize)]
pub struct Seen {
    /// Hash of what the proxy has to serve, or why that is not known yet.
    digest: Result<String, String>,
    /// Hash of what it serves now. `None`: no node is connected, so nobody knows.
    served: Option<String>,
    refused: Option<String>,
    /// What this installation signs for it.
    own: own::Need,
}
impl Controller for Routes {
    const KIND: &'static str = "Route";
    type Seen = Seen;
    fn look<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<Seen, Reading>> {
        Box::pin(async move {
            let v = c.db.view();
            let digest = routes::digest(&v, &s.object);
            let (served, refused) = c.nodes.route(s.object.id.as_str());
            let own = own::look(&v, &s.object, s.now);
            Ok(Seen { digest, served, refused, own })
        })
    }
    fn next(&self, s: &Subject, seen: Seen) -> Next {
        if retiring(s) {
            // Once the object is gone the next picture for the proxy no longer has it.
            return next(s, own::end(&seen.own).unwrap_or(Step::Gone));
        }
        let before = s.object.status.get("served").and_then(Value::as_text);
        let digest = match seen.digest {
            Ok(d) => d,
            Err(why) => return next(s, wait(60, why)),
        };
        // What was served before a restart is believed until a node says something else.
        let served = seen.served.as_deref().or(before);
        let settled = served == Some(digest.as_str());
        let step = match seen.refused {
            Some(why) if served != Some(digest.as_str()) => Step::Failed(
                Fault::new(
                    "EdgeRefused",
                    format!("the proxy cannot serve this and goes on with what it had: {why}"),
                )
                .fix("correct the route and commit"),
            ),
            // The page comes first. It is there already, with a certificate that each machine signs itself.
            _ if settled => match own::next(&seen.own) {
                Ok(step) => step,
                Err(at) => {
                    let left = at.saturating_sub(s.now) / 1000;
                    Step::Settled { recheck_seconds: left.clamp(1, 600) as u32 }
                }
            },
            _ => wait(60, "waits until the proxy serves it"),
        };
        let mut n = next(s, step);
        if settled {
            set(&mut n.status, "served", digest.into());
        }
        set(&mut n.status, "certificate", own::status(&seen.own));
        n
    }
    fn act<'a>(&'a self, c: &'a Context, p: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(own::act(c, p))
    }
}

pub struct Entries;
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SeenEntry {
    /// The machines, if a load balancer needs them.
    places: Vec<aws::entry::Place>,
    /// Where the addresses that move are.
    spots: Vec<moving::Spot>,
    routes: bool,
    /// A list from an older release that does not count yet.
    not_yet: Option<String>,
}
impl Controller for Entries {
    const KIND: &'static str = "Entry";
    const CHILDREN: &'static [&'static str] = &[
        aws::entry::GROUP,
        aws::entry::BALANCER,
        aws::entry::TARGETS,
        aws::entry::LISTENER,
        aws::entry::RULE,
    ];
    type Seen = SeenEntry;
    fn look<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<Self::Seen, Reading>> {
        Box::pin(async {
            let not_yet = routes::not_yet(&c.db.view());
            Ok(match aws::is_class(&s.object) {
                true => SeenEntry { places: aws::entry::look(c), not_yet, ..SeenEntry::default() },
                false => SeenEntry {
                    not_yet,
                    spots: moving::spots(c),
                    routes: c.db.view().of_kind("Route").iter().any(|r| r.state != State::Retiring),
                    ..SeenEntry::default()
                },
            })
        })
    }
    fn next(&self, s: &Subject, seen: Self::Seen) -> Next {
        let not_yet = seen.not_yet.clone();
        let mut n = self.steps(s, seen);
        if not_yet.is_some() || n.status.get("allow").is_some() {
            set(&mut n.status, "allow", not_yet.map_or(Value::Null, Value::Text));
        }
        n
    }
    fn act<'a>(&'a self, _: &'a Context, _: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async { refused("Bug", "an Entry has no steps") })
    }
}
impl Entries {
    fn steps(&self, s: &Subject, seen: SeenEntry) -> Next {
        if aws::is_class(&s.object) {
            return aws::entry::decide(s, &seen.places);
        }
        if let Some(n) = moving::decide(s, &seen.spots, seen.routes) {
            return n;
        }
        let step = if retiring(s) { Step::Gone } else { Step::Settled { recheck_seconds: 3600 } };
        let mut n = next(s, step);
        n.connection = Some(one_role(BTreeMap::new()));
        n
    }
}

/// The nodes hear of it with everything else for the proxy (`traffic::edge`).
pub struct Telemetries;
impl Controller for Telemetries {
    const KIND: &'static str = "Telemetry";
    type Seen = ();
    fn look<'a>(&'a self, _: &'a Context, _: &'a Subject) -> BoxFuture<'a, Result<(), Reading>> {
        Box::pin(async { Ok(()) })
    }
    fn next(&self, s: &Subject, (): ()) -> Next {
        next(s, if retiring(s) { Step::Gone } else { Step::Settled { recheck_seconds: 3600 } })
    }
    fn act<'a>(&'a self, _: &'a Context, _: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async { refused("Bug", "a Telemetry has no steps") })
    }
}

/// `upkeep` looks at it all the time.
pub struct Upkeeps;
impl Controller for Upkeeps {
    const KIND: &'static str = "Upkeep";
    type Seen = ();
    fn look<'a>(&'a self, _: &'a Context, _: &'a Subject) -> BoxFuture<'a, Result<(), Reading>> {
        Box::pin(async { Ok(()) })
    }
    fn next(&self, s: &Subject, (): ()) -> Next {
        next(s, if retiring(s) { Step::Gone } else { Step::Settled { recheck_seconds: 3600 } })
    }
    fn act<'a>(&'a self, _: &'a Context, _: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async { refused("Bug", "an Upkeep has no steps") })
    }
}

/// `alerts` looks at it all the time.
pub struct Alerts;
impl Controller for Alerts {
    const KIND: &'static str = "Alert";
    type Seen = ();
    fn look<'a>(&'a self, _: &'a Context, _: &'a Subject) -> BoxFuture<'a, Result<(), Reading>> {
        Box::pin(async { Ok(()) })
    }
    fn next(&self, s: &Subject, (): ()) -> Next {
        next(s, if retiring(s) { Step::Gone } else { Step::Settled { recheck_seconds: 3600 } })
    }
    fn act<'a>(&'a self, _: &'a Context, _: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async { refused("Bug", "an Alert has no steps") })
    }
}
