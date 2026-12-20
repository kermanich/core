//! What nodes and copies used in the last hour. In memory only: an idle installation writes nothing,
//! and a restart of the core begins a new hour.
use kermanich_model::Id;
use kermanich_proto::{
    client::Point,
    node::{CopyUse, Pulse},
};
use std::collections::{BTreeMap, VecDeque};

/// One point in this time.
pub const EVERY_MS: u64 = 15_000;
const KEEP_MS: u64 = 3_600_000;

#[derive(Default)]
pub struct Line {
    /// The counters behind the newest point.
    before: Option<(u64, Counters)>,
    pub points: VecDeque<Point>,
    pub out_of_memory: u64,
}
#[derive(Clone, Copy, Default)]
struct Counters {
    cpu_usec: u64,
    requests: Option<(u64, u64)>,
}
impl Line {
    fn add(&mut self, now: u64, c: Counters, memory: u64, disk: u64) {
        if let Some((at, b)) = self.before {
            let ms = now.saturating_sub(at);
            // Pulses come every 5 s; a little early still counts.
            if ms + 1_000 < EVERY_MS {
                return;
            }
            let a_second = |new: u64, old: u64, unit: u64| {
                let per = u128::from(new - old) * u128::from(unit) / u128::from(ms.max(1));
                u32::try_from(per).unwrap_or(u32::MAX)
            };
            let requests = c.requests.zip(b.requests);
            // A counter that fell begins anew, and after a long gap a mean says nothing.
            if c.cpu_usec >= b.cpu_usec && ms < 4 * EVERY_MS {
                let of = |f: fn((u64, u64)) -> u64| {
                    let (new, old) = requests.map(|(n, o)| (f(n), f(o)))?;
                    (new >= old).then(|| a_second(new, old, 1_000_000))
                };
                self.points.push_back(Point {
                    at: now,
                    cpu_milli: a_second(c.cpu_usec, b.cpu_usec, 1),
                    memory_kib: (memory >> 10).try_into().unwrap_or(u32::MAX),
                    requests_milli: of(|r| r.0),
                    failed_milli: of(|r| r.1),
                    disk_kib: disk >> 10,
                });
            }
        }
        self.before = Some((now, c));
        while self.points.front().is_some_and(|p| p.at + KEEP_MS < now) {
            self.points.pop_front();
        }
    }
}
#[derive(Default)]
pub struct History {
    pub copies: BTreeMap<Id, Line>,
    pub nodes: BTreeMap<Id, Line>,
}
impl History {
    pub fn add(&mut self, node: &Id, p: &Pulse, now: u64) {
        for CopyUse { copy, cpu_usec, memory, out_of_memory, requests, .. } in &p.copies {
            let l = self.copies.entry(copy.clone()).or_default();
            l.out_of_memory = *out_of_memory;
            l.add(now, Counters { cpu_usec: *cpu_usec, requests: *requests }, *memory, 0);
        }
        if p.cpu_usec > 0 {
            let used = |size: u64, free: u64| size.saturating_sub(free);
            let c = Counters { cpu_usec: p.cpu_usec, requests: None };
            // Free memory is remembered; the caller knows the size of the machine.
            self.nodes.entry(node.clone()).or_default().add(
                now,
                c,
                p.memory_free,
                used(p.disk_size, p.disk_free),
            );
        }
        let old = |l: &mut Line| l.before.is_some_and(|b| b.0 + KEEP_MS > now);
        self.copies.retain(|_, l| old(l));
        self.nodes.retain(|_, l| old(l));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pulse(copy: &Id, cpu_usec: u64, requests: Option<(u64, u64)>) -> Pulse {
        let c = CopyUse {
            copy: copy.clone(),
            cpu_usec,
            memory: 4 << 20,
            out_of_memory: 1,
            requests,
            cpu_pressure: None,
            memory_pressure: None,
        };
        Pulse { cpu_usec, disk_size: 10 << 10, disk_free: 4 << 10, copies: vec![c], ..Pulse::default() }
    }
    #[test]
    fn rates_and_what_is_forgotten() {
        let (mut h, node, copy) = (History::default(), Id::fresh(), Id::fresh());
        // Half a CPU and two requests a second, one of them failed.
        for i in 0..=2000u64 {
            let (at, n) = (i * 5_000, i * 10);
            h.add(&node, &pulse(&copy, i * 2_500_000, Some((n, n / 2))), at);
        }
        let l = &h.copies[&copy];
        assert_eq!(l.points.len(), 241);
        let p = l.points.back().unwrap();
        assert_eq!((p.cpu_milli, p.memory_kib), (500, 4096));
        assert_eq!((p.requests_milli, p.failed_milli), (Some(2000), Some(1000)));
        assert_eq!(h.nodes[&node].points.back().unwrap().disk_kib, 6);
        // A counter that falls gives no point instead of a wild one, and unknown stays unknown.
        let n = l.points.len();
        h.add(&node, &pulse(&copy, 0, None), 10_015_000);
        assert!(h.copies[&copy].points.len() <= n);
        h.add(&node, &pulse(&copy, 15_000_000, None), 10_030_000);
        let p = *h.copies[&copy].points.back().unwrap();
        assert_eq!((p.cpu_milli, p.requests_milli), (1000, None));
        h.add(&node, &Pulse { cpu_usec: 1, ..Pulse::default() }, 20_000_000);
        assert!(h.copies.is_empty());
    }
}
