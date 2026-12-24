//! How a new version of a `Service` takes over, and how it goes back by itself.
//!
//! `advance` is a pure function: from what is written and what is seen to what is written next. It
//! decides which versions run and how the traffic is split. The controller of `Service` makes that
//! true, and this file never touches a copy.
//!
//! The rules come from 1,000 simulated rollouts of which a fifth were bad, see `LESSONS.md`,
//! section 7. Compared with Argo Rollouts (analysis, `inconclusive`) and Kubernetes 1218fe6f
//! (`pkg/controller/deployment/progress.go`): missing numbers are an answer of their own here, and
//! a version that failed is remembered and not tried again.
use crate::db::RunState;
use kermanich_model::Id;
use kermanich_proto::{
    change::RolloutOrder,
    health::{Answer, Judgement, Measure, State},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Values have signed numbers.
const NEVER: u64 = i64::MAX as u64;
/// A copy that started this often does not work.
pub const STARTS: u32 = 3;
/// How long the old version is asked after a way back, whether it has the same trouble.
const COMPARE_MS: u64 = 300_000;
/// Afterwards a rollout that nobody can judge goes back.
const UNDECIDED_MS: u64 = 3_600_000;
/// How often a version that could not be tested is tried again by itself.
const TRIES: u32 = 3;
const TRY_AGAIN_MS: u64 = 600_000;
/// A rollout in which another copy got ready within this time is finished before a newer one begins.
const SOON_MS: u64 = 60_000;
/// A share of failed requests that is bad even when there were only a few of them.
const CLEARLY_BAD: u64 = 200_000;
/// Versions that went back and are remembered.
const REJECTED: usize = 20;

/// A version, and the same without the versions of its secrets.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Known {
    pub version: String,
    pub base: String,
}
/// What one version gets: the only thing that a rollout writes for others.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub version: String,
    /// Percent of the traffic. `None`: the same for every copy that serves.
    pub weight: Option<u32>,
    pub copies: Amount,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Amount {
    /// All of them, replaced in batches.
    All,
    /// A share in percent, at least one.
    Share(u32),
    /// What may run beside the others, and at least what its traffic needs.
    Rest,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stage {
    /// Jobs that come first.
    Before,
    /// The first version of all: there is nothing to compare it with, and nothing to go back to.
    Begin,
    /// One copy has to stay ready for a while.
    First,
    /// Copies for the next step start. The traffic stays.
    Prepare,
    /// Every node has to confirm the new split.
    Move,
    Hold,
    /// All copies are replaced in batches.
    Batch,
    Watch,
    After,
    Back,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Blame {
    /// A limit was broken.
    Limit,
    /// It gave no numbers.
    Silence,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub to: Known,
    pub from: Option<Known>,
    pub stage: Stage,
    /// Index into the steps, or of the job.
    pub step: usize,
    /// When this stage began.
    pub since: u64,
    pub started: u64,
    /// What to say about it at the end.
    pub note: String,
    /// Nobody can tell whether to go on, why, and since when.
    pub stuck: Option<(String, u64)>,
    /// Why it went back, if the old version had no numbers to compare with at that time.
    #[serde(default)]
    pub compare: Option<(Measure, Blame)>,
    /// How often copies of the new version had started in vain before this run. They are left from an earlier
    /// one that a person wants to try again.
    #[serde(default)]
    pub restarts: u32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rejected {
    pub version: String,
    /// Empty when only its secrets were different: then they are to blame and not the template.
    pub base: String,
    pub why: String,
    pub at: u64,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RolloutRow {
    #[serde(skip)]
    pub rev: u64,
    pub object: String,
    /// Passed everything, its watch included.
    pub stable: Option<Known>,
    /// The stable one before, for a person who wants to go back later.
    pub previous: Option<Known>,
    pub split: Vec<Part>,
    /// Gets traffic only while too few others serve.
    pub avoid: Option<String>,
    /// Old copies that stay for a quick way back.
    pub keep: Option<String>,
    pub run: Option<Run>,
    pub rejected: Vec<Rejected>,
    /// Version that could not be tested, how often, and when to try again.
    pub untested: Option<(String, u32, u64)>,
    /// From a person, and not seen yet.
    pub order: Option<(RolloutOrder, String)>,
    pub last: String,
}

/// What the files say about rollouts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rules {
    pub steps: Vec<u32>,
    pub first_ms: u64,
    pub hold_ms: u64,
    pub watch_ms: u64,
    pub deadline_ms: u64,
    pub go_back: bool,
    /// Two versions may never run at once.
    pub one_only: bool,
}
/// The copies of one version.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Copies {
    pub live: usize,
    pub ready: usize,
    /// The latest time at which one of them got ready.
    pub ready_since: u64,
    /// The same only for copies that had started before, and `NEVER` for one that has not got ready
    /// again. A new copy on another node, or one more of them, says nothing about the version.
    #[serde(default)]
    pub again: u64,
    /// When the youngest was made.
    #[serde(default)]
    pub newest: u64,
    /// Of those that are not ready.
    pub restarts: u32,
    pub trouble: String,
}
/// One limit and what is known about it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub measure: Measure,
    pub limit: u64,
    pub answer: Answer,
    /// The same question with only a few events. It can fail a version early and never pass it.
    pub early: Answer,
    pub quiet: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Facts {
    pub now: u64,
    /// Nobody looked before, so that time does not count.
    pub up_since: u64,
    /// Extra pause after a restart, so that not all rollouts go on at once.
    pub spread_ms: u64,
    /// What the files ask for, or why there is none.
    pub wanted: Result<Known, String>,
    /// The stable version with the secrets of today.
    pub fresh: Option<Known>,
    pub previous_there: bool,
    pub rules: Rules,
    pub want: usize,
    pub extra: usize,
    /// How many may be missing meanwhile.
    pub down: usize,
    pub copies: BTreeMap<String, Copies>,
    /// Every node that is connected has confirmed the split as it is written.
    pub confirmed: bool,
    pub refused: Option<String>,
    pub reports: BTreeMap<String, Vec<Report>>,
    pub before: Vec<(String, Option<RunState>)>,
    pub after: Vec<(String, Option<RunState>)>,
    pub paused: bool,
    pub frozen: bool,
    /// Another copy of the new version fits nowhere: what it needs, and what there is.
    #[serde(default)]
    pub no_room: Option<String>,
    /// In an installation for tests: a patch was laid or ended since this version got its copies. Who tests wants to see
    /// that at once, and not after the watch of what was there before.
    #[serde(default)]
    pub patched: bool,
}

/// What comes out of one look.
#[derive(Clone, Debug, PartialEq)]
pub enum Say {
    /// Nothing to do: the stable version is the wanted one.
    Calm,
    /// It goes on by itself.
    Wait(String),
    /// Start this job for the run under this cause.
    Job(String, String),
    /// A person has to do something: what is wrong, and the next step.
    Trouble(String, String),
}

/// One protection switched off, to prove that the tests notice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    OnlyValues,
    Watch,
    WatchSurvivesNewVersion,
    RememberRejected,
    Deadlines,
    StableTellsTheirs,
    Both,
    HoldAgainAfterRestart,
    MakeRoom,
    NoRoomIsNoFault,
    LeaveAStuckWayBack,
    RememberBadSecrets,
    EnoughServeMeanwhile,
}

const CORRECT: &str = "correct the version or take the change back, and commit";

struct Look<'a> {
    f: &'a Facts,
    off: &'a [Rule],
}

#[cfg(test)]
thread_local! {
    /// Rules that are switched off in this thread.
    pub static OFF: std::cell::RefCell<Vec<Rule>> = const { std::cell::RefCell::new(vec![]) };
}

/// Always `false` outside of tests.
pub fn is_off(_rule: Rule) -> bool {
    #[cfg(test)]
    return OFF.with_borrow(|off| off.contains(&_rule));
    #[cfg(not(test))]
    false
}
pub fn advance(row: &RolloutRow, f: &Facts, id: &Id) -> (RolloutRow, Say) {
    #[cfg(test)]
    return OFF.with_borrow(|off| advance_without(row, f, id, off));
    #[cfg(not(test))]
    advance_without(row, f, id, &[])
}
/// `off` is empty except in tests.
fn advance_without(row: &RolloutRow, f: &Facts, id: &Id, off: &[Rule]) -> (RolloutRow, Say) {
    let mut r = row.clone();
    let l = Look { f, off };
    let order = r.order.take().map(|o| o.0);
    if order == Some(RolloutOrder::Retry) {
        r.rejected.retain(|x| !f.wanted.as_ref().is_ok_and(|w| x.hits(w)));
        r.untested = None;
    }
    let refused = f.wanted.as_ref().ok().and_then(|w| r.rejected.iter().find(|x| x.hits(w))).cloned();
    let refused = refused.filter(|_| !l.off(Rule::RememberRejected));
    // Instead of a rejected version, the stable one is kept up to date with its secrets.
    let known_bad = |x: &Known| !l.off(Rule::RememberBadSecrets) && r.rejected.iter().any(|b| b.hits(x));
    let target = match (&refused, &f.wanted) {
        (None, Ok(w)) => Some(w.clone()),
        _ => f.fresh.clone().filter(|x| r.run.is_none() && !known_bad(x)),
    };
    let say = match r.run.take() {
        None => l.idle(&mut r, target, refused, order, id),
        Some(run) => l.running(&mut r, run, target, order, id),
    };
    (r, say)
}

impl Rejected {
    pub fn hits(&self, w: &Known) -> bool {
        self.version == w.version || (!self.base.is_empty() && self.base == w.base)
    }
}
fn part(version: &str, weight: Option<u32>, copies: Amount) -> Part {
    Part { version: version.into(), weight, copies }
}
fn short(v: &str) -> &str {
    v.get(..8).unwrap_or(v)
}
fn minutes(ms: u64) -> String {
    crate::why::duration(ms)
}

impl Look<'_> {
    fn off(&self, r: Rule) -> bool {
        self.off.contains(&r)
    }
    fn copies(&self, v: &str) -> Copies {
        self.f.copies.get(v).cloned().unwrap_or_default()
    }
    /// How long a stage lasts already. It begins again when the core does.
    fn lasts(&self, since: u64) -> u64 {
        if self.off(Rule::HoldAgainAfterRestart) {
            return self.f.now.saturating_sub(since);
        }
        let late = if since < self.f.up_since { self.f.up_since + self.f.spread_ms } else { since };
        self.f.now.saturating_sub(late)
    }

    fn idle(
        &self,
        r: &mut RolloutRow,
        target: Option<Known>,
        refused: Option<Rejected>,
        order: Option<RolloutOrder>,
        id: &Id,
    ) -> Say {
        let f = self.f;
        if let (Some(RolloutOrder::Back), Some(now), Some(p), true) =
            (order, r.stable.clone(), r.previous.clone(), f.previous_there)
        {
            let mut run = self.new_run(now, Some(p), id);
            self.back(r, &mut run, "a person sent it back", true);
            r.previous = None;
            r.run = Some(run);
            return Say::Wait("a person sent it back".into());
        }
        let differs = target.clone().filter(|t| r.stable.as_ref().is_none_or(|s| s.version != t.version));
        if let Some(t) = differs {
            if let Some((v, n, after)) = &r.untested
                && *v == t.version
                && (f.now < *after || *n > TRIES)
            {
                let what = format!("version {} could not be tested: {}", short(v), r.last);
                return if *n > TRIES {
                    Say::Trouble(what, "`kermanich rollout retry` tries it again".into())
                } else {
                    Say::Wait(format!("{what}. The next try is in {}", minutes(after - f.now)))
                };
            }
            if f.frozen && r.stable.is_some() {
                return Say::Wait(format!(
                    "version {} waits: somebody froze this service",
                    short(&t.version)
                ));
            }
            let mut run = self.new_run(t, r.stable.clone(), id);
            self.begin(r, &mut run);
            r.run = Some(run);
            return Say::Wait("a new version begins".into());
        }
        if let Some(x) = refused {
            let what =
                format!("version {} was rejected and is not tried again: {}", short(&x.version), x.why);
            return Say::Trouble(what, format!("{CORRECT}. `kermanich rollout retry` tries it once more"));
        }
        match &f.wanted {
            Err(why) if r.stable.is_none() => Say::Wait(why.clone()),
            _ => Say::Calm,
        }
    }
    fn new_run(&self, to: Known, from: Option<Known>, id: &Id) -> Run {
        let now = self.f.now;
        // The same for every repeat, so that its jobs cannot run twice.
        let name = kermanich_model::Value::text(format!("{id}/{}/{now}", to.version)).digest();
        Run {
            id: name[..16].into(),
            from,
            stage: Stage::Before,
            step: 0,
            since: now,
            started: now,
            note: String::new(),
            stuck: None,
            compare: None,
            restarts: self.copies(&to.version).restarts,
            to,
        }
    }
    fn enter(&self, run: &mut Run, s: Stage) {
        (run.stage, run.since, run.stuck) = (s, self.f.now, None);
    }
    /// Chooses the first stage.
    fn begin(&self, r: &mut RolloutRow, run: &mut Run) {
        if run.stage == Stage::Before && run.step < self.f.before.len() {
            return;
        }
        run.step = 0;
        let to = run.to.version.clone();
        let straight = run.from.as_ref().is_some_and(|from| !self.can_carry(from, &to));
        let bad = r.avoid.take().filter(|a| straight && *a != to);
        (r.avoid, r.keep) = (bad, None);
        match &run.from {
            None => {
                r.split = vec![part(&to, None, Amount::All)];
                self.enter(run, Stage::Begin);
            }
            // Two versions may never run at once, so there is nothing to try out beside the old one.
            // And when others serve in place of the old version, it cannot take over while one tries.
            Some(_) if self.f.rules.one_only || self.f.want == 0 || straight => {
                r.split = vec![part(&to, None, Amount::All)];
                self.enter(run, Stage::Batch);
            }
            Some(from) => {
                let w = |x| if self.f.rules.steps.is_empty() { None } else { Some(x) };
                r.split = vec![part(&from.version, w(100), Amount::Rest), part(&to, w(0), Amount::Share(0))];
                self.enter(run, Stage::First);
            }
        }
    }
    /// Not if copies of a third version serve, which an earlier run left, and too few of the old one.
    fn can_carry(&self, from: &Known, to: &str) -> bool {
        let third = self.f.copies.iter().any(|(v, c)| *v != from.version && v != to && c.ready > 0);
        // With steps the old version has given copies away on purpose.
        let want = self.f.want;
        let least =
            if self.f.rules.steps.is_empty() { want.saturating_sub(self.f.down) } else { want.div_ceil(2) };
        let enough = self.copies(&from.version).ready >= least;
        enough || !third || self.off(Rule::EnoughServeMeanwhile)
    }
    /// Remembers that this version is bad. `than`: what it would have replaced.
    fn reject(&self, r: &mut RolloutRow, bad: &Known, than: Option<&Known>, why: &str) {
        // Where only the secrets differ they are to blame, and the next ones may be right.
        let base = if than.is_some_and(|t| t.base == bad.base) { String::new() } else { bad.base.clone() };
        r.rejected.push(Rejected { version: bad.version.clone(), base, why: why.into(), at: self.f.now });
        let many = r.rejected.len().saturating_sub(REJECTED);
        r.rejected.drain(..many);
    }
    /// Orders the way back. It goes on even when somebody paused the rollout.
    fn back(&self, r: &mut RolloutRow, run: &mut Run, why: &str, reject: bool) {
        let Some(from) = run.from.clone() else { return };
        // Old secrets may have been revoked, unless the new ones are what is wrong.
        let only_secrets = run.to.base == from.base;
        let to = match &self.f.fresh {
            Some(x) if !only_secrets && x.base == from.base && !r.rejected.iter().any(|b| b.hits(x)) => {
                x.clone()
            }
            _ => from.clone(),
        };
        r.split = vec![part(&to.version, None, Amount::All)];
        r.avoid = Some(run.to.version.clone());
        r.keep = None;
        r.last = format!("version {} went back: {why}", short(&run.to.version));
        if reject {
            self.reject(r, &run.to, Some(&from), why);
        }
        run.from = Some(to);
        run.note = why.into();
        self.enter(run, Stage::Back);
    }
    /// The version is bad: go back, or stop where a way back could do harm.
    fn fail(&self, r: &mut RolloutRow, run: &mut Run, why: &str) -> Say {
        let name = short(&run.to.version).to_owned();
        if run.from.is_none() {
            return Say::Trouble(format!("version {name} does not work: {why}"), CORRECT.into());
        }
        if !self.f.rules.go_back {
            run.stuck.get_or_insert((why.into(), self.f.now));
            let fix = format!("{CORRECT}, or `kermanich rollout back`. It does not go back by itself");
            return Say::Trouble(format!("the rollout of version {name} has stopped: {why}"), fix);
        }
        self.back(r, run, why, true);
        Say::Wait(format!("version {name} goes back: {why}"))
    }
    /// Nothing is known against the version, but it could not be tried either.
    fn give_up(&self, r: &mut RolloutRow, run: &mut Run, why: &str) -> Say {
        let n = r.untested.as_ref().filter(|u| u.0 == run.to.version).map_or(0, |u| u.1) + 1;
        r.untested = Some((run.to.version.clone(), n, self.f.now + TRY_AGAIN_MS * u64::from(n)));
        self.back(r, run, why, false);
        Say::Wait(format!("version {} goes back untested: {why}", short(&run.to.version)))
    }

    fn running(
        &self,
        r: &mut RolloutRow,
        mut run: Run,
        target: Option<Known>,
        order: Option<RolloutOrder>,
        id: &Id,
    ) -> Say {
        let f = self.f;
        let say = (|| {
            if run.stage == Stage::Back {
                let say = self.going_back(r, &mut run);
                // Over, or nothing else to go to.
                let Some(t) = target.filter(|_| !run.id.is_empty() && !self.off(Rule::LeaveAStuckWayBack))
                else {
                    return say;
                };
                let old = run.from.as_ref().map_or("", |x| &x.version);
                let asked = matches!(order, Some(RolloutOrder::Retry | RolloutOrder::Skip));
                let newer = t.version != run.to.version && t.version != old;
                let stuck = matches!(say, Say::Trouble(..)) && !f.frozen && !f.paused;
                if t.version != old && (asked || (newer && stuck)) {
                    run = self.new_run(t, run.from.clone(), id);
                    self.begin(r, &mut run);
                    return Say::Wait("the way back does not get on, so a newer version begins".into());
                }
                return match say {
                    Say::Wait(w) if newer => {
                        Say::Wait(format!("{w}. Version {} follows afterwards", short(&t.version)))
                    }
                    say => say,
                };
            }
            if order == Some(RolloutOrder::Back) && run.from.is_some() {
                self.back(r, &mut run, "a person sent it back", true);
                return Say::Wait("a person sent it back".into());
            }
            let mut later = None;
            if let Some(t) = target.filter(|t| t.version != run.to.version) {
                if run.from.as_ref().is_some_and(|x| x.version == t.version) {
                    self.back(r, &mut run, "the files ask for the old version again", false);
                    return Say::Wait("the change was taken back".into());
                }
                let watched = matches!(run.stage, Stage::Watch | Stage::After);
                // New secrets in the same version are no patch.
                let cut = f.patched && run.stage == Stage::Watch && t.base != run.to.base;
                let to = self.copies(&run.to.version);
                // Copies are being replaced and that works. Then it is quicker and safer to finish.
                let soon = run.stage == Stage::Batch
                    && run.from.as_ref().is_some_and(|from| !self.can_carry(from, &t.version))
                    && to.restarts <= run.restarts
                    && self.lasts(run.since.max(to.ready_since)) < SOON_MS;
                if soon || watched && !cut && !self.off(Rule::WatchSurvivesNewVersion) {
                    later = Some(t);
                } else if !f.frozen && !f.paused {
                    // Between two steps the newer one takes its place, and starts at the first step.
                    run = self.new_run(t, run.from.clone().filter(|_| !watched).or(r.stable.clone()), id);
                    self.begin(r, &mut run);
                    if cut {
                        // Never the one whose watch was cut short.
                        let back = r.stable.as_ref().map_or("none", |s| short(&s.version));
                        return Say::Wait(format!(
                            "a patch ended the watch of the version before. The version to go back to stays {back}"
                        ));
                    }
                    return Say::Wait("a newer version begins".into());
                }
            }
            let say = self.stage(r, &mut run, order == Some(RolloutOrder::Skip));
            match (say, later) {
                (Say::Wait(t), Some(l)) => {
                    Say::Wait(format!("{t}. Version {} follows afterwards", short(&l.version)))
                }
                (s, _) => s,
            }
        })();
        // `stage` ends a run by emptying its ID.
        if !run.id.is_empty() {
            r.run = Some(run);
        }
        say
    }

    fn stage(&self, r: &mut RolloutRow, run: &mut Run, skip: bool) -> Say {
        let f = self.f;
        let (to, name) = (self.copies(&run.to.version), short(&run.to.version).to_owned());
        let lasts = self.lasts(run.since);
        let deadline = if self.off(Rule::Deadlines) { u64::MAX / 4 } else { f.rules.deadline_ms };

        // What is bad is bad in every stage, also in a paused one.
        if !matches!(run.stage, Stage::Before | Stage::After) && !skip {
            if to.restarts >= run.restarts + STARTS && to.ready < to.live {
                let why =
                    format!("a copy started {} times and does not stay ready: {}", to.restarts, to.trouble);
                return self.fail(r, run, &why);
            }
            if let Some((measure, why, old)) = self.bad(run) {
                // Both were bad, and meanwhile the last old copy has gone: that clears nobody.
                let was = run.stuck.as_ref().filter(|s| self.lasts(s.1) <= UNDECIDED_MS).is_some();
                let both = old == Some(true) || (old.is_none() && was && self.f.rules.go_back);
                if !both || self.off(Rule::Both) {
                    run.compare = old.is_none().then_some((measure, Blame::Limit));
                    return self.fail(r, run, &why);
                }
                let why = format!(
                    "{why}, and version {} is as bad",
                    run.from.as_ref().map_or("", |x| short(&x.version))
                );
                run.stuck.get_or_insert((why.clone(), f.now));
                let fix = "look at what both depend on. `kermanich rollout back` or `skip` decides";
                return Say::Trouble(format!("the rollout of version {name} waits: {why}"), fix.into());
            }
        }
        if !matches!(run.stage, Stage::Hold | Stage::Watch) {
            run.stuck = None;
        }
        // Progress is whatever makes another copy ready.
        let moving = run.since.max(to.ready_since);
        let late = self.lasts(moving) > deadline;
        let not_ready = |r: &mut RolloutRow, run: &mut Run, what: String| {
            if !late {
                return Say::Wait(what);
            }
            // All copies of it work. What is missing is not its fault, so it is not rejected.
            let only_room =
                f.no_room.as_ref().filter(|_| to.ready == to.live && !self.off(Rule::NoRoomIsNoFault));
            if (to.live == 0 || only_room.is_some()) && run.from.is_some() {
                let why = match &f.no_room {
                    Some(w) => format!("there was no room for its copies: {w}"),
                    None => "no copy of it could be started in time".into(),
                };
                return self.give_up(r, run, &why);
            }
            let why = format!("it did not get ready within {}: {}", minutes(f.rules.deadline_ms), to.trouble);
            self.fail(r, run, &why)
        };
        if f.paused && !skip && !matches!(run.stage, Stage::Begin) {
            return Say::Wait(format!("the rollout of version {name} is paused at `{:?}`", run.stage));
        }
        match run.stage {
            Stage::Before => match f.before.get(run.step) {
                None => {
                    self.begin(r, run);
                    Say::Wait("the first copy starts".into())
                }
                Some((job, state)) => match state {
                    None => Say::Job(job.clone(), format!("rollout:{}:before:{}", run.id, run.step)),
                    Some(RunState::Active) => Say::Wait(format!("waits for {job}, which comes first")),
                    Some(RunState::Succeeded) => {
                        run.step += 1;
                        self.begin(r, run);
                        Say::Wait(format!("{job} has succeeded"))
                    }
                    Some(s) => {
                        let why = format!("{job}, which comes first, ended as {s:?}");
                        // No copy of it ever ran, so there is nothing to take back.
                        r.last = format!("version {name} was rejected: {why}");
                        self.reject(r, &run.to, run.from.as_ref(), &why);
                        run.id.clear();
                        Say::Wait(why)
                    }
                },
            },
            Stage::Begin => {
                if to.ready >= f.want && to.live >= f.want {
                    self.stable(r, run);
                    return Say::Wait("the first version runs".into());
                }
                let what = format!("{} of {} copies are ready: {}", to.ready, f.want, to.words());
                not_ready(r, run, what)
            }
            Stage::First => {
                if to.ready == 0 {
                    return not_ready(r, run, format!("the first new copy has to get ready: {}", to.words()));
                }
                let healthy = self.lasts(to.ready_since.max(run.since));
                if healthy < f.rules.first_ms && !skip {
                    let time = minutes(f.rules.first_ms);
                    return Say::Wait(format!("the first new copy has to stay healthy for {time}"));
                }
                self.step(r, run, 0);
                Say::Wait("the first copy works".into())
            }
            Stage::Prepare => {
                let need = share(f.want, f.rules.steps.get(run.step).copied().unwrap_or(100));
                if to.ready < need {
                    let p = f.rules.steps.get(run.step).copied().unwrap_or(100);
                    let what = format!("{} of {need} copies are ready for {p}%: {}", to.ready, to.words());
                    return not_ready(r, run, what);
                }
                let p = f.rules.steps.get(run.step).copied().unwrap_or(100);
                for x in &mut r.split {
                    x.weight = Some(if x.version == run.to.version { p } else { 100 - p });
                }
                self.enter(run, Stage::Move);
                Say::Wait(format!("{p}% of the traffic goes to version {name}"))
            }
            Stage::Move => {
                if f.confirmed {
                    self.enter(run, Stage::Hold);
                    return Say::Wait("every node has confirmed the new split".into());
                }
                let why =
                    f.refused.clone().unwrap_or_else(|| "not every node has confirmed the new split".into());
                if lasts > deadline {
                    return self.give_up(r, run, &why);
                }
                Say::Wait(why)
            }
            Stage::Hold => {
                let p = f.rules.steps.get(run.step).copied().unwrap_or(100);
                let at = format!("version {name} gets {p}% of the traffic");
                match self.judge(r, run, f.rules.hold_ms, skip, &at) {
                    Some(say) => say,
                    None => {
                        let next = run.step + 1;
                        self.step(r, run, next);
                        Say::Wait(format!("{at} and is healthy"))
                    }
                }
            }
            Stage::Batch => {
                let others: usize =
                    f.copies.iter().filter(|(v, _)| **v != run.to.version).map(|(_, c)| c.live).sum();
                let kept = if r.keep.is_some() { f.extra } else { 0 };
                if to.ready >= f.want && others <= kept {
                    r.avoid = r.keep.clone();
                    self.enter(run, Stage::Watch);
                    return Say::Wait(format!("all copies run version {name}"));
                }
                let what = format!(
                    "replacing copies: {} of {} run version {name}: {}",
                    to.ready,
                    f.want,
                    to.words()
                );
                not_ready(r, run, what)
            }
            Stage::Watch => {
                let at = format!("version {name} runs everywhere and is watched");
                let time = if self.off(Rule::Watch) { 0 } else { f.rules.watch_ms };
                match self.judge(r, run, time, skip, &at) {
                    Some(say) => say,
                    None => {
                        self.stable(r, run);
                        Say::Wait(format!("version {name} is stable"))
                    }
                }
            }
            Stage::After => match f.after.get(run.step) {
                None => {
                    run.id.clear();
                    Say::Wait("the rollout has ended".into())
                }
                Some((job, None)) => Say::Job(job.clone(), format!("rollout:{}:after:{}", run.id, run.step)),
                Some((job, Some(RunState::Active))) => {
                    Say::Wait(format!("waits for {job}, which comes last"))
                }
                Some((job, Some(s))) => {
                    if *s != RunState::Succeeded {
                        r.last = format!("version {name} is stable, but {job} ended as {s:?}");
                    }
                    run.step += 1;
                    run.since = f.now;
                    Say::Wait(format!("{job} has ended"))
                }
            },
            Stage::Back => self.going_back(r, run),
        }
    }
    /// To the step with this index, or to all copies after the last one.
    fn step(&self, r: &mut RolloutRow, run: &mut Run, n: usize) {
        run.step = n;
        let to = run.to.version.clone();
        match self.f.rules.steps.get(n).copied().filter(|p| *p < 100) {
            Some(p) => {
                for x in r.split.iter_mut().filter(|x| x.version == to) {
                    x.copies = Amount::Share(p);
                }
                self.enter(run, Stage::Prepare);
            }
            None => {
                r.split = vec![part(&to, None, Amount::All)];
                // With steps somebody asked for care, and pays for copies that make going back quick.
                r.keep =
                    run.from.as_ref().map(|x| x.version.clone()).filter(|_| !self.f.rules.steps.is_empty());
                self.enter(run, Stage::Batch);
            }
        }
    }
    fn stable(&self, r: &mut RolloutRow, run: &mut Run) {
        if r.stable.as_ref() != Some(&run.to) {
            r.previous = r.stable.take();
        }
        r.stable = Some(run.to.clone());
        r.split = vec![part(&run.to.version, None, Amount::All)];
        (r.avoid, r.keep, r.untested) = (None, None, None);
        r.last = format!("version {} is stable", short(&run.to.version));
        if !run.note.is_empty() {
            r.last = format!("{}. {}", r.last, run.note);
        }
        run.step = 0;
        self.enter(run, Stage::After);
    }
    fn going_back(&self, r: &mut RolloutRow, run: &mut Run) -> Say {
        let Some(from) = run.from.clone() else {
            run.id.clear();
            return Say::Calm;
        };
        let (old, new) = (self.copies(&from.version), self.copies(&run.to.version));
        if old.ready >= self.f.want && new.live == 0 {
            if let Some(say) = self.compare(r, run, &from) {
                return say;
            }
            r.stable = Some(from);
            (r.avoid, r.keep) = (None, None);
            run.id.clear();
            return Say::Wait(r.last.clone());
        }
        let what = format!("{}. {} of {} old copies serve: {}", r.last, old.ready, self.f.want, old.words());
        let fails = old.restarts >= STARTS && old.ready < old.live;
        let late = self.lasts(run.since.max(old.ready_since)) > self.f.rules.deadline_ms;
        if !fails && !late {
            return Say::Wait(what);
        }
        // It went back to the old template with the secrets of today, and they do not work.
        if let Some(s) = r.stable.clone().filter(|s| s.version != from.version && s.base == from.base) {
            self.reject(r, &from, Some(&s), "the old version does not work with these secrets");
            r.split = vec![part(&s.version, None, Amount::All)];
            run.from = Some(s);
            run.since = self.f.now;
            return Say::Wait(format!("{what}. Now with the secrets from before"));
        }
        let fix = "commit a version that works: it begins at once. `kermanich rollout retry` tries the newest \
                   one again. If both versions fail, look at what they depend on";
        Say::Trouble(what, fix.into())
    }

    /// The old version serves again, alone. Now it shows whether the new one was to blame.
    fn compare(&self, r: &mut RolloutRow, run: &mut Run, old: &Known) -> Option<Say> {
        let (measure, blame) = run.compare?;
        if run.stuck.is_none() {
            (run.stuck, run.since) = (Some((String::new(), self.f.now)), self.f.now);
        }
        let lasts = self.lasts(run.since);
        let report = self.f.reports.get(&old.version).into_iter().flatten().find(|x| x.measure == measure);
        // After a minute nothing from before is in the numbers.
        let seen = report.filter(|_| lasts >= 60_000).map_or(Judgement::Unknown, |x| x.early.judge(x.limit));
        if seen == Judgement::Unknown && lasts < COMPARE_MS {
            return Some(Say::Wait(format!("{}. The old version is asked the same", r.last)));
        }
        let to = &run.to;
        match (blame, seen) {
            (Blame::Limit, Judgement::Bad) => {
                r.rejected.retain(|x| x.version != to.version);
                let n = r.untested.as_ref().filter(|u| u.0 == to.version).map_or(0, |u| u.1) + 1;
                r.untested = Some((to.version.clone(), n, self.f.now + TRY_AGAIN_MS * u64::from(n)));
                r.last += ". The old version has the same trouble, so it is not to blame";
            }
            (Blame::Silence, Judgement::Good | Judgement::Bad) if !self.off(Rule::StableTellsTheirs) => {
                let why = "it gives no numbers, and the old version does".to_owned();
                r.untested = None;
                r.last = format!("version {} was rejected: {why}", short(&to.version));
                self.reject(r, to, Some(old), &why);
            }
            _ => {}
        }
        None
    }

    /// Is one limit broken? With it: is the old version just as bad, as far as one knows?
    fn bad(&self, run: &Run) -> Option<(Measure, String, Option<bool>)> {
        let none = vec![];
        let of = |v: &str| self.f.reports.get(v).unwrap_or(&none);
        let is_bad = |x: &Report| {
            x.answer.judge(x.limit) == Judgement::Bad
                || (x.measure == Measure::Errors && x.early.judge(x.limit.max(CLEARLY_BAD)) == Judgement::Bad)
        };
        let x = of(&run.to.version).iter().find(|x| is_bad(x))?;
        let old = run.from.as_ref().and_then(|v| of(&v.version).iter().find(|y| y.measure == x.measure));
        let old = old.and_then(|y| {
            // The two did not serve at exactly the same times, so half as bad is as bad.
            let near =
                |a: &Answer, b: &Answer| a.value.zip(b.value).is_some_and(|(a, b)| b > 0 && b * 2 >= a);
            let same = near(&x.answer, &y.answer) || near(&x.early, &y.early);
            let there = run.from.as_ref().is_some_and(|f| self.copies(&f.version).ready > 0);
            let serves = y.early.state == State::Value && there && run.stage != Stage::Watch;
            (serves || is_bad(y)).then(|| is_bad(y) || y.early.judge(x.limit) == Judgement::Bad || same)
        });
        Some((x.measure, x.words(), old))
    }
    /// `None`: it was healthy for the whole time.
    fn judge(&self, r: &mut RolloutRow, run: &mut Run, time: u64, skip: bool, at: &str) -> Option<Say> {
        let f = self.f;
        if skip {
            run.note = format!("a person went on at {:?} without waiting for the numbers", run.stage);
            return None;
        }
        let lasts = self.lasts(run.since);
        if lasts < time {
            return Some(Say::Wait(format!("{at} for {}", minutes(time))));
        }
        let to = self.copies(&run.to.version);
        // A copy that started again meanwhile has not been healthy for the whole time.
        let steady = to.ready == to.live && (to.live > 0 || f.want == 0);
        // The only copy has to prove itself. Later a new one is as good as those beside it.
        let since = if run.stage == Stage::First { to.ready_since } else { to.again };
        let steady = steady && (since <= run.since.max(f.up_since) || f.now.saturating_sub(since) >= time);
        let none = vec![];
        let reports = f.reports.get(&run.to.version).unwrap_or(&none);
        let quiet = reports.iter().all(|x| x.quiet || x.answer.judge(x.limit) == Judgement::Good);
        let unknown = reports.iter().find(|x| x.answer.judge(x.limit) == Judgement::Unknown);
        let deadline = if self.off(Rule::Deadlines) { u64::MAX / 4 } else { f.rules.deadline_ms };
        match unknown {
            _ if !steady => {
                // A new copy gets as long to start as the first ones had.
                let young = to.again == 0
                    && match to.ready == to.live {
                        true => self.lasts(to.ready_since) <= time,
                        false => self.lasts(to.newest) <= deadline,
                    };
                if lasts > time + deadline && !young {
                    return Some(self.fail(r, run, &format!("its copies do not stay ready: {}", to.trouble)));
                }
                Some(Say::Wait(format!("{at}, and its copies have to stay ready: {}", to.words())))
            }
            None => None,
            Some(_) if self.off(Rule::OnlyValues) => None,
            Some(x) if quiet => {
                // Hardly anybody calls it. Three times the time, and then its copies have to do.
                if lasts >= time * 3 {
                    run.note = format!("it was hardly called: {}", x.words());
                    return None;
                }
                Some(Say::Wait(format!("{at}, and waits longer because hardly anybody calls it")))
            }
            Some(x) => {
                if lasts <= time + deadline {
                    run.stuck = None;
                    return Some(Say::Wait(format!("{at}, but nobody knows how it does: {}", x.words())));
                }
                let old = run.from.as_ref().and_then(|v| f.reports.get(&v.version));
                let old = old.into_iter().flatten().find(|y| y.measure == x.measure);
                if old.is_some_and(|y| y.answer.state == State::Value) && !self.off(Rule::StableTellsTheirs) {
                    let why = format!("the old version gives numbers and this one does not: {}", x.words());
                    return Some(self.fail(r, run, &why));
                }
                let (why, since) = run.stuck.get_or_insert((x.words(), f.now)).clone();
                if self.lasts(since) > UNDECIDED_MS {
                    run.compare = Some((x.measure, Blame::Silence));
                    return Some(self.give_up(r, run, &format!("nobody could tell how it does: {why}")));
                }
                let what = format!("{at}, but nobody knows how it does: {why}");
                let fix = "`kermanich rollout skip` goes on, `kermanich rollout back` goes back. \
                           Without an answer it goes back after an hour";
                Some(Say::Trouble(what, fix.into()))
            }
        }
    }
}
impl Copies {
    fn words(&self) -> String {
        if self.trouble.is_empty() { "no trouble".into() } else { self.trouble.clone() }
    }
    /// Counts one more.
    pub fn add(&mut self, ready: bool, ready_since: u64, restarts: u32, made: u64) {
        self.live += 1;
        self.newest = self.newest.max(made);
        if ready {
            self.ready += 1;
            self.ready_since = self.ready_since.max(ready_since);
        } else {
            self.restarts = self.restarts.max(restarts);
        }
        if restarts > 0 {
            self.again = self.again.max(if ready { ready_since } else { NEVER });
        }
    }
}
impl Report {
    pub fn words(&self) -> String {
        let a = &self.answer;
        match (self.measure, a.value.or(self.early.value)) {
            (Measure::Errors, Some(v)) => {
                format!("{} of its requests fail, the limit is {}", percent(v), percent(self.limit))
            }
            (Measure::Time, Some(v)) if v >= u32::MAX.into() => {
                format!("5 of 100 requests take longer than can be counted, the limit is {} ms", self.limit)
            }
            (Measure::Time, Some(v)) => {
                format!("95 of 100 requests take up to {v} ms, the limit is {} ms", self.limit)
            }
            _ => a.reason.clone(),
        }
    }
}
fn percent(millionths: u64) -> String {
    format!("{}.{:02}%", millionths / 10_000, millionths % 10_000 / 100)
}
/// Copies for a share of the traffic.
pub fn share(want: usize, percent: u32) -> usize {
    (want * percent as usize).div_ceil(100).max(1)
}

impl RolloutRow {
    /// How many copies each version gets.
    pub fn counts(&self, want: usize, extra: usize) -> Vec<(String, usize)> {
        let new: usize = self
            .split
            .iter()
            .filter_map(|p| if let Amount::Share(s) = p.copies { Some(share(want, s)) } else { None })
            .sum();
        let count = |p: &Part| match p.copies {
            Amount::All => want,
            Amount::Share(s) => share(want, s),
            Amount::Rest => {
                let traffic = share(want, p.weight.unwrap_or(100));
                (want + extra).saturating_sub(new).max(traffic.min(want)).min(want)
            }
        };
        self.split.iter().map(|p| (p.version.clone(), count(p))).collect()
    }
    /// Templates that may still be needed.
    pub fn versions(&self) -> Vec<String> {
        let run = self.run.iter().flat_map(|r| [Some(&r.to), r.from.as_ref()]).flatten();
        let known =
            [&self.stable, &self.previous].into_iter().flatten().chain(run).map(|k| k.version.clone());
        self.split.iter().map(|p| p.version.clone()).chain(known).collect()
    }
}
