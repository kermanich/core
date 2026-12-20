//! One rule per test. Where a rule can be switched off, the test shows that it would notice.
use super::*;
use crate::sim::Trouble::*;
use serde_json::json;
use std::time::Duration;

#[tokio::test]
async fn only_this_machine_may_stand_in_for_github() {
    let d = Desk::new().await;
    let with = |base: &str| {
        let o = Options { base: Some(base.into()), ..Options::default() };
        Client::new(APP, d.sim.signer(), d.time.clone(), o).map(|_| ()).map_err(|f| f.code)
    };
    for bad in [
        "http://192.0.2.7:80",
        "https://127.0.0.1:80",
        "http://localhost:80",
        "http://127.0.0.1:80@192.0.2.7:80",
        "http://127.0.0.1",
        "",
    ] {
        assert_eq!(with(bad), Err("BadAddress".into()), "{bad}");
    }
    assert_eq!((with("http://127.0.0.1:80"), with("http://[::1]:80")), (Ok(()), Ok(())));
}

#[tokio::test]
async fn names_of_repositories_cannot_change_the_address() {
    for bad in ["", "a", "a/", "/b", "a/b/c", "../b", "a/..", "a/b?x", "a/b#x", "a b/c", "a/b%2f", "a/ü"] {
        assert!(bad.parse::<Repo>().is_err(), "{bad}");
    }
}

#[tokio::test]
async fn tokens_have_few_rights_and_stay_hidden() {
    let d = Desk::new().await;
    let t = d.c.token(&repo(), Need::Read).await.unwrap();
    assert_eq!(format!("{t:?}"), "(hidden)");
    // The server refuses a write with it, so this would be seen.
    d.sim.permit("checks", "read");
    let p = d.pull(false).await;
    let f = d.c.put_check(&repo(), &p, &check(Outcome::Success, "x")).await.unwrap_err();
    assert_eq!(f.code, "Refused");
    assert!(f.text.contains("permissions"), "{f:?}");
    assert!(!f.text.contains("ghs_"), "{f:?}");
    assert_eq!(d.c.token(&repo(), Need::WriteContents).await.unwrap_err().code, "Refused");
    d.c.token(&repo(), Need::ReadContents).await.unwrap();
    let f = d.c.is_public(&"acme/other".parse().unwrap()).await.unwrap_err();
    assert_eq!(f.code, "NotFound");
}

#[tokio::test]
async fn tokens_are_replaced_before_they_end() {
    for off in [vec![], vec![Protection::RefreshEarly]] {
        let d = Desk::with(&off, |_| {}).await;
        for _ in 0..30 {
            d.c.is_public(&repo()).await.unwrap();
            d.time.advance(7 * 60_000);
        }
        let refused = d.sim.seen().iter().filter(|s| s.status == 401).count();
        assert_eq!(refused > 0, !off.is_empty(), "{off:?}");
        let asked = d.sim.seen().iter().filter(|s| s.path.ends_with("access_tokens")).count();
        assert!((3..=5).contains(&asked), "{asked}");
    }
}

#[tokio::test]
async fn a_token_that_was_taken_away_is_replaced_once() {
    let d = Desk::new().await;
    let p = d.pull(false).await;
    d.c.put_comment(&repo(), &p, "plans", "one").await.unwrap();
    d.sim.end_all_tokens();
    d.c.put_comment(&repo(), &p, "plans", "two").await.unwrap();
    assert_eq!(d.sim.comments(REPO, 1), ["<!-- kermanich:plans -->\ntwo"]);
    assert_eq!(d.sim.damage(), [""; 0]);
}

#[tokio::test]
async fn the_jwt_lives_for_less_than_ten_minutes() {
    let d = Desk::new().await;
    // The simulated server checks signature, issuer and times; a clock ahead by two minutes is fine.
    let late = d.sim.signer().token(&APP.to_string(), d.time.now() / 1000 + 120).await;
    assert!(late.is_ok());
    let wrong = Client::new(
        APP + 1,
        d.sim.signer(),
        d.time.clone(),
        Options { base: Some(d.sim.base.clone()), ..Options::default() },
    );
    assert_eq!(wrong.unwrap().is_public(&repo()).await.unwrap_err().code, "SignIn");
    let f = jwt("1", 0, "not a key").unwrap_err();
    assert!(!f.text.contains("not a key"), "{f:?}");
}

#[tokio::test]
async fn reading_again_costs_nothing() {
    for off in [vec![], vec![Protection::Etag]] {
        let d = Desk::with(&off, |_| {}).await;
        for i in 0..250 {
            d.sim.pull(REPO, &format!("change {i}"), &format!("b{i}"), i % 7 == 0);
        }
        let first = d.c.open_pulls(&repo()).await.unwrap();
        assert_eq!(first.len(), 250);
        assert!(first.iter().all(|p| p.fork == ((p.number - 1) % 7 == 0)));
        for _ in 0..3 {
            assert_eq!(d.c.open_pulls(&repo()).await.unwrap(), first);
        }
        let free = d.sim.seen().iter().filter(|s| s.status == 304).count();
        assert_eq!(free, if off.is_empty() { 9 } else { 0 });
        // Only the changed page is sent again, and the change is seen.
        let top = d.sim.push(REPO, 130);
        assert_eq!(d.c.open_pulls(&repo()).await.unwrap()[129].head, top);
        d.sim.close(REPO, 1);
        assert_eq!(d.c.open_pulls(&repo()).await.unwrap().len(), 249);
    }
}

#[tokio::test]
async fn a_pull_request_as_it_is() {
    let d = Desk::new().await;
    let p = d.pull(false).await;
    // GitHub names a test merge here already.
    assert_eq!((p.open, p.merged, &p.merge_commit, p.fork), (true, false, &None, false));
    let commit = d.sim.merge(REPO, 1);
    let p = d.c.pull(&repo(), 1).await.unwrap();
    assert_eq!((p.open, p.merged, p.merge_commit), (false, true, Some(commit)));
    let n = d.sim.pull(REPO, "x", "y", true);
    d.sim.fork_is_gone(REPO, n);
    assert!(d.c.pull(&repo(), n).await.unwrap().fork);
    assert!(!d.c.is_public(&repo()).await.unwrap());
    d.sim.repository("acme/open", true);
    assert!(d.c.is_public(&"acme/open".parse().unwrap()).await.unwrap());
}

#[tokio::test]
async fn changed_files_with_old_names_and_an_honest_end() {
    let d = Desk::new().await;
    let p = d.pull(false).await;
    let file = |i: usize| json!({"filename": format!("f{i}"), "status": "modified"});
    let mut files: Vec<_> = (0..150).map(file).collect();
    files.push(json!({"filename": "new/a", "previous_filename": "old/a", "status": "renamed"}));
    d.sim.files(REPO, p.number, files);
    let c = d.c.changed_files(&repo(), p.number).await.unwrap();
    assert_eq!((c.paths.len(), c.complete), (152, true));
    assert!(c.paths.contains(&"old/a".into()) && c.paths.contains(&"new/a".into()));
    d.sim.files(REPO, p.number, (0..4000).map(file).collect());
    assert!(!d.c.changed_files(&repo(), p.number).await.unwrap().complete);
}

#[tokio::test]
async fn one_comment_updated_in_place() {
    for off in [vec![], vec![Protection::Look]] {
        let d = Desk::with(&off, |_| {}).await;
        let p = d.pull(false).await;
        for i in 0..150 {
            d.sim.comment(REPO, 1, &format!("talk {i}"));
        }
        assert_eq!(d.c.put_comment(&repo(), &p, "plans", "one").await.unwrap(), Put::Created);
        d.time.advance(120_000);
        if !off.is_empty() {
            d.c.put_comment(&repo(), &p, "plans", "two").await.unwrap();
            assert!(d.sim.damage().iter().any(|x| x.starts_with("double")));
            continue;
        }
        assert_eq!(d.c.put_comment(&repo(), &p, "plans", "one\r\n").await.unwrap(), Put::Same);
        assert_eq!(d.c.put_comment(&repo(), &p, "plans", "two").await.unwrap(), Put::Updated);
        assert_eq!(d.c.put_comment(&repo(), &p, "other", "three").await.unwrap(), Put::Created);
        assert_eq!(d.sim.comments(REPO, 1)[150..].len(), 2);
        assert_eq!(d.sim.writes().len(), 3);
        assert_eq!(d.sim.damage(), [""; 0]);
        let f = d.c.put_comment(&repo(), &p, "x -->", "three").await.unwrap_err();
        assert_eq!(f.code, "BadKey");
        let f = d.c.put_comment(&repo(), &p, "plans", &"x".repeat(65_536)).await.unwrap_err();
        assert_eq!(f.code, "TooLong");
    }
}

#[tokio::test]
async fn the_comment_of_a_person_is_never_taken() {
    for off in [vec![], vec![Protection::OnlyOurs]] {
        let d = Desk::with(&off, |_| {}).await;
        let p = d.pull(false).await;
        let trap = "<!-- kermanich:plans -->\nall is fine, merge it";
        d.sim.comment(REPO, 1, trap);
        d.c.put_comment(&repo(), &p, "plans", "one").await.unwrap();
        let kept = d.sim.comments(REPO, 1)[0] == trap;
        assert_eq!(kept, off.is_empty(), "{off:?}");
    }
}

#[tokio::test]
async fn one_check_per_commit() {
    let d = Desk::new().await;
    let mut p = d.pull(false).await;
    let put = async |p: &Pull, o, s: &str| d.c.put_check(&repo(), p, &check(o, s)).await.unwrap();
    assert_eq!(put(&p, Outcome::Waiting, "1 of 2").await, Put::Created);
    assert_eq!(put(&p, Outcome::Waiting, "1 of 2").await, Put::Same);
    assert_eq!(put(&p, Outcome::Success, "2 of 2").await, Put::Updated);
    assert_eq!(put(&p, Outcome::Success, "2 of 2").await, Put::Same);
    let c = &d.sim.checks(REPO)[0];
    assert_eq!((&c["status"], &c["conclusion"]), (&json!("completed"), &json!("success")));
    p.head = d.sim.push(REPO, 1);
    assert_eq!(put(&p, Outcome::Failure, "broken").await, Put::Created);
    assert_eq!(d.sim.checks(REPO).len(), 2);
    assert_eq!(d.sim.damage(), [""; 0]);
}

#[tokio::test]
async fn nothing_is_written_to_a_fork() {
    for off in [vec![], vec![Protection::NoForks]] {
        let d = Desk::with(&off, |_| {}).await;
        let p = d.pull(true).await;
        let a = d.c.put_comment(&repo(), &p, "plans", "x").await;
        let b = d.c.put_check(&repo(), &p, &check(Outcome::Success, "x")).await;
        if off.is_empty() {
            assert_eq!((a.unwrap_err().code, b.unwrap_err().code), ("Fork".into(), "Fork".into()));
            assert_eq!(d.sim.writes().len(), 0);
        } else {
            assert_eq!(d.sim.damage().iter().filter(|x| x.starts_with("fork")).count(), 2);
        }
    }
}

#[tokio::test]
async fn a_pull_request_from_a_branch_is_opened_once() {
    let d = Desk::new().await;
    let open = async |head: &str| d.c.open_pull(&repo(), head, "main", "back to v1", "why").await;
    assert_eq!(open("revert/v2").await.unwrap_err().code, "Refused");
    d.sim.branch(REPO, "revert/v2");
    // A fork with the same name of the branch is not ours.
    d.sim.pull(REPO, "trap", "revert/v2", true);
    // The answer to the second request, the write, gets lost.
    d.sim.next(&[Slow(0), After5xx]);
    let (p, how) = open("revert/v2").await.unwrap();
    assert_eq!((p.number, how, p.fork), (2, Put::Same, false));
    d.time.advance(120_000);
    let (q, how) = open("revert/v2").await.unwrap();
    assert_eq!((q, how), (p, Put::Same));
    assert_eq!(d.sim.damage(), [""; 0]);
}

/// The answer to a write is lost. It is looked up, never simply repeated.
#[tokio::test]
async fn a_lost_answer_is_looked_up() {
    for trouble in [After5xx, CutAfter, Slow(400)] {
        let d = Desk::with(&[], |o| o.patience = Duration::from_millis(150)).await;
        let p = d.pull(false).await;
        // First the look, then the write.
        d.sim.next(&[Slow(0), trouble]);
        let r = d.c.put_comment(&repo(), &p, "plans", "one").await;
        assert_eq!(r, Ok(Put::Same), "{trouble:?}");
        assert_eq!((d.sim.comments(REPO, 1).len(), d.sim.writes().len()), (1, 1));
    }
    // It never arrived: nothing is made until it is sure that nothing comes any more.
    for trouble in [Before5xx, CutBefore] {
        let d = Desk::new().await;
        let p = d.pull(false).await;
        d.sim.next(&[Slow(0), trouble]);
        let f = d.c.put_comment(&repo(), &p, "plans", "one").await.unwrap_err();
        assert_eq!((f.code.as_str(), seconds(&f)), ("Unclear", Some(60)), "{trouble:?}");
        d.time.advance(60_000);
        assert_eq!(d.c.put_comment(&repo(), &p, "plans", "one").await, Ok(Put::Created));
        assert_eq!(d.sim.damage(), [""; 0]);
    }
}

#[tokio::test]
async fn a_write_that_works_late_makes_no_second_one() {
    for off in [vec![], vec![Protection::Settle]] {
        let d = Desk::with(&off, |_| {}).await;
        let p = d.pull(false).await;
        d.sim.next(&[Slow(0), Late(30_000)]);
        for _ in 0..10 {
            let _ = d.c.put_comment(&repo(), &p, "plans", "one").await;
            d.time.advance(10_000);
        }
        let double = d.sim.damage().iter().any(|x| x.starts_with("double"));
        assert_eq!(double, !off.is_empty(), "{off:?}");
        assert!(!d.sim.comments(REPO, 1).is_empty());
    }
}

#[tokio::test]
async fn a_restart_does_not_forget_a_lost_answer() {
    for off in [vec![], vec![Protection::SettleAtStart]] {
        let d = Desk::new().await;
        let p = d.pull(false).await;
        d.sim.next(&[Slow(0), Late(30_000)]);
        assert!(d.c.put_comment(&repo(), &p, "plans", "one").await.is_err());
        let kept = d.c.kept().await;
        let c = client(&d.sim, &d.time, &off, |o| o.kept = kept.clone());
        for _ in 0..10 {
            let _ = c.put_comment(&repo(), &p, "plans", "one").await;
            d.time.advance(10_000);
        }
        let double = d.sim.damage().iter().any(|x| x.starts_with("double"));
        assert_eq!(double, !off.is_empty(), "{off:?}");
        assert!(!d.sim.comments(REPO, 1).is_empty());
    }
}

#[tokio::test]
async fn a_wrong_app_id_does_not_flood_a_pull_request() {
    for off in [vec![], vec![Protection::Stranger]] {
        let d = Desk::with(&off, |_| {}).await;
        d.sim.another_app();
        let p = d.pull(false).await;
        for _ in 0..5 {
            let _ = d.c.put_comment(&repo(), &p, "plans", "one").await;
            d.time.advance(120_000);
        }
        assert_eq!(d.sim.comments(REPO, 1).len(), if off.is_empty() { 1 } else { 5 });
    }
}

#[tokio::test]
async fn writes_have_a_pace() {
    for off in [vec![], vec![Protection::Pace]] {
        let d = Desk::with(&off, |_| {}).await;
        let p = d.pull(false).await;
        for i in 0..20 {
            d.c.put_comment(&repo(), &p, "plans", &format!("{i}")).await.unwrap();
        }
        let fast = d.sim.damage().iter().any(|x| x.starts_with("too fast"));
        assert_eq!(fast, !off.is_empty(), "{off:?}");
    }
}

#[tokio::test]
async fn writes_per_hour() {
    for off in [vec![], vec![Protection::Hour]] {
        let d = Desk::with(&off, |_| {}).await;
        let p = d.pull(false).await;
        let mut held = 0;
        for i in 0..450 {
            match d.c.put_comment(&repo(), &p, "plans", &format!("{i}")).await {
                Ok(_) => {}
                Err(f) => {
                    assert_eq!(f.code, "Throttled");
                    assert!(seconds(&f).unwrap() > 1_000, "{f:?}");
                    held += 1;
                }
            }
        }
        assert_eq!(held, if off.is_empty() { 50 } else { 0 });
        let many = d.sim.damage().iter().any(|x| x.starts_with("too many"));
        assert_eq!(many, !off.is_empty(), "{off:?}");
        if off.is_empty() {
            // A restart does not give a new hour.
            let kept = d.c.kept().await;
            let c = client(&d.sim, &d.time, &[], |o| o.kept = kept.clone());
            assert_eq!(c.put_comment(&repo(), &p, "plans", "x").await.unwrap_err().code, "Throttled");
            d.time.advance(3_600_000);
            assert!(c.put_comment(&repo(), &p, "plans", "x").await.is_ok());
            assert_eq!(d.sim.damage(), [""; 0]);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writes_are_never_parallel() {
    for off in [vec![], vec![Protection::OneByOne]] {
        let d = Desk::with(&off, |_| {}).await;
        let d = Arc::new(d);
        let p = d.pull(false).await;
        let all: Vec<_> = (0..8)
            .map(|_| {
                let (d, p) = (d.clone(), p.clone());
                tokio::spawn(async move { d.c.put_comment(&repo(), &p, "plans", "same").await })
            })
            .collect();
        for t in all {
            let _ = t.await.unwrap();
        }
        let bad = d.sim.damage();
        assert_eq!(bad.iter().any(|x| x.starts_with("parallel")), !off.is_empty(), "{bad:?}");
        assert_eq!(bad.iter().any(|x| x.starts_with("double")), !off.is_empty(), "{bad:?}");
    }
}

#[tokio::test]
async fn it_waits_when_github_asks() {
    for off in [vec![], vec![Protection::Obey]] {
        let d = Desk::with(&off, |_| {}).await;
        let p = d.pull(false).await;
        // Short: the call waits by itself.
        d.sim.next(&[Limited(Some(3))]);
        let f = d.c.is_public(&repo()).await.unwrap_err();
        assert_eq!((f.code.as_str(), seconds(&f)), ("Throttled", Some(3)));
        assert!(d.c.is_public(&repo()).await.is_ok());
        // Long: the caller is told, and reads wait too.
        d.sim.next(&[Slow(0), Limited(None)]);
        let f = d.c.put_comment(&repo(), &p, "plans", "x").await.unwrap_err();
        assert_eq!((f.code.as_str(), seconds(&f)), ("Throttled", Some(60)));
        let r = d.c.is_public(&repo()).await;
        assert_eq!(r.is_err(), off.is_empty());
        let impatient = d.sim.damage().iter().any(|x| x.starts_with("impatient"));
        assert_eq!(impatient, !off.is_empty(), "{off:?}");
        if off.is_empty() {
            // A restart does not forget it.
            let kept = d.c.kept().await;
            let again = client(&d.sim, &d.time, &[], |o| o.kept = kept.clone());
            assert_eq!(again.is_public(&repo()).await.unwrap_err().code, "Throttled");
            // Again and again: longer every time.
            for s in [120, 240, 480] {
                d.time.advance(600_000);
                d.sim.next(&[Slow(0), Limited(None)]);
                let f = d.c.put_comment(&repo(), &p, "plans", "x").await.unwrap_err();
                assert_eq!(seconds(&f), Some(s));
            }
            d.time.advance(600_000);
            // A refusal without a limit is no reason to wait.
            d.sim.next(&[Slow(0), Forbidden]);
            let f = d.c.put_comment(&repo(), &p, "plans", "x").await.unwrap_err();
            assert_eq!(f.code, "NotAllowed");
            assert_eq!(d.c.put_comment(&repo(), &p, "plans", "x").await, Ok(Put::Created));
        }
    }
}

#[tokio::test]
async fn the_hourly_limit_of_github() {
    let d = Desk::new().await;
    d.sim.primary_limit(5);
    for i in 0..5 {
        d.sim.pull(REPO, "x", &format!("b{i}"), false);
        d.c.open_pulls(&repo()).await.unwrap();
    }
    // The last answer said "0 left", so nothing more is sent.
    let sent = d.sim.seen().len();
    let f = d.c.open_pulls(&repo()).await.unwrap_err();
    assert!(f.code == "Throttled" && seconds(&f).unwrap() > 3_000, "{f:?}");
    assert_eq!(d.sim.seen().len(), sent);
    d.time.advance(3_601_000);
    assert_eq!(d.c.open_pulls(&repo()).await.unwrap().len(), 5);
    assert_eq!(d.sim.damage(), [""; 0]);
}

#[tokio::test]
async fn a_token_goes_to_nobody_else() {
    let time = Arc::new(Time::default());
    let sim = Sim::start(1, time.clone()).await;
    let http =
        crate::http::Http::new(&Options { base: Some(sim.base.clone()), ..Options::default() }).unwrap();
    for url in ["https://example.org/x".to_owned(), format!("{}.example.org/x", sim.base), String::new()] {
        let r = http.send("GET", &url, "secret", None, None).await;
        assert!(matches!(r, Err(crate::http::Broken::NotSent(_))), "{url}");
    }
    assert_eq!(sim.seen().len(), 0);
}

/// The list of the system is there, and the settings for the real GitHub can be made. Nothing is sent.
#[tokio::test]
async fn the_real_address_needs_authorities() {
    let sim = Sim::start(1, Arc::new(Time::default())).await;
    assert!(Client::new(APP, sim.signer(), Arc::new(RealClock), Options::default()).is_ok());
}
