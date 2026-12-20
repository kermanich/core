//! A GitHub that loses answers, lags, limits and works late, a client that restarts, and a judge
//! who looks at what is really there.
use super::*;
use crate::sim::Faults;
use std::collections::BTreeMap;

const FAULTS: Faults = Faults { broken: 0.12, late: 0.08, limited: 0.04, lag_ms: 15_000 };

async fn world(seed: u64, off: &[Protection]) -> (Vec<String>, usize) {
    let mut dice = fastrand::Rng::with_seed(seed ^ 0xbeef);
    let time = Arc::new(Time::default());
    let sim = Sim::start(seed, time.clone()).await;
    sim.repository(REPO, false);
    let new = |kept: Kept| client(&sim, &time, off, |o| o.kept = kept.clone());
    let mut c = new(Kept::default());
    let pulls = [("a", false), ("b", false), ("c", true)].map(|(b, fork)| sim.pull(REPO, b, b, fork));
    let mut pulls = {
        let mut all = vec![];
        for n in pulls {
            all.push(c.pull(&repo(), n).await.unwrap());
        }
        all
    };
    sim.faults(FAULTS);
    let mut wanted: BTreeMap<u64, String> = BTreeMap::new();
    let mut failed = 0;
    for round in 0..60 {
        // The last rounds are calm, and everything has to come right by itself.
        let calm = round >= 40;
        if round == 40 {
            sim.faults(Faults::default());
        }
        for p in &mut pulls {
            if !calm && dice.u8(..10) == 0 {
                p.head = sim.push(REPO, p.number);
            }
            if !calm && dice.bool() || !wanted.contains_key(&p.number) {
                wanted.insert(p.number, format!("text {round} {}", p.number));
            }
        }
        let one = async |p: &Pull| {
            let text = &wanted[&p.number];
            let a = c.put_comment(&repo(), p, "plans", text).await;
            let b = c.put_check(&repo(), p, &check(Outcome::Waiting, text)).await;
            [a, b].into_iter().filter(|r| r.as_ref().is_err_and(|f| f.code != "Fork")).count()
        };
        let (x, y, z) = tokio::join!(one(&pulls[0]), one(&pulls[1]), one(&pulls[2]));
        failed = x + y + z;
        if !calm && dice.u8(..10) == 0 {
            c = new(c.kept().await);
        }
        time.advance(dice.u64(1_000..40_000));
    }
    let mut bad = sim.damage();
    if failed > 0 {
        bad.push(format!("unfinished: {failed} calls fail in calm times"));
    }
    for p in pulls.iter().filter(|p| !p.fork) {
        let text = &wanted[&p.number];
        if !sim.comments(REPO, p.number).iter().all(|c| c.ends_with(text.as_str())) {
            bad.push(format!("stale: comment on {}", p.number));
        }
        let checks = sim.checks(REPO);
        let now: Vec<_> = checks.iter().filter(|x| x["head_sha"] == p.head.as_str()).collect();
        if now.len() != 1 || now[0]["output"]["summary"] != text.as_str() {
            bad.push(format!("stale: check on {}", p.number));
        }
    }
    (bad, sim.writes().len())
}
fn many(off: &'static [Protection], worlds: u64) -> Vec<String> {
    let seeds: Vec<u64> = match std::env::var("SEED") {
        Ok(s) => vec![s.parse().unwrap()],
        Err(_) => (0..worlds).collect(),
    };
    let run = tokio::runtime::Runtime::new().unwrap();
    run.block_on(async {
        let all: Vec<_> =
            seeds.into_iter().map(|s| (s, tokio::spawn(async move { world(s, off).await }))).collect();
        let (mut bad, mut writes) = (vec![], 0);
        for (seed, t) in all {
            let (b, w) = t.await.unwrap_or_else(|e| panic!("SEED={seed}: {e}"));
            writes += w;
            bad.extend(b.into_iter().map(|b| format!("SEED={seed} {b}")));
        }
        println!("without {off:?}: {writes} writes, {} faults, first {:?}", bad.len(), bad.first());
        assert!(writes > 0);
        bad
    })
}

#[test]
fn hostile_worlds_without_damage() {
    let worlds = std::env::var("WORLDS").ok().and_then(|s| s.parse().ok()).unwrap_or(60);
    assert_eq!(many(&[], worlds), [""; 0]);
}

/// Nothing is there only for show: without it, the judge finds damage.
#[test]
fn every_missing_protection_is_found() {
    let cases: [(&'static [Protection], &str); 7] = [
        (&[Protection::Pace], "too fast"),
        (&[Protection::OneByOne], "parallel"),
        (&[Protection::Look], "double"),
        (&[Protection::Settle], "double"),
        (&[Protection::SettleAtStart], "double"),
        (&[Protection::NoForks], "fork"),
        (&[Protection::Obey], "impatient"),
    ];
    for (off, word) in cases {
        let bad = many(off, 40);
        assert!(bad.iter().any(|b| b.contains(word)), "nothing found without {off:?}");
    }
}
