//! The number of copies follows the load. Git owns the bounds, and this file owns the number.
//!
//! `decide` is pure. Compared with the HorizontalPodAutoscaler of Kubernetes 1218fe6f
//! (`pkg/controller/podautoscaler/horizontal.go`): the same formula, tolerance and five minutes of
//! looking back, but slower on the way down, and a missing number never shrinks anything.
use crate::{
    builtin::{self, Context, service},
    db::{CopyRow, RolloutRow, View},
    rollout::Stage,
};
use kermanich_model::{Id, Object, Value, units};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};

pub const EVERY_MS: u64 = 15_000;
const LOOK_BACK_MS: u64 = 300_000;
const MISSING_MS: u64 = 180_000;
const UP_MS: u64 = 30_000;
const DOWN_MS: u64 = 60_000;
/// Usage this old says nothing about now.
const FRESH_MS: u64 = 45_000;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScaleRow {
    #[serde(skip)]
    pub rev: u64,
    pub object: String,
    pub copies: u32,
    pub text: String,
    pub since: u64,
}

/// One number to look at.
#[derive(Clone, Debug, PartialEq)]
pub struct Signal {
    pub name: &'static str,
    /// All copies together, in thousandths of what one copy should have. `None`: nobody knows.
    pub total: Option<u64>,
    /// Every copy and node has told its part.
    pub complete: bool,
}
#[derive(Clone, Debug)]
pub struct Load {
    pub now: u64,
    /// The number of now, without what people claim.
    pub copies: u32,
    pub ready: u32,
    pub bounds: (u32, u32),
    /// A rollout or trouble: not a time to take copies away.
    pub busy: bool,
    pub fallback: Option<u32>,
    pub signals: Vec<Signal>,
}
/// What the scaler remembers of one service. In memory only: after a restart it waits again before
/// it takes copies away.
#[derive(Clone, Debug, Default)]
pub struct Memory {
    /// What the load asked for, by time.
    asked: VecDeque<(u64, u32)>,
    /// How many there were, by time.
    had: VecDeque<(u64, u32)>,
    missing_since: Option<u64>,
}

/// One protection switched off, for tests.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rule {
    MissingNeverShrinks,
    LookBack,
    SlowDown,
    SlowUp,
    Tolerance,
    Busy,
}

pub fn decide(m: &mut Memory, l: &Load, off: Option<Rule>) -> (u32, String) {
    let on = |r| off != Some(r);
    let (min, max) = l.bounds;
    m.had.push_back((l.now, l.copies));
    while m.had.front().is_some_and(|x| x.0 + LOOK_BACK_MS < l.now) {
        m.had.pop_front();
    }
    let known: Vec<(&Signal, u64)> = l.signals.iter().filter_map(|s| Some((s, s.total?))).collect();
    let all_known = known.len() == l.signals.len() && known.iter().all(|k| k.0.complete);
    if known.is_empty() && l.ready > 0 {
        m.missing_since.get_or_insert(l.now);
    } else {
        m.missing_since = None;
    }
    let keep = l.copies.clamp(min, max);
    if l.ready == 0 {
        return (keep, "no copy is ready, so nobody knows the load".into());
    }
    let Some((want, why)) = known
        .iter()
        .map(|(s, total)| {
            let per_copy = total / u64::from(l.ready);
            // Small differences would make the number go up and down all the time.
            let near = on(Rule::Tolerance) && (900..=1100).contains(&per_copy);
            let n = if near { l.copies } else { total.div_ceil(1000).try_into().unwrap_or(u32::MAX) };
            (n, format!("{} is at {}% of its aim", s.name, per_copy / 10))
        })
        .max()
    else {
        let missing = l.now - m.missing_since.unwrap_or(l.now);
        return match l.fallback {
            Some(f) if missing >= MISSING_MS && f > keep => {
                (f.clamp(min, max), "no numbers for 3 minutes: the fallback".into())
            }
            _ if !on(Rule::MissingNeverShrinks) => (min, "no numbers".into()),
            _ => (keep, "no numbers: it stays as it is".into()),
        };
    };
    let want = want.clamp(min, max);
    m.asked.push_back((l.now, want));
    while m.asked.front().is_some_and(|x| x.0 + LOOK_BACK_MS < l.now) {
        m.asked.pop_front();
    }
    let within = |ms: u64| m.had.iter().filter(move |x| x.0 + ms >= l.now).map(|x| x.1);
    if want > l.copies {
        let before = within(UP_MS).min().unwrap_or(l.copies).max(1);
        let most = if on(Rule::SlowUp) { before.saturating_mul(2).max(l.copies) } else { u32::MAX };
        return (want.min(most).clamp(min, max), why);
    }
    // Never on half of the numbers, nor before five minutes of them have been seen.
    let seen_enough = m.asked.front().is_some_and(|x| x.0 + LOOK_BACK_MS < l.now + 2 * EVERY_MS);
    if (!all_known && on(Rule::MissingNeverShrinks))
        || (l.busy && on(Rule::Busy))
        || (!seen_enough && on(Rule::LookBack))
    {
        return (keep, why);
    }
    let most = m.asked.iter().map(|x| x.1).max().unwrap_or(want);
    let want = if on(Rule::LookBack) { most } else { want };
    let before = within(DOWN_MS).max().unwrap_or(l.copies);
    let least = if on(Rule::SlowDown) { before - (before / 5).max(1).min(before) } else { 0 };
    (want.max(least).min(l.copies).clamp(min, max), why)
}

/// All services with a `scale`. A conflict only means that somebody else changed something; the
/// next look is in 15 s.
pub async fn look(c: &Context, memory: &mut BTreeMap<Id, Memory>) {
    let v = c.db.view();
    let now = c.db.world.now();
    let all = v.of_kind("Service");
    let all: Vec<&Object> = all.iter().filter(|o| service::bounds(o).is_some()).collect();
    memory.retain(|id, _| all.iter().any(|o| o.id == *id));
    for o in all {
        let Some(load) = load(c, &v, o, now) else { continue };
        let (copies, why) = decide(memory.entry(o.id.clone()).or_default(), &load, None);
        let copies = crate::limits::within(&v, o, copies, now);
        if copies == load.copies {
            continue;
        }
        let text = format!("{} copies instead of {}: {why}", copies, load.copies);
        let id = o.id.clone();
        // Not written down means not done, and the next look decides again.
        let _ = builtin::write(c, |v, tx| {
            let Some(o) = v.object(&id).filter(|o| o.state == kermanich_model::State::Wanted) else {
                return Ok(());
            };
            let old = v.row::<ScaleRow>(id.as_str());
            let rev = old.map_or(0, |r| r.rev);
            tx.audit(Some(&o), &text, Value::Null);
            tx.put(ScaleRow { rev, object: id.to_string(), copies, text: text.clone(), since: now });
            Ok(())
        })
        .await;
    }
}

fn load(c: &Context, v: &View, o: &Object, now: u64) -> Option<Load> {
    let bounds = service::bounds(o)?;
    if o.state != kermanich_model::State::Wanted {
        return None;
    }
    let copies: Vec<CopyRow> =
        v.copies(&o.id).into_iter().filter(|c| c.stop.is_none() && !c.is_over()).collect();
    let ready: Vec<&CopyRow> = copies.iter().filter(|c| c.serves()).collect();
    let on = o.spec.get("scale.on").and_then(Value::as_list).unwrap_or_default();
    let mut signals = vec![];
    let mut fallback = None;
    for s in on {
        if let Some(n) = s.get("fallback").and_then(Value::as_int) {
            fallback = u32::try_from(n).ok();
        }
        if let Some(n) = s.get("inFlight").and_then(Value::as_int) {
            let (active, complete) = {
                let nodes = c.nodes.expected(v);
                c.nodes.health.lock().unwrap().active(&o.id, &nodes, now.saturating_sub(FRESH_MS))
            };
            let total = active.map(|a| a * 1000 / n.max(1) as u64);
            signals.push(Signal { name: "inFlight", total, complete });
        }
        if let Some(x) = s.get("cpu") {
            signals.push(cpu(c, &ready, x.as_text().and_then(units::share).unwrap_or(60), now));
        }
    }
    if signals.is_empty() {
        signals.push(cpu(c, &ready, 60, now));
    }
    let rollout = v.row::<RolloutRow>(o.id.as_str()).and_then(|r| r.run);
    let rolls = rollout.is_some_and(|r| !matches!(r.stage, Stage::Watch | Stage::After));
    Some(Load {
        now,
        copies: service::number(v, o),
        ready: ready.len() as u32,
        bounds,
        busy: rolls || (copies.len() - ready.len()) * 10 > copies.len(),
        fallback,
        signals,
    })
}
/// What the copies use, as a part of what they reserved.
fn cpu(c: &Context, ready: &[&CopyRow], aim: u64, now: u64) -> Signal {
    let usage = c.nodes.usage.lock().unwrap();
    let one = |x: &&CopyRow| {
        let p = usage.copies.get(&x.id)?.points.back().filter(|p| p.at + FRESH_MS >= now)?;
        let aim = x.cpu_milli * aim / 100;
        Some(u64::from(p.cpu_milli) * 1000 / aim.max(1))
    };
    let known: Vec<u64> = ready.iter().filter_map(one).collect();
    let total = (!known.is_empty()).then(|| known.iter().sum());
    Signal { name: "cpu", total, complete: known.len() == ready.len() }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The load as copies that would carry it exactly, over time. `None`: no numbers.
    fn run(start: u32, off: Option<Rule>, f: impl Fn(u64) -> (Option<f64>, bool)) -> Vec<u32> {
        let (mut m, mut n, mut out) = (Memory::default(), start, vec![]);
        for i in 0..240 {
            let now = 1_000_000 + i * EVERY_MS;
            let (load, busy) = f(i * EVERY_MS / 1000);
            let signals = vec![
                Signal { name: "cpu", total: load.map(|l| (l * 1000.0) as u64), complete: true },
                Signal { name: "inFlight", total: Some(1), complete: true },
            ];
            // Without numbers, none at all.
            let signals =
                if load.is_some() { signals } else { vec![Signal { total: None, ..signals[0].clone() }] };
            let l = Load { now, copies: n, ready: n, bounds: (2, 50), busy, fallback: None, signals };
            n = decide(&mut m, &l, off).0;
            out.push(n);
        }
        out
    }
    #[test]
    fn up_fast_and_down_slowly() {
        let surge = |s: u64| (Some(if (600..1200).contains(&s) { 40.0 } else { 4.0 }), false);
        let n = run(4, None, surge);
        assert_eq!(&n[38..48], [4, 4, 8, 8, 8, 16, 16, 16, 32, 32].as_slice());
        assert_eq!(n[60], 40);
        // Five minutes nothing, and then at most a fifth per minute.
        assert!(n[80..99].iter().all(|x| *x == 40), "{n:?}");
        for i in 100..n.len() {
            let before = n[i - 4];
            assert!(n[i] + (before / 5).max(1) >= before, "{i}: {n:?}");
        }
        assert_eq!(*n.last().unwrap(), 4);
        assert!(run(4, Some(Rule::SlowUp), surge)[40] == 40);
        assert!(run(4, Some(Rule::LookBack), surge)[85] < 40);
        let quick = run(4, Some(Rule::SlowDown), surge);
        assert!((100..n.len()).any(|i| quick[i] + (quick[i - 4] / 5).max(1) < quick[i - 4]));
    }
    #[test]
    fn it_does_not_swing() {
        let swing = |s: u64| (Some(if s % 60 < 30 { 10.9 } else { 9.1 }), false);
        assert!(run(10, None, swing).iter().all(|n| *n == 10));
        assert!(run(10, Some(Rule::Tolerance), swing).iter().any(|n| *n != 10));
    }
    #[test]
    fn missing_numbers_and_trouble_never_shrink() {
        let gone = |s: u64| ((s < 400).then_some(20.0), false);
        assert!(run(20, None, gone).iter().all(|n| *n == 20));
        assert!(run(20, Some(Rule::MissingNeverShrinks), gone).contains(&2));
        let busy = |_| (Some(5.0), true);
        assert!(run(20, None, busy).iter().all(|n| *n == 20));
        assert!(run(20, Some(Rule::Busy), busy).iter().any(|n| *n < 20));
        // One of two numbers is missing: up, but not down.
        let l = |total, copies| Load {
            now: 0,
            copies,
            ready: copies,
            bounds: (1, 50),
            busy: false,
            fallback: Some(7),
            signals: vec![
                Signal { name: "cpu", total: Some(total), complete: true },
                Signal { name: "inFlight", total: None, complete: false },
            ],
        };
        let mut m = Memory::default();
        for i in 0..60 {
            let x = Load { now: i * EVERY_MS, ..l(1000, 5) };
            assert_eq!(decide(&mut m, &x, None).0, 5);
        }
        assert_eq!(decide(&mut m, &Load { now: 60 * EVERY_MS, ..l(8000, 5) }, None).0, 8);
        // No number at all: the fallback after three minutes, and never fewer than now.
        let mut m = Memory::default();
        let none = vec![Signal { name: "cpu", total: None, complete: false }];
        let at = |now, copies| Load { now, signals: none.clone(), ..l(0, copies) };
        assert_eq!(decide(&mut m, &at(0, 5), None).0, 5);
        assert_eq!(decide(&mut m, &at(170_000, 5), None).0, 5);
        assert_eq!(decide(&mut m, &at(180_000, 5), None).0, 7);
        assert_eq!(decide(&mut m, &at(195_000, 9), None).0, 9);
    }
}
