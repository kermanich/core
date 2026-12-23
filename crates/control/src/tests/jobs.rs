//! Schedules, attempts and overlap with a node, plans that somebody has seen, logs and commands.
use super::{shop::Shop, *};
use crate::{
    db::{RunRow, RunState},
    world::sleep_ms,
};
use kermanich_model::State;
use kermanich_proto::node::{Phase, SessionEvent};

const MINUTE: u64 = 60_000;

fn job(spec: &str, args: &str) -> Tree {
    let target = format!("target: {TARGET}\ninstallation: e2e\nnamespace: /shop\n");
    let x = format!(
        "kind: Job\nname: j\nspec:\n  pod:\n    containers:\n      main:\n        \
         image: r.example/j@sha256:{}\n        args: {args}\n        \
         resources: {{cpu: 100m, memory: 64Mi}}\n{spec}",
        "a".repeat(64)
    );
    Tree::from([("targets/dev/target.yaml".into(), target.into()), ("targets/dev/j.yaml".into(), x.into())])
}
async fn with(seed: u64, files: Tree) -> Shop {
    let mut s = Shop::new(seed);
    s.files = files;
    s.commit().await.unwrap();
    s
}
fn runs(s: &Shop) -> Vec<RunRow> {
    let v = s.core().db.view();
    v.runs(&v.named(&target_id(), "Job/j").unwrap().id)
}

/// Every start of the schedule exactly once, however often the core dies.
#[test]
fn a_schedule_with_a_core_that_dies() {
    for seed in 0..6 {
        paused(async move {
            let every = "  schedule: {cron: \"*/5 * * * *\"}\n";
            let mut s = with(seed, job(every, "[work]")).await;
            let mut dice = fastrand::Rng::with_seed(seed);
            for _ in 0..24 {
                s.start(dice.i64(1..12), dice.bool());
                sleep_ms(4 * MINUTE + 40_000).await;
                s.start(i64::MAX, false);
                sleep_ms(20_000).await;
            }
            sleep_ms(MINUTE).await;
            let all = runs(&s);
            let causes: BTreeSet<&str> = all.iter().map(|r| r.cause.as_str()).collect();
            assert_eq!(causes.len(), all.len(), "no start happened twice");
            assert!((23..=25).contains(&all.len()), "{} runs in two hours", all.len());
            assert!(all.iter().all(|r| r.state == RunState::Succeeded && r.attempt == 1), "{all:?}");
            assert_eq!(s.node.see(|n| n.started), all.len());
            s.fine();
        });
    }
}

/// After a long time without a core only the last missed start is made up for, if it is not too late.
#[test]
fn missed_starts() {
    for (within, want) in [("", 2), (", startWithin: 1m", 1)] {
        paused(async move {
            let mut s =
                with(1, job(&format!("  schedule: {{cron: \"0 * * * *\"{within}}}\n"), "[work]")).await;
            s.until(3700, "the first", async || runs(&s).len() == 1).await;
            sleep_ms(10 * MINUTE).await;
            s.start(1, false);
            sleep_ms(5 * 60 * MINUTE).await;
            s.start(i64::MAX, false);
            sleep_ms(5 * MINUTE).await;
            assert_eq!(runs(&s).len(), want);
        });
    }
}

#[test]
fn attempts_and_overlap() {
    for (spec, attempts) in [
        ("  runOnce: a\n", 3),
        ("  runOnce: a\n  attempts: 2\n", 2),
        ("  runOnce: a\n  guarantee: atMostOnce\n", 1),
        ("  runOnce: a\n  noRetryOn: [1]\n", 1),
    ] {
        paused(async move {
            let s = with(2, job(spec, "[broken]")).await;
            sleep_ms(30 * MINUTE).await;
            let r = &runs(&s)[..];
            assert!(
                r.len() == 1 && r[0].state == RunState::Failed && r[0].attempt == attempts,
                "{spec}{r:?}"
            );
            assert_eq!(s.node.see(|n| n.started), attempts as usize);
            let status = s.core().status().await;
            assert_eq!(status.get("problems").and_then(Value::as_list).map(|l| l.len()), Some(1));
            s.fine();
        });
    }
    // A run takes 150 seconds and one is due every minute.
    for (overlap, most) in [("skip", 1), ("replace", 1), ("allow", 3)] {
        paused(async move {
            let spec = format!("  schedule: {{cron: \"* * * * *\"}}\n  overlap: {overlap}\n");
            let s = with(3, job(&spec, "[sleep, \"150\"]")).await;
            let mut seen = 0;
            for _ in 0..30 * 60 {
                sleep_ms(1000).await;
                seen = seen
                    .max(s.node.see(|n| {
                        n.copies.values().filter(|c| !c.stop && c.phase != Phase::Finished).count()
                    }));
            }
            let all = runs(&s);
            let ok = all.iter().filter(|r| r.state == RunState::Succeeded).count();
            let fits = match overlap {
                "skip" => (8..=11).contains(&ok),
                "replace" => ok == 0 && all.len() >= 25,
                _ => ok >= 25,
            };
            assert!(fits && seen == most, "{overlap}: {ok} of {} ended well, {seen} at once", all.len());
            s.fine();
        });
    }
    // The deadline ends what hangs.
    paused(async {
        let s = with(4, job("  runOnce: a\n  deadline: 2m\n", "[sleep, \"90000\"]")).await;
        sleep_ms(10 * MINUTE).await;
        assert_eq!(runs(&s)[0].state, RunState::Failed);
        assert!(s.node.see(|n| n.copies.is_empty()));
    });
}

/// What was not in the plan that a person saw waits for one.
#[test]
fn a_delete_that_nobody_has_seen() {
    for seen in [true, false] {
        paused(async move {
            let mut all = job("  runOnce: a\n", "[work]");
            // One delete of many objects is nothing special.
            for i in 0..20 {
                let other = format!("kind: Config\nname: c{i}\nspec: {{empty: true}}\n");
                all.insert(format!("targets/dev/c{i}.yaml"), other.into());
            }
            let s = Shop::new(5);
            let (files, target) = (all.clone().into_iter().collect(), "targets/dev".to_owned());
            s.core().ask(Request::Apply { files, target, expect: None }).await.unwrap();
            s.settles(60).await;
            let files: Vec<_> = all.into_iter().filter(|f| !f.0.ends_with("j.yaml")).collect();
            let target = "targets/dev".to_owned();
            let q = Request::Plan { files: files.clone(), target: target.clone() };
            let Reply::Plan(p) = s.core().ask(q).await.unwrap() else { panic!() };
            let hash = if seen { p.hash } else { "0".repeat(64) };
            s.core().ask(Request::Apply { files, target, expect: Some(hash) }).await.unwrap();
            sleep_ms(MINUTE).await;
            assert_eq!(
                s.state("Job/j"),
                (!seen).then_some(State::Wanted),
                "it goes on until somebody permits it"
            );
            if !seen {
                assert_eq!(s.allow().await.len(), 1);
                s.until(60, "it goes", async || s.state("Job/j").is_none()).await;
            }
        });
    }
}

#[test]
fn logs_and_commands() {
    paused(async {
        let mut s = Shop::new(6);
        s.commit().await.unwrap();
        s.settles(300).await;
        let (namespace, label) = ("/shop".to_owned(), "Service/shop".to_owned());
        let logs = Request::Logs {
            namespace: namespace.clone(),
            label: label.clone(),
            container: None,
            copy: None,
            tail: 10,
            follow: false,
        };
        let input = b"typed\n".to_vec();
        let exec = Request::Exec {
            namespace,
            label,
            container: None,
            command: vec!["cat".into()],
            input: input.clone(),
            copy: None,
            terminal: None,
            more: false,
        };
        for (r, want) in [(logs, b"a line\n".to_vec()), (exec, [input, b"a line\n".to_vec()].concat())] {
            let (tx, mut rx) = mpsc::channel(100);
            let last = s.core().api.answer("test", r, &tx).await.unwrap();
            assert!(
                matches!(last, Reply::Session(SessionEvent::Ended { exit_code: Some(0), .. })),
                "{last:?}"
            );
            let mut got = vec![];
            while let Ok(Reply::Session(SessionEvent::Output { bytes, .. })) = rx.try_recv() {
                got.extend(bytes);
            }
            assert_eq!(got, want);
        }
        let audit = s.core().db.view().audit();
        assert!(audit.iter().any(|a| a.what == "command run inside"));
    });
}

/// Found with a real program: the output of a job was gone in the moment in which it ended.
#[test]
fn the_output_of_the_last_run_stays_for_a_day() {
    paused(async {
        let s = Shop::new(7);
        let apply = async |files: Tree| {
            let (files, target) = (files.into_iter().collect(), "targets/dev".to_owned());
            s.core().ask(Request::Apply { files, target, expect: None }).await.unwrap();
        };
        // Two of them do not fit on the node at once.
        let big = |spec: &str| {
            let mut t = job(spec, "[work]");
            for x in t.values_mut() {
                *x = String::from_utf8(x.clone()).unwrap().replace("64Mi", "5Gi").into();
            }
            t
        };
        apply(big("  runOnce: a\n")).await;
        s.settles(60).await;
        let logs = async || {
            let (tx, mut rx) = mpsc::channel(100);
            let r = Request::Logs {
                namespace: "/shop".into(),
                label: "Job/j".into(),
                container: None,
                copy: None,
                tail: 10,
                follow: false,
            };
            s.core().api.answer("test", r, &tx).await?;
            Ok::<_, kermanich_proto::Fault>(matches!(
                rx.try_recv(),
                Ok(Reply::Session(SessionEvent::Output { .. }))
            ))
        };
        sleep_ms(MINUTE).await;
        assert!(logs().await.unwrap());
        let kept = || s.core().db.view().copies(&s.core().db.view().named(&target_id(), "Job/j").unwrap().id);
        let first = kept();
        assert!(first.len() == 1 && first[0].is_finished());
        // Only the last one, and it does not keep the next one from starting.
        apply(big("  runOnce: b\n")).await;
        s.until(60, "the second run", async || {
            kept().len() == 1 && kept()[0].id != first[0].id && kept()[0].is_finished()
        })
        .await;
        sleep_ms(25 * 60 * MINUTE).await;
        assert!(kept().is_empty());
        assert_eq!(logs().await.unwrap_err().code, "NotFound");
    });
}

/// Several services name one job. Each asks for a run of its own, one after the other, and nobody is at fault.
#[test]
fn services_that_share_a_job_take_turns() {
    paused(async {
        let mut files = job("", "[sleep, \"60\"]");
        for n in ["a", "b", "c"] {
            let x = format!(
                "kind: Service\nname: {n}\nspec:\n  rollout: {{before: [{{run: Job/j}}], firstCopyFor: 5s}}\n  pod:\n    \
                 containers:\n      main:\n        image: r.example/s@sha256:{}\n        args: [serve]\n        \
                 resources: {{cpu: 100m, memory: 64Mi}}\n",
                "b".repeat(64)
            );
            files.insert(format!("targets/dev/{n}.yaml"), x.into());
        }
        let s = with(5, files).await;
        let mut waited = false;
        for _ in 0..4 * 60 {
            sleep_ms(1000).await;
            for n in ["a", "b", "c"] {
                let v = s.core().db.view();
                let o = v.named(&target_id(), &format!("Service/{n}"));
                if let Some(c) = o.as_ref().and_then(|o| o.condition("Ready")) {
                    assert!(c.reason != "StillRunning", "{n}: {c:?}");
                    waited |= c.text.contains("another run of Job/j");
                }
            }
        }
        assert!(waited, "nobody said why it waits");
        let all = runs(&s);
        assert!(all.len() == 3 && all.iter().all(|r| r.state == RunState::Succeeded), "{all:?}");
        // One minute each, and only seconds between them.
        assert!(all[2].ended - all[0].started < 210_000, "{all:?}");
        s.fine();
    });
}

/// A database that was lost and made anew, empty, needs its migration again: once, and only once.
#[test]
fn a_run_once_job_runs_again_for_new_data() {
    paused(async {
        let mut s = Shop::new(7);
        s.commit().await.unwrap();
        let db = s.core().db.clone();
        let migrate = || {
            let v = db.view();
            v.named(&target_id(), "Job/migrate").map(|j| v.runs(&j.id)).unwrap_or_default()
        };
        s.until(300, "the first run", async || migrate().len() == 1).await;
        let old = db.view().named(&target_id(), "Postgres/orders").unwrap();
        let mut new = old.clone();
        new.engine_state = Value::map([("made", Value::Int(2))]);
        let mut tx = db.tx("test");
        tx.save(Some(&old), &new);
        db.commit(tx).await.unwrap();
        s.until(300, "a run for the new data", async || migrate().len() == 2).await;
        sleep_ms(30 * MINUTE).await;
        let all = migrate();
        assert_eq!(all.len(), 2, "{all:?}");
        assert!(all.iter().any(|r| r.cause.ends_with(" Postgres/orders#2")), "{all:?}");
    });
}
