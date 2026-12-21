//! `Job`: runs, attempts and schedules. A run is recorded under its cause, which is unique, so
//! it can start only once however often the core is killed.
use super::{
    Context, Controller, call, change,
    cron::{Cron, rfc3339},
    ids, next, place,
    place::{Copy, Start},
    refused, retiring, set, wait, write,
};
use crate::{
    compile::compile,
    db::{RunRow, RunState, Tx, View},
};
use kermanich_model::{Id, Loss, Object, Value, units};
use kermanich_proto::{
    BoxFuture, Fault,
    engine::{Effect, Next, Outcome, Perform, Reading, Step, Subject},
};
use serde::{Deserialize, Serialize};

pub struct Jobs;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: Id,
    pub cause: String,
    pub state: RunState,
    pub attempt: u32,
    pub started: u64,
    pub ended: u64,
    pub retry_after: u64,
    pub text: String,
    pub cancel: Option<String>,
}
impl From<RunRow> for Run {
    fn from(r: RunRow) -> Run {
        Run {
            id: r.id,
            cause: r.cause,
            state: r.state,
            attempt: r.attempt,
            started: r.started,
            ended: r.ended,
            retry_after: r.retry_after,
            text: r.text,
            cancel: r.cancel,
        }
    }
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Seen {
    version: Result<String, (String, bool)>,
    copies: Vec<Copy>,
    runs: Vec<Run>,
    /// The key in `runOnce` has been used.
    once: bool,
    #[serde(default)]
    once_cause: Option<String>,
    /// It writes to disks, and an ended copy would keep the next one from them.
    #[serde(default)]
    disks: bool,
}
/// How long the output of the last run can be read. Kubernetes 1218fe6f keeps the pods of the last runs
/// (`failedJobsHistoryLimit`, pkg/controller/cronjob); here it is one copy, which no longer takes any room.
const SHOWN_MS: u64 = 24 * 3_600_000;
/// Kept between turns.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Plan {
    /// The schedule as written, and the time from which it counts.
    schedule: String,
    since: u64,
}

fn text<'a>(o: &'a Object, path: &str) -> Option<&'a str> {
    o.spec.get(path).and_then(Value::as_text)
}
fn int(o: &Object, path: &str, default: u64) -> u64 {
    o.spec.get(path).and_then(Value::as_int).map_or(default, |i| i as u64)
}
pub fn schedule(o: &Object) -> Option<Result<Cron, String>> {
    let c = text(o, "schedule.cron")?;
    Some(Cron::parse(c, text(o, "schedule.timeZone").unwrap_or("Etc/UTC")))
}
/// The cause of the one run of `runOnce`. Data that it owns through `uses` and that was made anew, empty,
/// since says so with a higher `status.dataGeneration`: the job is then due once more, for the new data.
/// Generation 1 adds nothing, so runs recorded before keep counting.
fn once(v: &View, o: &Object) -> Option<String> {
    let k = text(o, "runOnce")?;
    let mut cause = format!("once:{k}");
    for u in o.spec.get("uses").and_then(Value::as_list).unwrap_or_default() {
        let owns = u.get("access").and_then(Value::as_text) == Some("owner");
        let Some(r) = u.get("ref").and_then(Value::as_text).filter(|_| owns) else { continue };
        let g = v.named(&o.namespace, r).and_then(|d| d.status.get("dataGeneration")?.as_int()).unwrap_or(1);
        if g > 1 {
            cause.push_str(&format!(" {r}#{g}"));
        }
    }
    Some(cause)
}
fn at_most_once(o: &Object) -> bool {
    text(o, "guarantee") == Some("atMostOnce")
}
/// A copy of which nobody knows whether it still runs may get a second one beside it.
fn may_run_twice(o: &Object) -> bool {
    !matches!(text(o, "guarantee"), Some("atMostOnce" | "neverTwiceAtOnce"))
}
fn attempts(o: &Object) -> u32 {
    if at_most_once(o) { 1 } else { int(o, "attempts", 3) as u32 }
}
fn deadline(o: &Object) -> u64 {
    text(o, "deadline").and_then(units::duration).unwrap_or(3_600_000)
}

impl Controller for Jobs {
    const KIND: &'static str = "Job";
    type Seen = Seen;
    fn look<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<Seen, Reading>> {
        Box::pin(async move {
            let (v, o) = (c.db.view(), &s.object);
            Ok(Seen {
                version: compile(&v, o, &c.installation)
                    .map(|c| c.template.version)
                    .map_err(|b| (b.text, b.later)),
                copies: Copy::all(&v, &o.id, s.now),
                disks: o.spec.get("volumes").and_then(Value::as_map).is_some_and(|m| !m.is_empty()),
                runs: v.runs(&o.id).into_iter().map(Run::from).collect(),
                once_cause: once(&v, o),
                once: once(&v, o).is_some_and(|cause| v.run_of(&o.id, &cause).is_some()),
            })
        })
    }
    fn next(&self, s: &Subject, seen: Seen) -> Next {
        let mut plan: Plan = s.object.engine_state.parse().unwrap_or_default();
        let step = decide(s, &seen, &mut plan);
        let mut n = next(s, step);
        n.engine_state = Value::from_typed(&plan).expect("plain data");
        if let Some(r) = seen.runs.iter().rfind(|r| r.state != RunState::Skipped) {
            let last = Value::map([
                ("id", r.id.as_str().into()),
                ("state", format!("{:?}", r.state).into()),
                ("startedAt", (r.started as i64).into()),
                ("endedAt", (r.ended as i64).into()),
                ("text", r.text.as_str().into()),
            ]);
            set(&mut n.status, "lastRun", last);
        }
        n
    }
    fn act<'a>(&'a self, c: &'a Context, p: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async move { act(c, p).await })
    }
}

fn run_step(step: &str, r: &Run, more: &[(&str, Value)]) -> Step {
    let mut v = Value::map([("run", r.id.as_str().into())]);
    for (k, x) in more {
        set(&mut v, k, x.clone());
    }
    change(step, v)
}
fn finish(r: &Run, state: RunState, why: &str, exit: Option<i32>) -> Step {
    let exit = exit.map_or(Value::Null, |e| i64::from(e).into());
    run_step("finish", r, &[("state", format!("{state:?}").into()), ("why", why.into()), ("exit", exit)])
}

fn decide(s: &Subject, seen: &Seen, plan: &mut Plan) -> Step {
    let (o, now) = (&s.object, s.now);
    let live: Vec<&Copy> = seen.copies.iter().filter(|c| c.live()).collect();
    if retiring(s) {
        if !live.is_empty() {
            let which = Value::List(live.iter().map(|c| c.id.as_str().into()).collect());
            let r = Value::map([("copies", which), ("why", "the job is being deleted".into())]);
            return call("delete", Effect::Delete, Loss::Nothing, r);
        }
        return match seen.copies.iter().filter(|c| !c.over).count() {
            0 if seen.copies.is_empty() => Step::Gone,
            0 => change("clear", Value::Null),
            n => wait(60, format!("waits until {n} copies have stopped")),
        };
    }
    let active: Vec<&Run> = seen.runs.iter().filter(|r| r.state == RunState::Active).collect();
    let mut later: Option<(u64, String)> = None;
    for r in &active {
        match drive(o, seen, r, now) {
            Step::Wait { seconds, why } => {
                let sooner = later.as_ref().is_none_or(|l| u64::from(seconds) < l.0);
                if sooner {
                    later = Some((seconds.into(), why));
                }
            }
            step => return step,
        }
    }
    // Copies whose result is written down.
    let current = |c: &&Copy| !active.iter().any(|r| c.run.as_ref() == Some(&(r.id.clone(), r.attempt)));
    let mut old: Vec<&Copy> = seen.copies.iter().filter(current).collect();
    let shown = (old.iter().copied().filter(|c| c.live() && c.finished && !c.away && !seen.disks))
        .filter(|c| now < c.id.millis() + SHOWN_MS)
        .max_by_key(|c| c.id.clone());
    if let Some(s) = shown {
        old.retain(|c| c.id != s.id);
    }
    if old.iter().any(|c| c.over) {
        return change("clear", Value::Null);
    }
    if old.iter().any(|c| !c.stopping) {
        let which = old.iter().filter(|c| !c.stopping).map(|c| c.id.as_str().into()).collect();
        return change(
            "stop",
            Value::map([("copies", Value::List(which)), ("why", "the run is over".into())]),
        );
    }
    if seen.runs.len() as u64 > int(o, "keepRuns", 50) + active.len() as u64 {
        return change("trim", Value::Null);
    }
    if let Err((why, waits)) = &seen.version {
        return if *waits {
            wait(60, why.clone())
        } else {
            Step::Failed(Fault::new("CannotStart", why).fix("correct the object and commit"))
        };
    }
    let begin =
        |cause: String| call("run", Effect::Run, Loss::Nothing, Value::map([("cause", cause.into())]));
    let free = active.is_empty() || text(o, "overlap").is_some_and(|w| w != "skip");
    if let Some(cause) = seen.once_cause.clone().filter(|_| !seen.once && free) {
        return begin(cause);
    }
    let mut due = None;
    if let Some(Ok(c)) = schedule(o) {
        let written = format!("{:?}", o.spec.get("schedule"));
        if plan.schedule != written {
            // A new schedule counts from now and never backwards.
            *plan = Plan { schedule: written, since: now };
        }
        if let Some(t) = c.latest(plan.since, now) {
            let limit = text(o, "schedule.startWithin").and_then(units::duration).unwrap_or(u64::MAX);
            let known = seen.runs.iter().any(|r| r.cause == format!("at:{t}"));
            if now - t <= limit && !known {
                return begin(format!("at:{t}"));
            }
            plan.since = t;
        }
        due = c.next(now);
    } else if let Some(Err(why)) = schedule(o) {
        return Step::Failed(Fault::new("BadSchedule", why).fix("correct `schedule` and commit"));
    }
    if let Some((seconds, why)) = later {
        let until = due.map_or(seconds, |d| seconds.min((d - now).div_ceil(1000)));
        return wait(until, why);
    }
    let until = due.map_or(3600, |d| (d - now).div_ceil(1000).clamp(1, 3600));
    match seen.runs.iter().rfind(|r| r.state != RunState::Skipped) {
        Some(r) if matches!(r.state, RunState::Failed | RunState::Unknown) => {
            let why = format!("the last run has not succeeded: {}", r.text);
            if due.is_some() {
                return wait(until, format!("{why}. The next one starts by schedule"));
            }
            let fix = format!("look at `kermanich logs {0}`, then `kermanich run {0}`", o.label());
            Step::Failed(Fault::new("JobFailed", why).fix(fix))
        }
        // Nearly exact: the spread of the drift check must not delay a start.
        _ if due.is_some() => Step::Settled { recheck_seconds: (until * 4 / 5).max(1) as u32 },
        _ => Step::Settled { recheck_seconds: 3600 },
    }
}

fn unreachable(c: &Copy) -> String {
    let text = "It may still run there, so it does not start again. Once the machine is off for sure";
    format!("{}. {text}: `kermanich node confirm-dead`", c.text)
}
/// Nobody reaches the machine of this attempt. `late`: the deadline passed a minute ago. The machine ends a
/// copy at its deadline by itself, so then nothing runs any more, unless its agent is dead too.
fn lost(o: &Object, seen: &Seen, r: &Run, c: &Copy, stop: Option<String>, late: bool) -> Step {
    // Its disks are there, and nobody else may write to them.
    let again = may_run_twice(o) && !seen.disks;
    match stop {
        Some(why) if again => finish(r, RunState::Failed, &format!("{why}. {}", c.text), None),
        Some(why) if late => {
            finish(r, RunState::Unknown, &format!("{why}. {}, so nobody knows how it ended", c.text), None)
        }
        None if again && r.attempt >= attempts(o) => finish(r, RunState::Failed, &c.text, None),
        None if again => run_step("retry", r, &[("why", c.text.as_str().into())]),
        _ => wait(60, format!("attempt {}: {}", r.attempt, unreachable(c))),
    }
}
/// One step of one active run.
fn drive(o: &Object, seen: &Seen, r: &Run, now: u64) -> Step {
    let copy = seen.copies.iter().find(|c| c.run.as_ref() == Some(&(r.id.clone(), r.attempt)));
    let end = r.started + deadline(o);
    let stop = r.cancel.clone().or_else(|| (now >= end).then(|| "the deadline has passed".to_owned()));
    let between = |r: &Run| {
        if let Some(why) = &stop {
            return finish(r, RunState::Failed, why, None);
        }
        if let Err((why, _)) = &seen.version {
            return wait(((end - now) / 1000).min(60), why.clone());
        }
        if now < r.retry_after {
            let left = (r.retry_after - now).div_ceil(1000);
            return wait(left, format!("attempt {} starts in {left} s", r.attempt + 1));
        }
        let seconds = ((end - now) / 1000).max(1) as i64;
        let version = seen.version.as_deref().unwrap_or_default();
        let more = [
            ("attempt", i64::from(r.attempt + 1).into()),
            ("seconds", seconds.into()),
            ("version", version.into()),
        ];
        let Step::Call(mut c) = run_step("start", r, &more) else { unreachable!() };
        c.effect = Effect::Create;
        Step::Call(c)
    };
    let Some(c) = copy else {
        // No copy of this attempt: it has not started, or its end is written down already.
        return between(r);
    };
    if c.lost() && !c.finished {
        return lost(o, seen, r, c, stop, now >= end + 60_000);
    }
    let ended = c.finished || c.over;
    if c.stopping && !c.over {
        return wait(60, "waits until the copy has stopped");
    }
    if !ended {
        // The node ends it at the deadline, without us. This is for the case that it did not.
        if let Some(why) = stop.filter(|_| r.cancel.is_some() || now >= end + 60_000) {
            let which = Value::List(vec![c.id.as_str().into()]);
            return run_step("stop", r, &[("copies", which), ("why", why.into())]);
        }
        let why = if c.ready { "it is running".into() } else { c.trouble() };
        return wait(((end.max(now) - now) / 1000 + 60).min(3600), format!("attempt {}: {why}", r.attempt));
    }
    match c.exit_code {
        Some(0) => finish(r, RunState::Succeeded, "", Some(0)),
        None if at_most_once(o) && stop.is_none() => {
            finish(r, RunState::Unknown, "nobody knows how it ended, and it must not run twice", None)
        }
        code => {
            let why = match code {
                Some(e) => format!(
                    "exit code {e}{}",
                    if c.reason.is_empty() { String::new() } else { format!(", {}", c.reason) }
                ),
                None => "the copy was lost".into(),
            };
            let quit = o.spec.get("noRetryOn").and_then(Value::as_list).unwrap_or_default();
            let quit = code.is_some_and(|e| quit.contains(&Value::Int(e.into())));
            match stop {
                Some(s) => finish(r, RunState::Failed, &s, code),
                None if quit || r.attempt >= attempts(o) => finish(r, RunState::Failed, &why, code),
                None => run_step("retry", r, &[("why", why.into())]),
            }
        }
    }
}

async fn act(c: &Context, p: &Perform) -> Outcome {
    let (o, q) = (&p.subject.object, &p.call.request);
    let run_id = q.get("run").and_then(Value::as_text).and_then(Id::parse);
    let run = |v: &View| run_id.as_ref().and_then(|i| v.row::<RunRow>(&format!("{}/{i}", o.id)));
    let why = q.get("why").and_then(Value::as_text).unwrap_or_default();
    match p.call.step.as_str() {
        "run" => {
            let cause = q.get("cause").and_then(Value::as_text).unwrap_or_default();
            let id = Id::parse(&p.token).expect("tokens are IDs");
            write(c, |v, tx| begin(v, tx, o, &id, cause, vec![]).map(|_| ())).await
        }
        "start" => {
            let Some(r) = run(&c.db.view()) else { return super::done() };
            let attempt = q.get("attempt").and_then(Value::as_int).unwrap_or(1) as u32;
            let mut env = vec![
                ("JOB_RUN_ID".to_owned(), r.id.to_string()),
                ("JOB_ATTEMPT".into(), attempt.to_string()),
                ("JOB_INDEX".into(), "0".into()),
                ("JOB_COUNT".into(), "1".into()),
            ];
            if let Some(t) = r.cause.strip_prefix("at:").and_then(|t| t.parse().ok()) {
                env.push(("JOB_SCHEDULED_FOR".into(), rfc3339(t)));
            }
            let defaults = o.spec.get("parameters").and_then(Value::as_map).into_iter().flatten();
            for (k, d) in defaults {
                let given = r.parameters.iter().find(|x| x.0 == *k).map(|x| x.1.clone());
                env.push((k.clone(), given.unwrap_or_else(|| d.as_text().unwrap_or_default().into())));
            }
            let s = Start {
                version: q.get("version").and_then(Value::as_text).unwrap_or_default(),
                count: 1,
                run: Some((r.id.clone(), attempt)),
                env,
                deadline_seconds: q.get("seconds").and_then(Value::as_int).map(|s| s as u32),
            };
            place::start(c, p, s, |v, tx| {
                if let Some(mut r) = run(v) {
                    r.attempt = attempt;
                    tx.put(r);
                }
                Ok(())
            })
            .await
        }
        "retry" => {
            write(c, |v, tx| {
                let Some(mut r) = run(v).filter(|r| r.state == RunState::Active) else { return Ok(()) };
                let copies = v.copies(&o.id);
                let Some(x) = copies.into_iter().find(|x| x.run == Some((r.id.clone(), r.attempt))) else {
                    return Ok(());
                };
                let gone = x.reason == "NodeLost" && may_run_twice(o);
                if x.stop.is_some() && !x.is_over() && !gone {
                    return Ok(());
                }
                r.retry_after = tx.now + (10_000u64 << r.attempt.min(6)).min(600_000) / 2;
                r.text = format!("attempt {}: {why}", r.attempt);
                // From now on no copy belongs to the present attempt, and the old one is cleared away.
                let mut x = x;
                x.run = None;
                if gone {
                    // If the machine comes back, it ends there.
                    x.stop.get_or_insert("another attempt has taken its place".into());
                }
                tx.put(x);
                tx.put(r);
                Ok(())
            })
            .await
        }
        "finish" => {
            let state = match q.get("state").and_then(Value::as_text) {
                Some("Succeeded") => RunState::Succeeded,
                Some("Unknown") => RunState::Unknown,
                _ => RunState::Failed,
            };
            write(c, |v, tx| {
                let Some(mut r) = run(v).filter(|r| r.state == RunState::Active) else { return Ok(()) };
                (r.state, r.ended, r.text) = (state, tx.now, why.into());
                r.exit_code = q.get("exit").and_then(Value::as_int).map(|e| e as i32);
                tx.audit(
                    Some(o),
                    "run ended",
                    Value::map([("run", r.id.as_str().into()), ("state", format!("{state:?}").into())]),
                );
                tx.put(r);
                Ok(())
            })
            .await
        }
        "stop" | "delete" => {
            let which = ids(q.get("copies"));
            write(c, |v, tx| {
                place::stop(v, tx, &which, why);
                Ok(())
            })
            .await
        }
        "clear" => {
            write(c, |v, tx| {
                place::clear(v, tx, o, &[]);
                Ok(())
            })
            .await
        }
        "trim" => {
            let keep = int(o, "keepRuns", 50) as usize;
            write(c, |v, tx| {
                let all = v.runs(&o.id);
                // The last success and the last failure always stay.
                let last = |s| all.iter().rfind(|r| r.state == s).map(|r| r.id.clone());
                let stay = [last(RunState::Succeeded), last(RunState::Failed)];
                let done: Vec<&RunRow> = all.iter().filter(|r| r.state != RunState::Active).collect();
                let many = done.len().saturating_sub(keep);
                let mut go: Vec<&&RunRow> =
                    done.iter().filter(|r| !stay.contains(&Some(r.id.clone()))).take(many).collect();
                if go.is_empty() && many > 0 {
                    go = done.iter().take(many).collect();
                }
                go.into_iter().for_each(|r| tx.drop_run((*r).clone()));
                Ok(())
            })
            .await
        }
        s => refused("Bug", format!("unknown step {s}")),
    }
}

/// Records a new run, or a skipped one, according to `overlap`.
pub fn begin(
    v: &View,
    tx: &mut Tx,
    o: &Object,
    id: &Id,
    cause: &str,
    parameters: Vec<(String, String)>,
) -> Result<RunState, Outcome> {
    if v.run_of(&o.id, cause).is_some() {
        return Ok(RunState::Active);
    }
    let active: Vec<RunRow> = v.runs(&o.id).into_iter().filter(|r| r.state == RunState::Active).collect();
    let mut state = RunState::Active;
    if !active.is_empty() {
        match text(o, "overlap") {
            Some("allow") => {}
            Some("replace") => {
                for mut r in active {
                    r.cancel = Some("replaced by a newer run".into());
                    tx.put(r);
                }
            }
            _ if cause.starts_with("at:") => state = RunState::Skipped,
            _ => return Err(refused("StillRunning", "a run is still active, and `overlap` is `skip`")),
        }
    }
    let ended = if state == RunState::Skipped { tx.now } else { 0 };
    tx.audit(
        Some(o),
        "run started",
        Value::map([
            ("run", id.as_str().into()),
            ("cause", cause.into()),
            ("state", format!("{state:?}").into()),
        ]),
    );
    tx.add_run(RunRow {
        rev: 0,
        id: id.clone(),
        job: o.id.clone(),
        cause: cause.into(),
        state,
        attempt: 0,
        started: tx.now,
        ended,
        retry_after: 0,
        parameters,
        text: String::new(),
        exit_code: None,
        cancel: None,
    });
    Ok(state)
}
