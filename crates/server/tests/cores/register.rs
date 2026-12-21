//! Whether what clients saw of one value can have happened in one order that respects real time. It knows
//! only questions and answers, and nothing about revisions, members or how the store works.
//!
//! For a value that is never written twice no search is needed (Gibbons and Korach, "Testing shared
//! memories", 1997, theorem 4.2). Every value has the time between the first end and the last begin of the operations
//! that know it. If it ends before it begins somewhere else, the value must have stood for that whole time,
//! and no other one may have.
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug)]
pub enum Saw {
    /// `false`: nobody knows whether it was written.
    Wrote(u64, bool),
    Read(u64),
}
#[derive(Clone, Copy, Debug)]
pub struct Op {
    pub begin: u64,
    pub end: u64,
    pub saw: Saw,
}

/// `first`: the value at the beginning.
pub fn check(first: u64, all: &[Op]) -> Result<(), String> {
    #[derive(Debug)]
    struct Zone {
        written: Option<u64>,
        first_end: u64,
        last_begin: u64,
    }
    let mut zones: BTreeMap<u64, Zone> = BTreeMap::new();
    zones.insert(first, Zone { written: Some(0), first_end: 0, last_begin: 0 });
    for o in all {
        let (value, end) = match o.saw {
            Saw::Read(v) | Saw::Wrote(v, true) => (v, o.end),
            Saw::Wrote(v, false) => (v, u64::MAX),
        };
        let z = zones.entry(value).or_insert(Zone { written: None, first_end: u64::MAX, last_begin: 0 });
        if let Saw::Wrote(..) = o.saw
            && z.written.replace(o.begin).is_some()
        {
            return Err(format!("{value} was written twice, and this check cannot judge that"));
        }
        z.first_end = z.first_end.min(end);
        z.last_begin = z.last_begin.max(o.begin);
    }
    for o in all {
        let Saw::Read(v) = o.saw else { continue };
        match zones[&v].written {
            None => return Err(format!("{o:?}: nobody has ever written that")),
            Some(begin) if begin > o.end => return Err(format!("{o:?}: it was written only later")),
            Some(_) => {}
        }
    }
    // A write that nobody has seen and that may not have happened says nothing.
    zones.retain(|_, z| z.first_end < u64::MAX);
    let (long, short): (Vec<_>, Vec<_>) = zones.iter().partition(|(_, z)| z.first_end < z.last_begin);
    let mut long: Vec<_> = long.into_iter().map(|(v, z)| (z.first_end, z.last_begin, v)).collect();
    long.sort();
    for w in long.windows(2) {
        if w[1].0 < w[0].1 {
            return Err(format!(
                "{} stood from {} to {}, and {} from {} to {}",
                w[0].2, w[0].0, w[0].1, w[1].2, w[1].0, w[1].1
            ));
        }
    }
    for (v, z) in short {
        // All who know it were under way at the same time, so it needs one moment between these two.
        let i = long.partition_point(|l| l.0 < z.last_begin);
        if let Some(l) = i.checked_sub(1).map(|i| long[i]).filter(|l| z.first_end < l.1) {
            return Err(format!(
                "{v} was there between {} and {}, while {} stood",
                z.last_begin, z.first_end, l.2
            ));
        }
    }
    Ok(())
}

#[test]
fn tells_right_from_wrong() {
    let w = |begin, end, v| Op { begin, end, saw: Saw::Wrote(v, true) };
    let u = |begin, end, v| Op { begin, end, saw: Saw::Wrote(v, false) };
    let r = |begin, end, v| Op { begin, end, saw: Saw::Read(v) };
    let good: [&[Op]; 5] = [
        &[w(1, 2, 5), r(3, 4, 5)],
        // Both at once: either order, but the same for everybody.
        &[w(1, 9, 5), w(1, 9, 6), r(2, 3, 5), r(4, 5, 6), r(10, 11, 6)],
        &[r(1, 2, 0), w(1, 3, 5), r(1, 3, 0)],
        // An unclear write may show up late, or never.
        &[u(1, 2, 5), r(3, 4, 0), r(5, 6, 5)],
        &[u(1, 2, 5), r(3, 4, 0)],
    ];
    for h in good {
        assert_eq!(check(0, h), Ok(()), "{h:?}");
    }
    let bad: [&[Op]; 7] = [
        // Lost, stale, from nowhere, from the future.
        &[w(1, 2, 5), r(3, 4, 0)],
        &[w(1, 2, 5), w(3, 4, 6), r(5, 6, 5)],
        &[r(1, 2, 7)],
        &[r(1, 2, 5), w(3, 4, 5)],
        // Two readers saw two orders.
        &[w(1, 2, 5), w(1, 9, 6), r(3, 4, 6), r(5, 6, 5)],
        &[u(1, 2, 5), r(3, 4, 5), r(5, 6, 0)],
        &[w(1, 2, 5), w(3, 4, 6), r(1, 9, 5), r(5, 6, 5)],
    ];
    for h in bad {
        assert!(check(0, h).is_err(), "{h:?}");
    }
}
/// Against a search through all orders, on many small histories.
#[test]
fn agrees_with_a_search() {
    fn search(now: u64, left: &[Op]) -> bool {
        let certain = |o: &Op| !matches!(o.saw, Saw::Wrote(_, false));
        if !left.iter().any(certain) {
            return true;
        }
        let first_end = left.iter().filter(|o| certain(o)).map(|o| o.end).min().unwrap();
        (0..left.len()).filter(|i| left[*i].begin <= first_end).any(|i| {
            let mut rest = left.to_vec();
            match rest.remove(i).saw {
                Saw::Wrote(v, _) => search(v, &rest),
                Saw::Read(v) => v == now && search(now, &rest),
            }
        })
    }
    let mut rng = fastrand::Rng::with_seed(7);
    let (mut good, mut bad) = (0, 0);
    for _ in 0..60_000 {
        let n = rng.u64(1..7);
        // No two moments are the same.
        let mut times: Vec<u64> = (1..=2 * n).collect();
        rng.shuffle(&mut times);
        let ops = (0..n).map(|i| {
            let (a, b) = (times[2 * i as usize], times[2 * i as usize + 1]);
            let saw = match rng.u8(..5) {
                0 | 1 => Saw::Wrote(i + 1, true),
                2 => Saw::Wrote(i + 1, false),
                _ => Saw::Read(rng.u64(0..=n)),
            };
            Op { begin: a.min(b), end: a.max(b), saw }
        });
        let ops: Vec<Op> = ops.collect();
        let want = search(0, &ops);
        assert_eq!(check(0, &ops).is_ok(), want, "{ops:?}: {:?}", check(0, &ops));
        if want { good += 1 } else { bad += 1 }
    }
    assert!(good > 5000 && bad > 5000, "{good} {bad}");
}
