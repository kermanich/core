//! `Secret`: versions and who may have them. The values stay with the courier.
use super::{Context, Controller, call, next, refused, retiring, set};
use crate::refs;
use crate::{
    courier::{reference, version},
    db::CopyRow,
};
use kermanich_model::{Id, Loss, Object, Value};
use kermanich_proto::{
    BoxFuture, Fault,
    engine::{Effect, Next, Outcome, Perform, Reading, Step, Subject},
    secrets::{Recipe, Reply, Request, VersionRef},
};
use serde::{Deserialize, Serialize};

pub struct Secrets;

#[derive(Debug, Serialize, Deserialize)]
pub struct Seen {
    /// `None`: there is no version yet. `Some(false)`: the value is gone.
    exists: Option<bool>,
    /// Copies that still exist and were given any version. One on a node that does not answer counts.
    holders: u64,
    /// What `keepFor` names, while it still exists. A disk in the trash does.
    kept_for: Option<String>,
    /// What else goes with it, if the core knows more than the object says.
    #[serde(default)]
    farewell: Option<String>,
    /// The path of its namespace, for commands that people copy.
    #[serde(default)]
    place: String,
}

pub fn recipes(o: &Object) -> Vec<(String, Recipe)> {
    let keys = o.spec.get("source.generate.keys").and_then(Value::as_map).into_iter().flatten();
    keys.map(|(k, r)| {
        let n = |f: &str| r.get(f).and_then(Value::as_int).map(|n| n as u32);
        (
            k.clone(),
            (n("bytes").map(Recipe::Bytes))
                .or_else(|| n("base64").map(Recipe::Base64))
                .unwrap_or_else(|| Recipe::Password(n("password").unwrap_or(32))),
        )
    })
    .collect()
}
pub fn what(o: &Object, version: u64) -> VersionRef {
    if let Some(r) = reference(o) {
        return r;
    }
    VersionRef { namespace: o.namespace.clone(), secret: o.id.clone(), version }
}
/// Highest version that may have been written, also one whose answer was lost.
pub fn highest(o: &Object) -> u64 {
    version(o).max(o.engine_state.get("reserved").and_then(Value::as_int).unwrap_or(0) as u64)
}
/// Version that a person supplied.
fn supplied(o: &Object) -> u64 {
    o.engine_state.get("supplied").and_then(Value::as_int).unwrap_or(0) as u64
}

impl Controller for Secrets {
    const KIND: &'static str = "Secret";
    type Seen = Seen;
    fn look<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<Seen, Reading>> {
        Box::pin(async move {
            let v = version(&s.object);
            let place = c.db.view().path(&s.object.namespace);
            let has = |c: &CopyRow| {
                let has =
                    c.logins.contains(&s.object.id) || c.secrets.iter().any(|x| x.secret == s.object.id);
                has && !c.is_over() && !c.is_finished()
            };
            let holders = c.db.view().rows::<CopyRow>("").iter().filter(|c| has(c)).count() as u64;
            if v == 0 || retiring(s) {
                let o = &s.object;
                let label = o.spec.get("keepFor").and_then(Value::as_text).filter(|l| *l != o.label());
                let view = c.db.view();
                let there = |l: &&str| view.named(&o.namespace, l).is_some();
                // A Zone needs its key until the last record is taken away.
                let zones = refs::access(&o.spec).map(|a| a.0).filter(|l| l.starts_with("Zone/"));
                let kept_for = label.into_iter().chain(zones).find(there).map(str::to_owned);
                let kept_for = kept_for.or_else(|| crate::past::needs(&view, o).filter(|_| retiring(s)));
                let farewell = crate::past::farewell(&view, &o.id);
                return Ok(Seen { exists: None, holders, kept_for, farewell, place });
            }
            match c.courier.ask(Request::Exists { what: what(&s.object, v) }).await {
                Ok(Reply::Exists(e)) => {
                    Ok(Seen { exists: Some(e), holders, kept_for: None, farewell: None, place })
                }
                Ok(_) => Err(Reading::CannotTell { why: "the courier gave a strange answer".into() }),
                Err(f) => Err(Reading::CannotTell { why: format!("secrets cannot be checked: {}", f.text) }),
            }
        })
    }
    fn next(&self, s: &Subject, seen: Seen) -> Next {
        let holders = seen.holders as i64;
        let kept = retiring(s) && seen.kept_for.is_some();
        let mut n = decide(s, &seen);
        set(&mut n.status, "holders", holders.into());
        if kept {
            set(&mut n.status, "state", "Kept".into());
        } else if let Value::Map(m) = &mut n.status {
            m.remove("state");
        }
        n
    }
    fn act<'a>(&'a self, c: &'a Context, p: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            let o = &p.subject.object;
            let v = p.call.request.get("version").and_then(Value::as_int).unwrap_or(1) as u64;
            let ask = match p.call.step.as_str() {
                "generate" | "reissue" => {
                    if p.call.step == "reissue" && !matches!(reserve(c, &o.id, v).await, Outcome::Done { .. })
                    {
                        return refused("Busy", "the new version could not be noted down");
                    }
                    Request::Generate { what: what(o, v), keys: recipes(o) }
                }
                "destroy" => {
                    let all = (1..=highest(o)).map(|v| what(o, v)).collect();
                    Request::Forget { what: all, permit: p.token.clone() }
                }
                s => return refused("Bug", format!("unknown step {s}")),
            };
            match c.courier.ask(ask).await {
                Ok(_) => super::done(),
                Err(fault) => Outcome::Refused { fault, permanent: false },
            }
        })
    }
}
fn decide(s: &Subject, seen: &Seen) -> Next {
    let o = &s.object;
    let (now, top) = (version(o), highest(o));
    let generated = o.spec.get("source.generate").is_some();
    if reference(o).is_some() {
        // The value belongs to the capture, and nothing of it goes with this object.
        let step = match () {
            () if retiring(s) => Step::Gone,
            () if seen.exists == Some(false) => Step::Failed(
                Fault::new("SecretLost", "its capture has lost the value").fix("make another capture"),
            ),
            () => Step::Settled { recheck_seconds: 300 },
        };
        let mut n = next(s, step);
        set(&mut n.status, "version", 1.into());
        return n;
    }
    let step = match () {
        () if retiring(s) && (top == 0 || s.done.iter().any(|d| d.step == "destroy")) => Step::Gone,
        () if retiring(s) && seen.kept_for.is_some() => super::wait(
            60,
            format!("it is kept as long as {} exists", seen.kept_for.as_deref().unwrap_or("")),
        ),
        () if retiring(s) => {
            // A value that may simply be made again is no loss.
            let again = replaceable(o) && generated && o.engine_state.get("precious").is_none();
            let more = seen.farewell.as_deref().or_else(|| o.spec.get("loses").and_then(Value::as_text));
            let what = more
                .map_or_else(|| "the secret value".into(), |m| format!("the secret value, and with it {m}"));
            let loss = if again { Loss::Nothing } else { Loss::Named(what) };
            call("destroy", Effect::Delete, loss, Value::Null)
        }
        () if supplied(o) > now => {
            let mut n = next(s, Step::Settled { recheck_seconds: 300 });
            set(&mut n.status, "version", (supplied(o) as i64).into());
            if !replaceable(o) {
                set(&mut n.engine_state, "precious", true.into());
            }
            return n;
        }
        () if now == 0 && generated => match s.done.iter().any(|d| d.step == "generate") {
            true => {
                let mut n = next(s, Step::Settled { recheck_seconds: 300 });
                set(&mut n.status, "version", 1.into());
                return n;
            }
            false => call("generate", Effect::Create, Loss::Nothing, Value::map([("version", 1.into())])),
        },
        () if now == 0 => Step::Failed(
            Fault::new("ValueMissing", "nobody has supplied the value yet").fix(set_it(o, &seen.place)),
        ),
        () if seen.exists == Some(false) => {
            let last = s.done.last().map_or("", |d| d.step.as_str());
            if last == "reissue" && top > now {
                let mut n = next(s, Step::Settled { recheck_seconds: 300 });
                set(&mut n.status, "version", (top as i64).into());
                return n;
            }
            let always = replaceable(o) && generated;
            if always || s.answers.get("SecretLost").is_some_and(|a| a == "reissue") {
                call(
                    "reissue",
                    Effect::Create,
                    Loss::Nothing,
                    Value::map([("version", (top as i64 + 1).into())]),
                )
            } else {
                let again = match generated {
                    true => "`reissue` makes a new value".to_owned(),
                    false => {
                        format!("Or store it again, which ends this question: {}", set_it(o, &seen.place))
                    }
                };
                Step::Ask {
                    code: "SecretLost".into(),
                    question: format!(
                        "the value of {} version {now} is gone. Programs that have it already keep it on their \
                         machine, and new ones do not start. Is the secret store restored? {again}",
                        o.label()
                    ),
                    answers: if generated {
                        vec!["reissue".into(), "restored".into()]
                    } else {
                        vec!["restored".into()]
                    },
                }
            }
        }
        () => Step::Settled { recheck_seconds: 300 },
    };
    let mut n = next(s, step);
    // A value that could not be replaced once is not made worthless by changing a field later.
    if !replaceable(o) {
        set(&mut n.engine_state, "precious", true.into());
    }
    n
}
fn set_it(o: &Object, place: &str) -> String {
    let keys = o.spec.get("source.import.keys").and_then(Value::as_list).unwrap_or_default();
    let keys: Vec<&str> = keys.iter().filter_map(Value::as_text).collect();
    format!("kermanich secret set {} -n {place} --key {}", o.label(), keys.join(" --key "))
}
fn replaceable(o: &Object) -> bool {
    o.spec.get("onLoss").and_then(Value::as_text) == Some("reissue")
}
/// Notes down that a version may exist from now on, before anything is written under it.
pub async fn reserve(c: &Context, id: &Id, version: u64) -> Outcome {
    super::write(c, |v, tx| {
        if let Some(o) = v.object(id).filter(|o| highest(o) < version) {
            let mut new = o.clone();
            set(&mut new.engine_state, "reserved", (version as i64).into());
            tx.save(Some(&o), &new);
        }
        Ok(())
    })
    .await
}
