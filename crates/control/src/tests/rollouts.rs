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
    /// How many copies fit on all machines, and `maxDown`.
    room: Option<usize>,
    down: usize,
    /// Today's secrets, as a part of the name of a version: `v1+good`. And the job that comes first.
    secrets: String,
    job: Option<RunState>,
    /// What the controller says about it.
    said: Option<Step>,
    /// Fewest copies that served since somebody began to count.
    fewest: usize,
    patches: bool,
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
            room: None,
            down: 0,
            fewest: usize::MAX,
            patches: seed % 4 == 3,
            secrets: String::new(),
            job: None,
            said: None,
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
        self.fewest = self.fewest.min(serving.values().sum::<u64>() as usize);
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
        let template = |v: &str| v.split('+').next().unwrap().to_owned();
        let known = |v: &str| Known { version: v.into(), base: format!("base-{}", template(v)) };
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
            fresh: self.row.stable.as_ref().map(|s| known(&(template(&s.version) + &self.secrets))),
            previous_there: self.row.previous.is_some(),
            rules: rules(&self.o, false),
            want: self.want,
            extra: count(self.o.spec.get("maxExtra"), self.want, true).max(1),
            down: self.down,
            copies,
            confirmed: self.now > self.changed + 8_000,
            refused: None,
            reports: self.kinds.keys().map(|v| report(v)).collect(),
            before: self.job.iter().map(|s| ("Job/first".into(), Some(*s))).collect(),
            after: vec![],
            paused: false,
            frozen: false,
            no_room: self.full().values().find(|f| !f.soon).map(|f| f.why.clone()),
            // Every fourth world is one for tests, in which each new version comes by a patch.
            patched: self.patches,
        }
    }
    /// All copies are alike here, so each that goes makes room for one.
    fn full(&self) -> BTreeMap<String, Full> {
        let stays = self.copies.iter().filter(|c| !c.0.stopping);
        let Some(room) = self.room.filter(|r| self.copies.len() >= *r) else { return BTreeMap::new() };
        let full = Full {
            why: "a copy needs more than there is".into(),
            soon: stays.clone().count() < room,
            instead: stays.map(|c| c.0.id.clone()).collect(),
        };
        self.kinds.keys().map(|v| (v.clone(), full.clone())).collect()
    }
    /// One look of the core. It may die right after it decided.
    fn look(&mut self) {
        for _ in 0..5 {
            let seen = Seen {
                crowded: None,
                full: self.full(),
                row: self.row.clone(),
                rev: 0,
                facts: self.facts(),
                blocked: None,
                copies: self.copies.iter().map(|c| c.0.clone()).collect(),
                writes: false,
                follows: false,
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
                machine: None,
                copied_from: None,
                now: self.now,
            };
            let step = decide(&s, &seen);
            let Step::Call(c) = step else {
                self.said = Some(step);
                break;
            };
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
                    let free = self.room.map_or(usize::MAX, |r| r.saturating_sub(self.copies.len()));
                    for _ in (0..r.get("count").unwrap().as_int().unwrap()).take(free) {
                        self.next_id += 1;
                        let c = Copy {
                            zone: String::new(),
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
    // A version that comes during the watch takes no copies away for two reasons: it waits, and a
    // replacement keeps those that serve. Each guards the same thing, so both are switched off at once.
    let rules = [
        ([OnlyValues; 2], "is stable"),
        ([Watch; 2], "is stable"),
        ([WatchSurvivesNewVersion, EnoughServeMeanwhile], "nobody serves"),
        ([RememberRejected; 2], "was tried"),
        ([Deadlines; 2], "hangs"),
        ([StableTellsTheirs; 2], "was tried"),
        ([Both; 2], "was rejected"),
        ([HoldAgainAfterRestart; 2], "was rejected"),
    ];
    let threads = rules.map(|(r, what)| {
        std::thread::spawn(move || {
            // The rarest shows itself in a few of 1,000 worlds.
            let shows =
                |seed: &u64| worlds(*seed..seed + 1, &r).iter().any(|w| w.1.iter().any(|x| x.contains(what)));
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

/// Two good versions on machines that have room for exactly the copies that run.
fn tight(seed: u64, down: usize, off: &[Rule]) -> Sim {
    OFF.with_borrow_mut(|o| *o = off.to_vec());
    let mut s = Sim::new(seed);
    (s.quiet, s.down, s.drains) = (false, down, vec![]);
    s.want = s.dice.usize(2..9);
    s.room = Some(s.want);
    s.run(6 * 3_600_000);
    assert_eq!(s.row.stable.as_ref().unwrap().version, "v1", "seed {seed}");
    s.kinds.insert("v2".into(), Kind::Good);
    (s.wanted, s.fewest) = ("v2".into(), usize::MAX);
    s.run(6 * 3_600_000);
    OFF.with_borrow_mut(Vec::clear);
    s
}
#[test]
fn a_full_machine_is_no_dead_end() {
    for seed in 0..200 {
        let s = tight(seed, 1, &[]);
        let at = format!("seed {seed}: {:?}, {} of {} served", s.row, s.fewest, s.want);
        assert_eq!(s.row.stable.as_ref().unwrap().version, "v2", "{at}");
        assert!(s.row.run.is_none() && s.row.rejected.is_empty() && s.fewest == s.want - 1, "{at}");
    }
    let s = tight(1, 1, &[Rule::MakeRoom]);
    assert_eq!(s.row.stable.unwrap().version, "v1", "nobody notices that MakeRoom is missing");
}
/// Nobody allowed one copy less. Then nothing breaks, the version is not to blame, and it arrives once
/// there is room.
#[test]
fn without_permission_it_waits_for_room() {
    for seed in 0..50 {
        let mut s = tight(seed, 0, &[]);
        let at = format!("seed {seed}: {:?}, {} of {} served", s.row, s.fewest, s.want);
        assert_eq!(s.row.stable.as_ref().unwrap().version, "v1", "{at}");
        assert!(s.row.rejected.is_empty() && s.fewest == s.want, "{at}");
        assert!(s.row.last.contains("there was no room for its copies: a copy needs"), "{at}");
        s.room = None;
        s.row.order = Some((kermanich_proto::change::RolloutOrder::Retry, "ann".into()));
        s.run(6 * 3_600_000);
        assert_eq!(s.row.stable.as_ref().unwrap().version, "v2", "seed {seed}: {:?}", s.row);
    }
}
/// The room goes in the middle of a rollout: some new copies run and are fine.
#[test]
fn a_version_is_not_rejected_because_room_is_missing() {
    let rejected = |off: &[Rule]| {
        let mut n = 0;
        for seed in 0..100 {
            OFF.with_borrow_mut(|o| *o = off.to_vec());
            let mut s = Sim::new(seed);
            (s.quiet, s.drains, s.want) = (false, vec![], 6);
            s.run(6 * 3_600_000);
            s.kinds.insert("v2".into(), Kind::Good);
            s.wanted = "v2".into();
            let time = s.dice.u64(60_000..400_000);
            s.run(time);
            s.room = Some(s.want);
            s.run(3 * 3_600_000);
            n += s.row.rejected.len();
            OFF.with_borrow_mut(Vec::clear);
        }
        n
    };
    assert_eq!(rejected(&[]), 0);
    assert!(rejected(&[Rule::NoRoomIsNoFault]) > 0, "nobody notices that NoRoomIsNoFault is missing");
}
#[test]
fn copies_on_too_few_machines_move_soon() {
    assert_eq!(stay(2, 3, 3), STAY_SHORT_MS);
    assert_eq!((stay(3, 3, 3), stay(2, 2, 3), stay(2, 6, 2)), (STAY_MS, STAY_MS, STAY_MS));
}

/// A quiet start: `v1` runs.
fn settled_sim(seed: u64, off: &[Rule]) -> Sim {
    OFF.with_borrow_mut(|o| *o = off.to_vec());
    let mut s = Sim::new(seed);
    (s.quiet, s.drains, s.want) = (false, vec![], 6);
    s.run(3 * 3_600_000);
    assert_eq!(s.row.stable.as_ref().unwrap().version, "v1", "seed {seed}");
    s
}
/// Wrong secrets are tried once, the next ones arrive, and nobody has to do anything in between.
#[test]
fn wrong_secrets_are_tried_once() {
    let began = |seed: u64, kind: Kind, job: Option<RunState>, off: &[Rule]| {
        let mut s = settled_sim(seed, off);
        let no_job = job.is_none();
        s.job = job;
        for (v, k) in [("v1+wrong", kind), ("v1+right", Kind::Good)] {
            s.kinds.insert(v.into(), k);
        }
        (s.wanted, s.secrets) = ("v1+wrong".into(), "+wrong".into());
        s.run(5 * 3_600_000);
        let at = format!("seed {seed}, {kind:?}: {:?}", s.row);
        let n = s.began.iter().filter(|v| *v == "v1+wrong").count();
        if off.is_empty() {
            assert!(s.row.run.is_none() && s.row.rejected.len() == 1, "{at}");
            assert!(matches!(s.said, Some(Step::Failed(_))), "{at}: {:?}", s.said);
            s.job = s.job.map(|_| RunState::Succeeded);
            (s.wanted, s.secrets) = ("v1+right".into(), "+right".into());
            s.run(5 * 3_600_000);
            assert_eq!(s.row.stable.as_ref().unwrap().version, "v1+right", "{at}");
        }
        assert!(n > 0 || !no_job, "{at}");
        OFF.with_borrow_mut(Vec::clear);
        n
    };
    for seed in 0..10 {
        for kind in [Kind::NeverStarts, Kind::Errors, Kind::DiesLater] {
            assert_eq!(began(seed, kind, None, &[]), 1, "seed {seed}");
        }
        assert!(began(seed, Kind::Good, Some(RunState::Failed), &[]) <= 1);
    }
    let n = began(1, Kind::NeverStarts, None, &[Rule::RememberBadSecrets]);
    assert!(n > 5, "nobody notices that RememberBadSecrets is missing: {n}");
}
/// The old version does not start any more, for example because a job has changed its database.
#[test]
fn a_way_back_that_leads_nowhere_can_be_left() {
    let world = |seed: u64, off: &[Rule]| {
        let mut s = settled_sim(seed, off);
        s.kinds.insert("v2".into(), Kind::DiesLater);
        s.wanted = "v2".into();
        // With steps it may fall over before that.
        for _ in 0..720 {
            if s.row.run.as_ref().is_some_and(|r| r.stage == Stage::Batch) {
                break;
            }
            s.run(TICK);
        }
        s.kinds.insert("v1".into(), Kind::NeverStarts);
        s.run(2 * 3_600_000);
        s
    };
    let mut stuck = 0;
    for seed in 0..40 {
        let mut s = world(seed, &[]);
        let at = format!("seed {seed}: {:?}", s.row);
        if s.row.run.as_ref().is_none_or(|r| r.stage != Stage::Back) {
            continue;
        }
        stuck += 1;
        assert!(matches!(s.said, Some(Step::Failed(_))), "{at}: {:?}", s.said);
        s.kinds.insert("v3".into(), Kind::Good);
        s.wanted = "v3".into();
        s.run(2 * 3_600_000);
        assert_eq!(s.row.stable.as_ref().unwrap().version, "v3", "{at}");
        // The same with an order, once the version itself is right.
        let mut s = world(seed, &[]);
        s.kinds.insert("v2".into(), Kind::Good);
        s.row.order = Some((kermanich_proto::change::RolloutOrder::Retry, "ann".into()));
        s.run(2 * 3_600_000);
        assert_eq!(s.row.stable.as_ref().unwrap().version, "v2", "{at}");
    }
    assert!(stuck > 10, "{stuck}");
    let missed = (0..40).any(|seed| {
        let mut s = world(seed, &[Rule::LeaveAStuckWayBack]);
        s.kinds.insert("v3".into(), Kind::Good);
        s.wanted = "v3".into();
        s.run(2 * 3_600_000);
        s.row.stable.as_ref().unwrap().version != "v3"
    });
    OFF.with_borrow_mut(Vec::clear);
    assert!(missed, "nobody notices that LeaveAStuckWayBack is missing");
}
/// A newer commit comes in the middle of a rollout. The copies of the version between must not all go
/// at once.
#[test]
fn a_newer_version_in_the_middle_takes_no_copies_away() {
    let fewest = |seed: u64, off: &[Rule]| {
        let mut s = settled_sim(seed, off);
        for v in ["v2", "v3"] {
            s.kinds.insert(v.into(), Kind::Good);
        }
        (s.wanted, s.fewest) = ("v2".into(), usize::MAX);
        let wait = s.dice.u64(0..1_500_000);
        s.run(wait);
        s.wanted = "v3".into();
        s.run(5 * 3_600_000);
        assert_eq!(s.row.stable.as_ref().unwrap().version, "v3", "seed {seed}: {:?}", s.row);
        OFF.with_borrow_mut(Vec::clear);
        s.fewest
    };
    for seed in 0..200 {
        // With steps the old version may have given away what its share of the traffic does not need.
        assert!(fewest(seed, &[]) >= 3, "seed {seed}: {}", fewest(seed, &[]));
    }
    let bad = (0..200).any(|s| fewest(s, &[Rule::EnoughServeMeanwhile]) < 3);
    assert!(bad, "nobody notices that EnoughServeMeanwhile is missing");
}

/// `patched` is only said in an installation for tests. Without it a newer version waits, as before.
#[test]
fn only_a_patch_ends_a_watch_and_the_stable_version_stays() {
    for (patched, stage) in [(false, Stage::Watch), (true, Stage::Watch), (true, Stage::Hold)] {
        let known = |v: &str| crate::rollout::Known { version: v.into(), base: format!("base-{v}") };
        let mut s = Sim::new(4);
        for v in ["v2", "v3"] {
            s.kinds.insert(v.into(), Kind::Good);
        }
        (s.wanted, s.patches) = ("v3".into(), patched);
        s.row.stable = Some(known("v1"));
        s.row.run = Some(crate::rollout::Run {
            id: "x".into(),
            to: known("v2"),
            from: Some(known("v1")),
            stage,
            step: 0,
            since: s.now,
            started: s.now,
            note: String::new(),
            stuck: None,
            compare: None,
            restarts: 0,
        });
        let (row, say) = crate::rollout::advance(&s.row, &s.facts(), &s.o.id);
        let cut = patched && stage == Stage::Watch;
        let run = row.run.unwrap();
        // During a hold nothing is new: the newer version takes the place of the one that is tried.
        assert_eq!(run.to.version, if cut || stage == Stage::Hold { "v3" } else { "v2" });
        assert_eq!((row.stable, run.from), (Some(known("v1")), Some(known("v1"))));
        let crate::rollout::Say::Wait(text) = say else { panic!("{say:?}") };
        assert_eq!(text.contains("The version to go back to stays v1"), cut, "{text}");
        // Only other secrets: nobody patched anything.
        let mut f = s.facts();
        f.wanted = Ok(crate::rollout::Known { version: "v2+new".into(), base: known("v2").base });
        let (row, _) = crate::rollout::advance(&s.row, &f, &s.o.id);
        assert_eq!(row.run.unwrap().to.version == "v2", stage == Stage::Watch);
    }
}
