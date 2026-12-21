//! Is this version all right? Answers from what nodes counted in the last minutes, in memory.
//!
//! The four ways of having no number are kept apart, see `telemetry.md`, section 6. Nothing here
//! turns a missing number into 0.
use kermanich_model::Id;
use kermanich_proto::{
    health::{Answer, Measure, Question, State},
    numbers::{HttpCounts, Measured, Numbers},
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const KEEP_MS: u64 = 16 * 60_000;

/// How far the clock of a node may be ahead of ours.
const AHEAD_MS: u64 = 60_000;
/// A node sends every few seconds. More than this is a mistake, or not meant well.
const MOST: usize = 1_000;

#[derive(Default)]
pub struct Book {
    of: BTreeMap<Id, VecDeque<Numbers>>,
    /// Nodes whose last message came from the future.
    ahead: BTreeSet<Id>,
}

/// What happened within a window.
#[derive(Default)]
struct Sum {
    requests: u64,
    errors: u64,
    millis: BTreeMap<u32, u64>,
    /// Newest number, 0 if there is none.
    newest: u64,
}

impl Book {
    /// Numbers may come late and out of order, such as after a lost connection.
    pub fn add(&mut self, node: &Id, n: Numbers, now: u64) {
        // It would stay the newest one until that time comes.
        if n.at > now + AHEAD_MS {
            self.ahead.insert(node.clone());
            return;
        }
        self.ahead.remove(node);
        let all = self.of.entry(node.clone()).or_default();
        let at = all.partition_point(|x| x.at < n.at);
        if all.get(at).is_none_or(|x| x.at != n.at) {
            all.insert(at, n);
        }
        while all.len() > MOST || all.front().is_some_and(|x| x.at + KEEP_MS < now) {
            all.pop_front();
        }
        self.of.retain(|_, l| l.back().is_some_and(|x| x.at + KEEP_MS >= now));
    }
    /// Requests that are open now for all versions of a service, and whether every node has told.
    /// `None`: nobody has.
    pub fn active(&self, service: &Id, nodes: &[Id], from: u64) -> (Option<u64>, bool) {
        let one = |n: &Id| {
            let newest = self.of.get(n)?.back().filter(|x| x.at >= from)?;
            let mine = newest.versions.iter().filter(|v| v.service == *service);
            // A version that the proxy cannot count makes the sum unknown.
            mine.map(|v| v.http.known().map(|c| c.active)).sum::<Option<u64>>()
        };
        let told: Vec<u64> = nodes.iter().filter_map(one).collect();
        let complete = told.len() == nodes.len();
        ((!told.is_empty()).then(|| told.iter().sum()), complete)
    }
    /// `nodes` are all that could send it requests.
    pub fn ask(&self, q: &Question, nodes: &[Id], now: u64) -> Answer {
        let from = now.saturating_sub(q.window_ms);
        let (mut all, mut seen, mut missing) = (Sum::default(), 0, String::new());
        for n in nodes {
            if self.ahead.contains(n) {
                missing = "the clock of a node is more than a minute ahead".into();
            }
            let s = match self.of.get(n).map(|l| window(l, q, from, now)) {
                Some(Ok(s)) => s,
                Some(Err(why)) => {
                    missing = why;
                    continue;
                }
                None => continue,
            };
            all.requests += s.requests;
            all.errors += s.errors;
            all.newest = all.newest.max(s.newest);
            seen += u32::from(s.newest + q.max_age_ms >= now);
            for (k, x) in s.millis {
                *all.millis.entry(k).or_default() += x;
            }
        }
        let a = |state, value, reason: String| Answer {
            state,
            value,
            events: all.requests,
            seen,
            newest: all.newest,
            source: "live".into(),
            reason,
        };
        if all.newest == 0 {
            let why = if missing.is_empty() { "no node has sent numbers yet".into() } else { missing };
            return a(State::Failed, None, why);
        }
        if q.measure == Measure::Time && all.requests >= q.min_events && timed(&all) < q.min_events {
            let why = format!("the time of only {} requests is known", timed(&all));
            return a(State::NoData, None, why);
        }
        if all.requests < q.min_events {
            return a(
                State::NoData,
                None,
                format!("only {} requests, {} are needed", all.requests, q.min_events),
            );
        }
        if seen == 0 {
            return a(
                State::Stale,
                None,
                format!("the newest number is {} s old", (now - all.newest) / 1000),
            );
        }
        let value = match q.measure {
            Measure::Errors => all.errors * 1_000_000 / all.requests.max(1),
            Measure::Time => slowest(&all),
            Measure::Copies => return a(State::Failed, None, "nodes do not count that".into()),
        };
        if seen < q.reporters {
            return a(
                State::Partial,
                Some(value),
                format!("only {seen} of {} nodes sent numbers{}", q.reporters, because(&missing)),
            );
        }
        a(State::Value, Some(value), String::new())
    }
}
fn because(why: &str) -> String {
    if why.is_empty() { String::new() } else { format!(": {why}") }
}
/// Requests whose time is known. The proxy counts it later than the requests themselves.
fn timed(s: &Sum) -> u64 {
    s.millis.get(&u32::MAX).copied().unwrap_or(0)
}
/// Upper bound for 95 of 100 requests.
fn slowest(s: &Sum) -> u64 {
    let most = (timed(s) * 95).div_ceil(100);
    s.millis.iter().find(|(_, n)| **n >= most).map_or(u32::MAX.into(), |(ms, _)| u64::from(*ms))
}
/// What one node counted for one version, over all ports of the service.
fn window(l: &VecDeque<Numbers>, q: &Question, from: u64, now: u64) -> Result<Sum, String> {
    let mut out = Sum::default();
    let mut missing = None;
    let mut last: BTreeMap<u16, (u64, &HttpCounts)> = BTreeMap::new();
    for n in l.iter().filter(|n| n.at <= now + AHEAD_MS) {
        for v in n.versions.iter().filter(|v| v.service == q.object && v.version == q.version) {
            let c = match &v.http {
                Measured::Known(c) => c,
                Measured::Missing(why) => {
                    missing = Some(why.clone());
                    continue;
                }
            };
            missing = None;
            let before = last.insert(v.port, (n.at, c)).map(|b| b.1);
            if n.at < from {
                continue;
            }
            out.newest = n.at;
            let same = before.filter(|b| b.since == c.since && b.requests <= c.requests);
            // Without a number from before, only a counter that began within the window tells
            // what happened in it.
            if same.is_none() && c.since < from {
                continue;
            }
            let zero = HttpCounts::default();
            let b = same.unwrap_or(&zero);
            out.requests += c.requests - b.requests;
            out.errors += c.errors.saturating_sub(b.errors);
            for (ms, x) in &c.millis {
                let old = b.millis.iter().find(|m| m.0 == *ms).map_or(0, |m| m.1);
                *out.millis.entry(*ms).or_default() += x.saturating_sub(old);
            }
        }
    }
    match missing {
        Some(why) if out.newest == 0 => Err(why),
        _ => Ok(out),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kermanich_proto::numbers::VersionNumbers;

    fn numbers(at: u64, since: u64, requests: u64, errors: u64) -> Numbers {
        let http = HttpCounts {
            since,
            requests,
            errors,
            millis: vec![(10, requests / 2), (100, requests), (u32::MAX, requests)],
            ..HttpCounts::default()
        };
        version(at, Measured::Known(http))
    }
    fn version(at: u64, http: Measured<HttpCounts>) -> Numbers {
        let v = VersionNumbers {
            service: Id::from_parts(1, 1),
            port: 80,
            version: "v".into(),
            http,
            connections: Measured::Missing("-".into()),
        };
        Numbers { agent_started: 0, at, versions: vec![v] }
    }
    fn question(measure: Measure) -> Question {
        Question {
            object: Id::from_parts(1, 1),
            version: "v".into(),
            reporters: 2,
            measure,
            window_ms: 60_000,
            max_age_ms: 20_000,
            min_events: 100,
        }
    }
    /// Seen on the first real machines: 25 of 100 requests had no time yet, and a good version went back.
    #[test]
    fn a_time_that_comes_later_is_not_slow() {
        let node = [Id::from_parts(1, 7)];
        let q = Question { reporters: 1, ..question(Measure::Time) };
        let ask = |requests, quick, timed| {
            let mut book = Book::default();
            let millis = vec![(10, quick), (u32::MAX, timed)];
            let c = HttpCounts { since: 950_000, requests, millis, ..HttpCounts::default() };
            book.add(&node[0], version(999_000, Measured::Known(c)), 1_000_000);
            let a = book.ask(&q, &node, 1_000_000);
            (a.state, a.value)
        };
        assert_eq!(ask(400, 300, 300), (State::Value, Some(10)));
        assert_eq!(ask(400, 200, 300), (State::Value, Some(u32::MAX.into())), "some really are slow");
        assert_eq!(ask(400, 99, 99), (State::NoData, None));
        assert_eq!(ask(400, 0, 0), (State::NoData, None));
    }
    /// A machine started with its clock a day ahead. What it sent then must not stay the newest number.
    #[test]
    fn numbers_from_the_future_do_not_count() {
        let (node, now) = ([Id::from_parts(1, 7)], 1_000_000);
        let q = Question { reporters: 1, ..question(Measure::Errors) };
        let mut book = Book::default();
        let open = |at, active| {
            version(at, Measured::Known(HttpCounts { since: 7, active, ..HttpCounts::default() }))
        };
        book.add(&node[0], open(now + 24 * 3_600_000, 99), now);
        assert_eq!(book.active(&q.object, &node, now - 60_000), (None, false));
        assert!(book.ask(&q, &node, now).reason.contains("clock"));
        book.add(&node[0], open(now, 3), now);
        assert_eq!(book.active(&q.object, &node, now - 60_000), (Some(3), true));
        for i in 0..5_000 {
            book.add(&node[0], open(now + i, 3), now);
        }
        assert!(book.of[&node[0]].len() <= MOST);
    }
    #[test]
    fn five_answers() {
        let (a, b) = (Id::from_parts(1, 7), Id::from_parts(1, 8));
        let nodes = [a.clone(), b.clone()];
        let now = 1_000_000;
        let ask = |book: &Book, m| book.ask(&question(m), &nodes, now);
        let mut book = Book::default();
        assert_eq!(ask(&book, Measure::Errors).state, State::Failed);
        book.add(&a, version(now - 3, Measured::Missing("the proxy is down".into())), now);
        let x = ask(&book, Measure::Errors);
        assert_eq!((x.state, x.reason.as_str()), (State::Failed, "the proxy is down"));

        let mut book = Book::default();
        for i in 0..20 {
            // 10 requests and one error every 5 s, counted since long ago.
            book.add(&a, numbers(now - 95_000 + i * 5000, 7, 1000 + i * 10, 50 + i), now);
        }
        let x = ask(&book, Measure::Errors);
        assert_eq!((x.state, x.value, x.seen), (State::Partial, Some(100_000), 1), "{x:?}");
        assert_eq!(x.events, 130, "what happened before the window does not count");
        book.add(&b, numbers(now - 1000, 7, 5_000, 5_000), now);
        let x = ask(&book, Measure::Errors);
        assert_eq!((x.state, x.value), (State::Value, Some(100_000)), "one number alone tells no difference");
        assert_eq!(ask(&book, Measure::Time).value, Some(100));
        // The counter of the other node begins again within the window.
        book.add(&b, numbers(now - 500, now - 900, 70, 70), now);
        assert_eq!(ask(&book, Measure::Errors).value, Some((13 + 70) * 1_000_000 / 200));
        let later = book.ask(&question(Measure::Errors), &nodes, now + 30_000);
        assert_eq!(later.state, State::Stale);
        assert_eq!(book.ask(&question(Measure::Errors), &nodes, now + 55_000).state, State::NoData);
    }
}
