//! Thousands of rollouts of good and bad versions, with a core that dies, numbers that fail and a
//! dependency that breaks. The decisions are the real ones; copies and requests are simulated.
use super::*;
use crate::rollout::{OFF, Rule};
use kermanich_model::Object;
use kermanich_proto::health::{Answer, State as Told};
use std::collections::BTreeSet;

const TICK: u64 = 5_000;
const DAY: u64 = 24 * 3_600_000;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Good,
    NeverStarts,
    /// Is not ready and does not fall over either.
    Hangs,
    DiesLater,
    Errors,
    Slow,
    /// Gives no numbers, and is broken.
    Silent,
    /// Breaks after it ran for a while.
    LateErrors,
}
const BAD: [Kind; 7] = [
    Kind::NeverStarts,
    Kind::Hangs,
    Kind::DiesLater,
    Kind::Errors,
    Kind::Slow,
    Kind::Silent,
    Kind::LateErrors,
];

struct Sim {
    dice: fastrand::Rng,
    now: u64,
    up_since: u64,
    o: Object,
    row: RolloutRow,
    copies: Vec<(Copy, u64)>,
    kinds: BTreeMap<String, Kind>,
    /// When a version first got ready.
    first: BTreeMap<String, u64>,
    wanted: String,
    want: usize,
    quiet: bool,
    changed: u64,
    /// Per version: time, requests, errors, slow ones.
    counts: BTreeMap<String, Vec<(u64, u64, u64, u64)>>,
    /// Times at which a version was rejected while the old one served nothing.
    alone: Vec<u64>,
    /// How often a version went back without a verdict. It may be tried again.
    untested: BTreeMap<String, usize>,
    numbers_fail: std::ops::Range<u64>,
    all_fail: std::ops::Range<u64>,
    /// Versions that began, for each time that they did.
    began: Vec<String>,
    requests: BTreeMap<String, (u64, u64)>,
    total: (u64, u64),
    wrong: Vec<String>,
    last_run: String,
    next_id: u128,
    /// When a node is emptied, and how many copies had to move.
    drains: Vec<u64>,
    moved: usize,
    by_value: bool,
}
impl Sim {
    fn new(seed: u64) -> Sim {
        let mut dice = fastrand::Rng::with_seed(seed);
        let mut o =
            crate::db::new_object(Id::from_parts(1, 1), "Service", Id::from_parts(1, 2), "x", Value::Null, 0);
        let steps = if dice.bool() { "[5%, 25%]" } else { "[]" };
        let text = format!(
            "{{copies: 4, maxExtra: 25%, rollout: {{steps: {steps}, checks: [{{time: {{max: 1s}}}}]}}}}"
        );
        o.spec = kermanich_file::parse("x", text.as_bytes()).unwrap()[0].value.clone();
        let kinds = BTreeMap::from([("v1".to_owned(), Kind::Good)]);
        Sim {
            now: DAY,
            up_since: 0,
            row: RolloutRow { object: o.id.to_string(), ..RolloutRow::default() },
            o,
            copies: vec![],
            kinds,
            first: BTreeMap::new(),
            wanted: "v1".into(),
            want: dice.usize(1..12),
            quiet: dice.u8(..10) == 0,
            changed: 0,
            counts: BTreeMap::new(),
            alone: vec![],
            untested: BTreeMap::new(),
            numbers_fail: 0..0,
            all_fail: 0..0,
            began: vec![],
            requests: BTreeMap::new(),
            total: (0, 0),
            wrong: vec![],
            last_run: String::new(),
            next_id: 100,
            drains: {
                let mut own = fastrand::Rng::with_seed(seed ^ 0x6472_6169);
                (0..own.usize(0..5)).map(|_| DAY + own.u64(..12_000_000) / TICK * TICK).collect()
            },
            moved: 0,
            by_value: seed.is_multiple_of(20),
            dice,
        }
    }
    fn kind(&self, v: &str) -> Kind {
        self.kinds[v]
    }
    /// Programs and requests, with the core or without it.
    fn live(&mut self) {
        self.now += TICK;
        let now = self.now;
        if self.drains.contains(&now) {
            // Every second copy ran there.
            for (c, _) in self.copies.iter_mut().filter(|c| !c.0.stopping).step_by(2) {
                c.away = true;
                self.moved += 1;
            }
        }
        let kinds = self.kinds.clone();
        for (c, since) in self.copies.iter_mut().filter(|c| !c.0.over) {
            let age = now - *since;
            match kinds[&c.version] {
                _ if c.stopping => c.over = age > 10_000,
                Kind::NeverStarts if age > 15_000 => (c.restarts, *since) = (c.restarts + 1, now),
                Kind::NeverStarts | Kind::Hangs => {}
                Kind::DiesLater if c.ready && age > 200_000 => {
                    (c.ready, c.restarts, *since) = (false, c.restarts + 1, now);
                }
                _ if !c.ready && age > 10_000 + self.dice.u64(..30_000) => {
                    (c.ready, c.ready_since, *since) = (true, now, now);
                    self.first.entry(c.version.clone()).or_insert(now);
                }
                _ => {}
            }
        }
        self.copies.retain(|c| !c.0.over);

        let mut serving: BTreeMap<String, u64> = BTreeMap::new();
        for (c, _) in self.copies.iter().filter(|c| c.0.ready && !c.0.stopping) {
            *serving.entry(c.version.clone()).or_default() += 1;
        }
        let weights: BTreeMap<&str, Option<u32>> =
            self.row.split.iter().map(|p| (p.version.as_str(), p.weight)).collect();
        if weights.values().any(Option::is_some) {
            for (v, n) in &mut serving {
                *n = weights.get(v.as_str()).copied().flatten().unwrap_or(0).into();
            }
        } else if let Some(a) = &self.row.avoid {
            let good: u64 = serving.iter().filter(|(v, _)| *v != a).map(|x| x.1).sum();
            if traffic::enough(good as usize, self.want) {
                serving.remove(a);
            }
        }
        let all: u64 = serving.values().sum();
        // Where only the new version is left, nothing helps when it falls over.
        let falls = self.copies.iter().any(|c| kinds[&c.0.version] == Kind::DiesLater);
        if all == 0 && self.row.stable.is_some() && !falls {
            self.wrong.push(format!("nobody serves at {} in {:?}", self.now, self.row));
        }
        let rate = if self.quiet { 1 } else { 400 };
        for (v, n) in serving {
            let requests = (rate * n).checked_div(all).unwrap_or(0);
            let broken = self.first.get(&v).is_some_and(|f| now > f + 1_000_000);
            let mut share = match kinds[&v] {
                Kind::Errors | Kind::Silent => 30,
                Kind::LateErrors if broken => 30,
                _ => 0,
            };
            if self.all_fail.contains(&now) {
                share = share.max(50);
            }
            let errors = (0..requests).filter(|_| share > 0 && self.dice.u64(..100) < share).count() as u64;
            let slow = if kinds[&v] == Kind::Slow { requests } else { 0 };
            self.counts.entry(v.clone()).or_default().push((now, requests, errors, slow));
            let r = self.requests.entry(v).or_default();
            *r = (r.0 + requests, r.1 + errors);
            self.total = (self.total.0 + requests, self.total.1 + errors);
        }
    }
    fn answer(&self, v: &str, m: Measure, window: u64, least: u64) -> Answer {
        let none = |s, why: &str| Answer::none(s, why);
        if self.numbers_fail.contains(&self.now) {
            return none(Told::Stale, "the numbers are old");
        }
        if self.kind(v) == Kind::Silent {
            return none(Told::Failed, "it gives no numbers");
        }
        let l = self.counts.get(v).map_or(&[][..], Vec::as_slice);
        let mut sum = (0, 0, 0);
        for x in l.iter().rev().take_while(|x| x.0 + window > self.now && x.0 > self.up_since) {
            sum = (sum.0 + x.1, sum.1 + x.2, sum.2 + x.3);
        }
        let mut a =
            Answer { events: sum.0, seen: 1, newest: self.now, ..none(Told::NoData, "only a few requests") };
        if sum.0 >= least {
            let v = match m {
                Measure::Errors => sum.1 * 1_000_000 / sum.0,
                _ if sum.2 * 20 > sum.0 => 4_000,
                _ => 50,
            };
            (a.state, a.value) = (Told::Value, Some(v));
        }
        a
    }
    fn facts(&self) -> Facts {
        let known = |v: &str| Known { version: v.into(), base: format!("base-{v}") };
        let mut copies: BTreeMap<String, Copies> = BTreeMap::new();
        for (c, _) in self.copies.iter().filter(|c| !c.0.stopping) {
            let e = copies.entry(c.version.clone()).or_default();
            e.add(c.ready, c.ready_since, c.restarts, c.id.millis());
        }
        let since = self.row.run.as_ref().map_or(0, |r| r.since);
        let report = |v: &str| {
            let one = |(measure, limit)| {
                let answer = self.answer(v, measure, (self.now - since).clamp(30_000, 900_000), 100);
                let early = self.answer(v, measure, 60_000, 10);
                let quiet = answer.state == Told::NoData;
                Report { measure, limit, answer, early, quiet }
            };
            (v.to_owned(), [(Measure::Errors, 10_000), (Measure::Time, 1_000)].into_iter().map(one).collect())
        };
        Facts {
            now: self.now,
            up_since: self.up_since,
            spread_ms: 0,
            wanted: Ok(known(&self.wanted)),
            fresh: self.row.stable.clone(),
            previous_there: self.row.previous.is_some(),
            rules: rules(&self.o, false),
            want: self.want,
            extra: count(self.o.spec.get("maxExtra"), self.want, true).max(1),
            down: 0,
            copies,
            confirmed: self.now > self.changed + 8_000,
            refused: None,
            reports: self.kinds.keys().map(|v| report(v)).collect(),
            before: vec![],
            after: vec![],
            paused: false,
            frozen: false,
        }
    }
    /// One look of the core. It may die right after it decided.
    fn look(&mut self) {
        for _ in 0..5 {
            let seen = Seen {
                crowded: None,
                row: self.row.clone(),
                rev: 0,
                facts: self.facts(),
                blocked: None,
                copies: self.copies.iter().map(|c| c.0.clone()).collect(),
                writes: false,
                templates: self.kinds.keys().cloned().collect(),
                names: vec!["x".into()],
            };
            // The driver hands over what it saw as a value. That takes most of the time.
            let seen: Seen =
                if self.by_value { Value::from_typed(&seen).unwrap().parse().unwrap() } else { seen };
            let s = Subject {
                installation: "e2e".into(),
                namespace_path: "/".into(),
                object: self.o.clone(),
                handle: None,
                reading: None,
                children: vec![],
                used: BTreeMap::new(),
                done: vec![],
                answers: BTreeMap::new(),
                operation: None,
                cloud: None,
                now: self.now,
            };
            let Step::Call(c) = decide(&s, &seen) else { break };
            if self.dice.u16(..2000) == 0 {
                self.up_since = self.now + self.dice.u64(..900_000); // It dies before the write.
                break;
            }
            let r = &c.request;
            match c.step.as_str() {
                "rollout" => {
                    if std::env::var("TRACE").is_ok() {
                        let all = self
                            .copies
                            .iter()
                            .map(|c| (&c.0.version, c.0.ready, c.0.stopping))
                            .collect::<Vec<_>>();
                        println!(
                            "{} want {} {} {all:?}",
                            self.now / 1000,
                            self.want,
                            r.get("row").unwrap().to_json().unwrap()
                        );
                    }
                    let was = self.row.untested.take();
                    let watched = self.row.run.as_ref().is_some_and(|x| x.stage == Stage::Watch);
                    self.row = r.get("row").unwrap().parse().unwrap();
                    if let Some(u) = self.row.untested.as_ref().filter(|u| Some(*u) != was.as_ref()) {
                        // Only when nobody gave numbers, silence says nothing.
                        if self.kind(&u.0) != Kind::Silent || self.numbers_fail.start > 0 {
                            *self.untested.entry(u.0.clone()).or_default() += 1;
                        }
                    }
                    self.changed = self.now;
                    if let Some(x) =
                        self.row.run.as_ref().filter(|x| x.stage == Stage::Back && x.since == self.now)
                    {
                        let old = &x.from.as_ref().unwrap().version;
                        if watched
                            || !self.copies.iter().any(|c| c.0.version == *old && c.0.ready && !c.0.stopping)
                        {
                            self.alone.push(self.now);
                        }
                    }
                    if let Some(x) = self.row.run.as_ref().filter(|x| x.id != self.last_run) {
                        self.last_run = x.id.clone();
                        self.began.push(x.to.version.clone());
                    }
                }
                "start" => {
                    for _ in 0..r.get("count").unwrap().as_int().unwrap() {
                        self.next_id += 1;
                        let c = Copy {
                            id: Id::from_parts(self.now, self.next_id),
                            version: r.get("version").unwrap().as_text().unwrap().into(),
                            stopping: false,
                            over: false,
                            finished: false,
                            ready: false,
                            ready_since: 0,
                            restarts: 0,
                            exit_code: None,
                            reason: String::new(),
                            text: String::new(),
                            run: None,
                            number: None,
                            away: false,
                            node: None,
                        };
                        self.copies.push((c, self.now));
                    }
                }
                "stop" => {
                    let which: BTreeSet<Id> = ids(r.get("copies")).into_iter().collect();
                    for (c, since) in self.copies.iter_mut().filter(|c| which.contains(&c.0.id)) {
                        (c.stopping, *since) = (true, self.now);
                    }
                }
                x => panic!("{x}"),
            }
        }
        let live = self.copies.iter().filter(|c| !c.0.stopping).count();
        let extra = count(self.o.spec.get("maxExtra"), self.want, true).max(1);
        // Between two steps the old copies stay until the traffic has moved.
        let moving = self.copies.iter().filter(|c| c.0.away && !c.0.stopping).count();
        if live > self.want + extra + self.want.div_ceil(4) + 1 + moving {
            self.wrong.push(format!("{live} copies run for {}", self.want));
        }
    }
    fn run(&mut self, time: u64) {
        let end = self.now + time;
        while self.now < end {
            self.live();
            if self.now >= self.up_since {
                self.look();
            }
        }
    }
}

static MOVED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// What went wrong in one world: a first version, then a few others, good and bad.
fn world(seed: u64) -> (Vec<String>, (u64, u64)) {
    let mut s = Sim::new(seed);
    s.run(1_200_000);
    let versions = s.dice.usize(1..4);
    let mut excused = BTreeSet::new();
    for n in 0..versions {
        let v = format!("v{}", n + 2);
        let kind = if s.dice.bool() { Kind::Good } else { *s.dice.choice(BAD.iter()).unwrap() };
        s.kinds.insert(v.clone(), kind);
        s.wanted = v.clone();
        let event = s.now + s.dice.u64(..3_000_000);
        match s.dice.u8(..6) {
            0 => s.numbers_fail = event..event + s.dice.u64(..2_000_000),
            1 => s.all_fail = event..event + s.dice.u64(60_000..400_000),
            2 => {
                // The core is away for a while.
                let early = s.dice.u64(..1_200_000);
                s.run(early);
                s.up_since = s.now + s.dice.u64(60_000..1_500_000);
            }
            _ => {}
        }
        // Often the next version does not wait for this one.
        let time =
            if n + 1 < versions && s.dice.bool() { s.dice.u64(30_000..4_000_000) } else { 6 * 3_600_000 };
        if time < 6 * 3_600_000 {
            excused.insert(v);
        }
        s.run(time);
    }
    s.run(8 * 3_600_000);
    let mut wrong = std::mem::take(&mut s.wrong);
    wrong.truncate(1);
    let stable = s.row.stable.clone().unwrap().version;
    if s.kind(&stable) != Kind::Good {
        wrong.push(format!("the bad version {stable} ({:?}) is stable", s.kind(&stable)));
    }
    if let Some(r) = &s.row.run {
        wrong.push(format!("the rollout hangs: {r:?}"));
    }
    if s.copies.iter().filter(|c| c.0.ready && c.0.version == stable).count() != s.want {
        wrong.push(format!("not all copies run the stable version: {:?}", s.row));
    }
    if s.copies.iter().any(|c| c.0.away) {
        wrong.push("a copy is still on the node that was emptied".into());
    }
    MOVED.fetch_add(s.moved, std::sync::atomic::Ordering::Relaxed);
    for r in &s.row.rejected {
        // When the new version is alone, trouble that comes from elsewhere looks like its own.
        let excuse = s.all_fail.start < r.at && s.all_fail.end + 900_000 > r.at && s.alone.contains(&r.at);
        if s.kind(&r.version) == Kind::Good && !excuse {
            wrong.push(format!("the good version {} was rejected: {}", r.version, r.why));
        }
    }
    let last = s.wanted.clone();
    let judged = s.row.rejected.iter().any(|r| r.version == last);
    if s.kind(&last) == Kind::Good && stable != last && !judged {
        wrong.push(format!("the good version {last} did not arrive: {}", s.row.last));
    }
    let mut n: BTreeMap<&String, usize> = BTreeMap::new();
    s.began.iter().for_each(|v| *n.entry(v).or_default() += 1);
    if let Some((v, n)) =
        n.iter().find(|(v, n)| s.kind(v) != Kind::Good && **n > 1 + s.untested.get(**v).copied().unwrap_or(0))
    {
        wrong.push(format!("the bad version {v} ({:?}) was tried {n} times", s.kind(v)));
    }
    (wrong, s.total)
}

fn worlds(seeds: std::ops::Range<u64>, off: &[Rule]) -> Vec<(u64, Vec<String>, (u64, u64))> {
    OFF.with_borrow_mut(|o| *o = off.to_vec());
    let all = seeds.map(|s| (s, world(s))).map(|(s, (w, t))| (s, w, t)).collect();
    OFF.with_borrow_mut(Vec::clear);
    all
}

#[test]
fn a_thousand_rollouts_and_none_ends_on_a_bad_version() {
    let threads: Vec<_> =
        (0..8).map(|t| std::thread::spawn(move || worlds(t * 125..(t + 1) * 125, &[]))).collect();
    let all: Vec<_> = threads.into_iter().flat_map(|t| t.join().unwrap()).collect();
    let bad: Vec<_> = all.iter().filter(|x| !x.1.is_empty()).collect();
    for (seed, wrong, _) in bad.iter().take(10) {
        println!("seed {seed}: {wrong:#?}");
    }
    assert!(bad.is_empty(), "{} of {} worlds went wrong", bad.len(), all.len());
    assert_eq!(all.len(), 1000);
    let moved = MOVED.load(std::sync::atomic::Ordering::Relaxed);
    println!("{moved} copies had to leave their node");
    assert!(moved > 1000);
}

#[test]
fn every_missing_rule_is_found() {
    use Rule::*;
    let rules = [
        (OnlyValues, "is stable"),
        (Watch, "is stable"),
        (WatchSurvivesNewVersion, "nobody serves"),
        (RememberRejected, "was tried"),
        (Deadlines, "hangs"),
        (StableTellsTheirs, "was tried"),
        (Both, "was rejected"),
        (HoldAgainAfterRestart, "was rejected"),
    ];
    let threads = rules.map(|(r, what)| {
        std::thread::spawn(move || {
            // The rarest shows itself in a few of 1,000 worlds.
            let shows = |seed: &u64| {
                worlds(*seed..seed + 1, &[r]).iter().any(|w| w.1.iter().any(|x| x.contains(what)))
            };
            (r, what, (0..1000).find(shows))
        })
    });
    for t in threads {
        let (r, what, seed) = t.join().unwrap();
        println!("without {r:?}: \"{what}\" first with seed {seed:?}");
        assert!(seed.is_some(), "nobody notices that {r:?} is missing");
    }
}

/// `SEED=7 TRACE=1 cargo test one_world -- --ignored --nocapture` shows every decision.
#[test]
#[ignore = "for looking at one seed"]
fn one_world() {
    let seed = std::env::var("SEED").unwrap().parse().unwrap();
    println!("{:#?}", world(seed));
}
