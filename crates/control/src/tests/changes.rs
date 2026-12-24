//! Rollouts, operations, claims and signatures from the commit to the copies.
use super::{
    shop::{SHOP, Shop, edit},
    *,
};
use crate::{
    db::{ApproverRow, DoneRow, OpKind, OpRow, RolloutRow},
    rollout::Stage,
    world::sleep_ms,
};
use kermanich_model::State;
use kermanich_proto::{
    approval::{Content, NAMESPACE},
    change::{ClaimKind, Phase, RolloutOrder},
};

const NS: &str = "/shop";
const SHOP_SERVICE: &str = "Service/shop";

fn row(s: &Shop) -> RolloutRow {
    let v = s.core().db.view();
    let o = v.named(&target_id(), SHOP_SERVICE).unwrap();
    v.row(o.id.as_str()).unwrap()
}
async fn running() -> Shop {
    let mut s = Shop::new(21);
    let steps = "firstCopyFor: 5s, deadline: 2m, watch: 2m, hold: 1m, steps: [10%, 50%]}";
    edit(&mut s.files, SHOP, "firstCopyFor: 5s, deadline: 1m, watch: 10s}", steps);
    s.commit().await.unwrap();
    s.settles(300).await;
    s
}
async fn claim(s: &Shop, label: &str, kind: ClaimKind, value: u32, for_ms: u64) -> Result<String, Fault> {
    let (namespace, label, reason) = (NS.into(), label.into(), "a test".into());
    match s.core().ask(Request::Claim { namespace, label, kind, value, for_ms, reason }).await? {
        Reply::Done(t) => Ok(t.split(' ').next().unwrap().into()),
        _ => panic!(),
    }
}
async fn order(s: &Shop, order: RolloutOrder) -> Result<Reply, Fault> {
    let (namespace, label, reason) = (NS.into(), SHOP_SERVICE.into(), "a test".into());
    s.core().ask(Request::Rollout { namespace, label, order, reason }).await
}

#[test]
fn a_version_with_errors_goes_back() {
    paused(async {
        let mut s = running().await;
        let (good, before) = (s.node.ready(SHOP_SERVICE), row(&s).stable.unwrap().version);
        let failed = s.node.see(|n| n.requests.1);
        edit(&mut s.files, SHOP, "args: [serve]", "args: [errors]");
        s.commit().await.unwrap();
        // It gets no more than its share meanwhile.
        s.until(300, "the first step", async || row(&s).split.iter().any(|p| p.weight == Some(10))).await;
        s.until(300, "the way back", async || !row(&s).rejected.is_empty()).await;
        s.until(300, "the end", async || row(&s).run.is_none()).await;
        let r = row(&s);
        assert_eq!(r.stable.unwrap().version, before);
        assert!(good.iter().all(|c| s.node.ready(SHOP_SERVICE).contains(c)), "no old copy was touched");
        let failed = s.node.see(|n| n.requests.1) - failed;
        assert!((1..60).contains(&failed), "{failed} requests failed");
        let why = s.why(SHOP_SERVICE).await;
        assert!(why[0].cause.contains("of its requests fail") && why[0].next.contains("retry"), "{why:?}");

        // It stays rejected, also after a restart, until somebody asks for another try.
        s.start(i64::MAX, false);
        sleep_ms(2 * 3_600_000).await;
        assert_eq!(row(&s).rejected.len(), 1);
        assert!(row(&s).run.is_none());
        order(&s, RolloutOrder::Retry).await.unwrap();
        s.until(60, "another try", async || row(&s).run.is_some()).await;
        s.until(900, "rejected again", async || row(&s).rejected.len() == 1).await;
        s.until(300, "the end", async || row(&s).run.is_none()).await;
        assert_eq!(order(&s, RolloutOrder::Skip).await.unwrap_err().code, "NotNow");
        s.fine();
    });
}

/// `onFailure: pause`: the bad version keeps its share and gets no more, until a person decides.
#[test]
fn a_rollout_that_may_not_go_back_pauses() {
    paused(async {
        let mut s = running().await;
        edit(&mut s.files, SHOP, "firstCopyFor: 5s,", "onFailure: pause, firstCopyFor: 5s,");
        s.commit().await.unwrap();
        s.settles(300).await;
        edit(&mut s.files, SHOP, "args: [serve]", "args: [errors]");
        s.commit().await.unwrap();
        s.until(600, "it stops", async || row(&s).run.is_some_and(|r| r.stuck.is_some())).await;
        sleep_ms(3_600_000).await;
        let r = row(&s);
        assert!(r.rejected.is_empty(), "it does not go back by itself");
        let new = r.run.expect("still open").to.version;
        let share: Vec<_> = r.split.iter().filter(|p| p.version == new).map(|p| p.weight).collect();
        assert_eq!(share, [Some(10)], "and it goes no further");
        order(&s, RolloutOrder::Back).await.unwrap();
        s.until(300, "back by hand", async || row(&s).run.is_none()).await;
        s.fine();
    });
}

#[test]
fn a_good_version_by_steps_and_back_by_hand() {
    paused(async {
        let mut s = running().await;
        let first = row(&s).stable.unwrap().version;
        edit(&mut s.files, SHOP, "payByInvoice: false", "payByInvoice: true");
        s.commit().await.unwrap();
        let mut weights = BTreeSet::new();
        s.until(1200, "stable", async || {
            weights.extend(row(&s).split.iter().filter_map(|p| p.weight));
            let r = row(&s);
            r.run.is_none() && r.stable.is_some_and(|k| k.version != first)
        })
        .await;
        assert!([10, 50, 90].iter().all(|w| weights.contains(w)), "{weights:?}");
        assert_eq!(s.node.see(|n| n.requests.1), 0);
        order(&s, RolloutOrder::Back).await.unwrap();
        s.until(300, "back", async || row(&s).stable.is_some_and(|k| k.version == first)).await;
        s.until(60, "only old copies", async || s.node.ready(SHOP_SERVICE).len() == 3).await;
        s.fine();
    });
}

/// The power goes while a good version is watched. The shop is there again before its database is, so requests
/// fail. That says nothing about the version.
#[test]
fn a_power_cut_is_not_the_fault_of_a_version() {
    paused(async {
        let mut s = running().await;
        let database = copy_label(&s, "pg");
        let first = row(&s).stable.unwrap().version;
        edit(&mut s.files, SHOP, "payByInvoice: false", "payByInvoice: true");
        s.commit().await.unwrap();
        let watched = async || row(&s).run.is_some_and(|r| r.stage == Stage::Watch);
        s.until(1200, "the watch", watched).await;
        let (began, failed) = (s.m.world.now(), s.node.see(|n| n.requests.1));
        s.node.state.lock().unwrap().behind = Some((database, 20_000));
        s.node.boot(s.m.world.now());
        s.start(i64::MAX, false);
        s.until(1200, "stable", async || row(&s).run.is_none()).await;
        let r = row(&s);
        assert!(s.node.see(|n| n.requests.1) > failed + 50, "the test is worth nothing");
        assert!(r.rejected.is_empty() && r.stable.is_some_and(|k| k.version != first), "{:?}", r.rejected);
        assert!(s.m.world.now() - began > 120_000, "the watch began anew");
        // Nobody serves without power, so outages are no news here.
        s.node.see(|n| assert_eq!(n.wrong, Vec::<String>::new()));
    });
}
/// All copies run it, and half an hour of watching goes by. Whoever has made the next change asks why it does not come.
#[test]
fn a_person_reads_that_a_version_is_watched_and_what_follows() {
    paused(async {
        let mut s = running().await;
        assert!(s.why(SHOP_SERVICE).await[0].cause.contains("as described"));
        edit(&mut s.files, SHOP, "payByInvoice: false", "payByInvoice: true");
        s.commit().await.unwrap();
        s.until(1200, "the watch", async || row(&s).run.is_some_and(|r| r.stage == Stage::Watch)).await;
        let to = row(&s).run.unwrap().to.version;
        sleep_ms(30_000).await;
        let why = s.why(SHOP_SERVICE).await;
        assert!(why[0].cause.contains(&to[..8]) && why[0].cause.contains("is watched"), "{why:?}");
        assert!(!why[0].cause.contains("follows"), "{why:?}");
        edit(&mut s.files, SHOP, "payByInvoice: true", "payByInvoice: true, payLater: true");
        s.commit().await.unwrap();
        sleep_ms(30_000).await;
        let why = s.why(SHOP_SERVICE).await;
        assert!(
            why[0].cause.contains("follows afterwards")
                && why[0].cause.contains(" s left)")
                && why[0].next.contains("rollout skip"),
            "{why:?}"
        );
        s.until(7200, "the last one", async || row(&s).run.is_none()).await;
        assert!(row(&s).stable.is_some_and(|k| k.version != to));
        assert!(s.why(SHOP_SERVICE).await[0].cause.contains("as described"));
    });
}
/// The machine stays up, and the database falls over under the new version: that may be its fault.
#[test]
fn a_database_that_falls_over_excuses_nothing() {
    paused(async {
        let mut s = running().await;
        let database = copy_label(&s, "pg");
        edit(&mut s.files, SHOP, "payByInvoice: false", "payByInvoice: true");
        s.commit().await.unwrap();
        s.until(1200, "the watch", async || row(&s).run.is_some_and(|r| r.stage == Stage::Watch)).await;
        {
            let mut n = s.node.state.lock().unwrap();
            let now = s.m.world.now();
            n.falls_over(&database, now);
            n.behind = Some((database, 20_000));
        }
        s.until(60, "the way back", async || !row(&s).rejected.is_empty()).await;
    });
}
/// The workload that runs the database.
fn copy_label(s: &Shop, part: &str) -> String {
    let all = s.node.see(|n| n.copies.values().map(|c| c.a.workload.clone()).collect::<Vec<_>>());
    all.iter().find(|l| l.contains(part)).unwrap_or_else(|| panic!("{all:?}")).clone()
}

/// The hint for a version that never ran must not say "go back".
#[test]
fn the_first_version_never_starts() {
    paused(async {
        let mut s = Shop::new(22);
        edit(&mut s.files, SHOP, "args: [serve]", "args: [broken]");
        s.commit().await.unwrap();
        sleep_ms(600_000).await;
        let why = s.why(SHOP_SERVICE).await;
        assert!(
            why[0].cause.contains("does not work") && why[0].cause.contains("no such command"),
            "{why:?}"
        );
        assert!(
            why[0].next.contains("correct the version") && !why[0].next.contains("rollout back"),
            "{why:?}"
        );
        edit(&mut s.files, SHOP, "args: [broken]", "args: [serve]");
        s.commit().await.unwrap();
        s.settles(300).await;
        s.fine();
    });
}

#[test]
fn claims_hold_what_they_say() {
    paused(async {
        let mut s = running().await;
        // Freeze: a new version waits, and a copy that dies is replaced all the same.
        let freeze = claim(&s, SHOP_SERVICE, ClaimKind::Freeze, 0, 3_600_000).await.unwrap();
        let first = row(&s).stable.unwrap().version;
        edit(&mut s.files, SHOP, "payByInvoice: false", "payByInvoice: true");
        s.commit().await.unwrap();
        sleep_ms(600_000).await;
        assert!(row(&s).run.is_none() && row(&s).stable.unwrap().version == first);
        assert!(s.why(SHOP_SERVICE).await[0].cause.contains("froze"));
        s.core().ask(Request::Cancel { id: freeze.clone() }).await.unwrap();
        s.until(30, "it begins", async || row(&s).run.is_some()).await;
        assert_eq!(s.core().ask(Request::Cancel { id: freeze }).await.unwrap_err().code, "NotFound");

        // Pause: it stays at its step.
        s.until(300, "the first step", async || row(&s).split.iter().any(|p| p.weight == Some(10))).await;
        claim(&s, SHOP_SERVICE, ClaimKind::Pause, 0, 1_800_000).await.unwrap();
        sleep_ms(1_500_000).await;
        assert!(row(&s).split.iter().any(|p| p.weight == Some(10)));
        // It ends by itself.
        s.until(2400, "stable", async || {
            let r = row(&s);
            r.run.is_none() && r.stable.is_some_and(|k| k.version != first)
        })
        .await;

        // Scale: more copies, and fewer again afterwards.
        claim(&s, SHOP_SERVICE, ClaimKind::Scale, 5, 600_000).await.unwrap();
        s.until(120, "five copies", async || s.node.ready(SHOP_SERVICE).len() == 5).await;
        s.until(900, "three copies", async || s.node.ready(SHOP_SERVICE).len() == 3).await;

        // A slip of the finger takes no room from others.
        for (n, code) in [(40_000, "TooMany"), (9_000, "NoRoom")] {
            let e = claim(&s, SHOP_SERVICE, ClaimKind::Scale, n, 600_000).await.unwrap_err();
            assert_eq!(e.code, code, "{e:?}");
        }

        // Hold: it is not deleted, and the plan says so.
        let hold = claim(&s, "Volume/uploads", ClaimKind::Hold, 0, 0).await.unwrap();
        let text = String::from_utf8(s.files[SHOP].clone()).unwrap();
        let out = |d: &&str| !d.contains("name: uploads") && !d.contains("kind: Route");
        let rest: Vec<&str> = text.split("---\n").filter(out).collect();
        s.files.insert(SHOP.into(), rest.join("---\n").into());
        s.commit().await.unwrap();
        for _ in 0..4 {
            sleep_ms(120_000).await;
            s.allow().await;
        }
        let disk = || s.core().db.view().named(&target_id(), "Volume/uploads").unwrap();
        assert!(disk().state == State::Retiring && disk().status.get("state") != Some(&"Trashed".into()));
        assert!(disk().condition("Ready").unwrap().text.contains("holds `hold`"), "{:?}", disk().conditions);
        s.core().ask(Request::Cancel { id: hold }).await.unwrap();
        s.until(400, "the trash", async || {
            s.allow().await;
            disk().status.get("state") == Some(&"Trashed".into())
        })
        .await;
        for (kind, label) in [(ClaimKind::Scale, "Volume/uploads"), (ClaimKind::Pause, "Job/migrate")] {
            assert_eq!(claim(&s, label, kind, 1, 0).await.unwrap_err().code, "NotPossible");
        }
        let long = claim(&s, SHOP_SERVICE, ClaimKind::Hold, 0, 8 * 24 * 3_600_000).await;
        assert_eq!(long.unwrap_err().code, "TooLong");
        s.fine();
    });
}

#[test]
fn operations_run_one_after_the_other() {
    paused(async {
        let mut s = Shop::new(23);
        s.commit().await.unwrap();
        s.settles(300).await;
        let operate = async |s: &Shop, operation: &str| {
            let (namespace, label, operation) = (NS.into(), "Postgres/orders".into(), operation.into());
            s.core().ask(Request::Operate { namespace, label, operation }).await
        };
        for o in ["rotate", "adopt", "rotate"] {
            operate(&s, o).await.unwrap();
        }
        // The core dies in between. Nothing is lost and nothing is done twice.
        s.start(i64::MAX, false);
        sleep_ms(180_000).await;
        let Ok(Reply::Operations(all)) = s.core().ask(Request::Operations { all: true }).await else {
            panic!()
        };
        let of: Vec<_> = all.iter().filter(|o| o.object == "Postgres/orders").collect();
        assert_eq!(of.iter().map(|o| o.step.as_str()).collect::<Vec<_>>(), ["rotate", "adopt"]);
        assert!(of.iter().all(|o| o.details.phase == Phase::Done && o.details.ended > 0), "{of:?}");
        assert!(of[0].details.ended <= of[1].details.ended);
        let Ok(Reply::Operation(o)) = s.core().ask(Request::Operation { id: of[0].id.clone() }).await else {
            panic!()
        };
        assert_eq!((o.details.asked.by.as_str(), o.state.as_str()), ("test", "Done"));
    });
}

/// Every way to pass off a signature as something else.
#[test]
fn signatures_that_do_not_count() {
    paused(async {
        let mut s = Shop::new(24);
        s.commit().await.unwrap();
        s.settles(300).await;
        s.files.remove("packages/shop/database.yaml");
        edit(&mut s.files, SHOP, "    - {ref: Postgres/orders, as: DB}\n", "");
        let text = String::from_utf8(s.files[SHOP].clone()).unwrap();
        let rest: Vec<&str> = text.split("---\n").filter(|d| !d.contains("name: migrate")).collect();
        s.files.insert(SHOP.into(), rest.join("---\n").into());
        s.commit().await.unwrap();
        let waiting = || {
            let all = s.core().db.view().rows::<OpRow>("");
            all.into_iter().find(|o| o.kind == OpKind::Permit { at: None })
        };
        s.until(120, "somebody is asked", async || waiting().is_some()).await;
        let c = s.core();
        let id = waiting().unwrap().id;
        assert_eq!(c.ask(Request::Approval { id: id.clone() }).await.unwrap_err().code, "NoApprover");
        let allow = Request::Allow { id: id.clone(), plan_hash: waiting().unwrap().plan };
        assert_eq!(c.ask(allow).await.unwrap_err().code, "NeedsSignature");

        let key = approver_key();
        let approver = |name: &str, key: &ed25519_dalek::SigningKey, namespaces: &[&str]| Approver {
            name: name.into(),
            key: kermanich_sign::Public::from_key(key).line(),
            namespaces: namespaces.iter().map(|n| (*n).into()).collect(),
            hardware: false,
        };
        let hard = Approver { hardware: true, ..approver("x", &key, &["/"]) };
        assert_eq!(c.api.add_approver("root", hard).await.unwrap_err().code, "SoftwareKey");
        assert_eq!(
            c.api.add_approver("ann", approver("ann", &key, &["/"])).await.unwrap_err().code,
            "NotAllowed"
        );
        assert_eq!(
            c.api.add_approver("root", approver("x", &key, &["/shop"])).await.unwrap_err().code,
            "BadApprover"
        );
        c.api.add_approver("root", approver("ann", &key, &["/"])).await.unwrap();

        let fetch = async || {
            let Ok(Reply::Approval(b)) = c.ask(Request::Approval { id: id.clone() }).await else { panic!() };
            b
        };
        let send = async |b: &[u8], space: &str, key: &ed25519_dalek::SigningKey| {
            let signature = kermanich_sign::sign(b, space, key);
            match c.ask(Request::Approve { content: b.to_vec(), signature }).await {
                Ok(_) => "ok".to_owned(),
                Err(f) => f.text,
            }
        };
        let good = fetch().await;
        let content = Content::decode(&good).unwrap();
        assert!(content.lost[0].what.contains("No backup is made"), "{content:?}");
        assert_eq!(content.lost[0].namespace, "/shop");
        let other = ed25519_dalek::SigningKey::from_bytes(&[3; 32]);
        assert!(send(&good, NAMESPACE, &other).await.contains("no approver"));
        assert!(send(&good, "git", &key).await.contains("git"));
        let with = |f: &dyn Fn(&mut Content)| {
            let mut x = content.clone();
            f(&mut x);
            x.encode()
        };
        for (bytes, says) in [
            (with(&|x| x.installation = "other".into()), "another installation"),
            (with(&|x| x.operation = "op-0".into()), "no operation"),
            (with(&|x| x.plan_hash = "0".into()), "plan has changed"),
            (with(&|x| x.lost[0].what = "nothing".into()), "what is lost"),
            (with(&|x| x.lost.clear()), "what is lost"),
            (with(&|x| x.lost[0].namespace = "/other".into()), "what is lost"),
            (with(&|x| x.not_before = 0), "not possible"),
            (with(&|x| x.not_after += 1), "not possible"),
            (with(&|x| (x.not_before, x.not_after) = (x.not_before + 60_000, x.not_after)), "not valid now"),
        ] {
            let got = send(&bytes, NAMESPACE, &key).await;
            assert!(got.contains(says), "{says}: {got}");
        }
        assert_eq!(waiting().unwrap().kind, OpKind::Permit { at: None });

        // Right at last, and then never again.
        assert_eq!(send(&good, NAMESPACE, &key).await, "ok");
        assert!(send(&good, NAMESPACE, &key).await.contains("used already"));
        s.until(200, "it is done", async || {
            s.core().db.view().rows::<DoneRow>("").iter().any(|d| d.op.id == id && d.op.signed_by.len() == 1)
                || waiting().is_some_and(|w| w.id != id)
        })
        .await;

        // Another approver needs the signature of the first, and a third one two of them.
        let [bob, eve, max] = [4, 5, 6].map(|n| ed25519_dalek::SigningKey::from_bytes(&[n; 32]));
        let open = || c.db.view().rows::<OpRow>("").into_iter().find(|o| o.step.ends_with("-approver"));
        let sign = async |key: &ed25519_dalek::SigningKey| {
            let Ok(Reply::Approval(b)) = c.ask(Request::Approval { id: open().unwrap().id }).await else {
                panic!()
            };
            send(&b, NAMESPACE, key).await
        };
        let names =
            || c.db.view().rows::<ApproverRow>("").into_iter().map(|a| a.approver.name).collect::<Vec<_>>();
        c.api.add_approver("root", approver("bob", &bob, &["/other"])).await.unwrap();
        assert_eq!(names(), ["ann"]);
        assert!(sign(&bob).await.contains("no approver"));
        assert_eq!(sign(&key).await, "ok");
        c.api.add_approver("root", approver("eve", &eve, &["/"])).await.unwrap();
        assert!(sign(&bob).await.contains("may not approve"));
        assert_eq!(sign(&key).await, "ok");
        c.api.add_approver("root", approver("max", &max, &["/"])).await.unwrap();
        assert_eq!(sign(&key).await, "ok");
        assert_eq!(names(), ["ann", "bob", "eve"]);
        sleep_ms(1_000).await;
        assert!(sign(&key).await.contains("signed this already"));
        assert_eq!(sign(&eve).await, "ok");
        assert_eq!(names(), ["ann", "bob", "eve", "max"]);

        // Nobody gets rid of the others alone. One who may approve little goes with one signature.
        c.api.remove_approver("root", "eve").await.unwrap();
        assert_eq!(sign(&key).await, "ok");
        assert_eq!(names(), ["ann", "bob", "eve", "max"]);
        sleep_ms(1_000).await;
        assert!(sign(&key).await.contains("signed this already"));
        assert_eq!(sign(&max).await, "ok");
        assert_eq!(names(), ["ann", "bob", "max"]);
        c.api.remove_approver("root", "bob").await.unwrap();
        assert_eq!(sign(&key).await, "ok");
        assert_eq!(names(), ["ann", "max"]);
    });
}

/// A move is an ordinary change. It must not choose who signs for what is lost afterwards.
#[test]
fn a_move_does_not_change_who_may_sign() {
    paused(async {
        let mut s = Shop::new(31);
        s.commit().await.unwrap();
        s.settles(300).await;
        let [all, small] = [8, 9].map(|n| ed25519_dalek::SigningKey::from_bytes(&[n; 32]));
        for (name, key, place) in [("ann", &all, "/"), ("bob", &small, "/new")] {
            let key = kermanich_sign::Public::from_key(key).line();
            let (name, namespaces) = (name.into(), vec![place.into()]);
            s.core()
                .api
                .add_approver("root", Approver { name, key, namespaces, hardware: false })
                .await
                .unwrap();
        }
        let waiting = |s: &Shop, label: &str| {
            let all = s.core().db.view().rows::<OpRow>("");
            all.into_iter().find(|o| o.kind == OpKind::Permit { at: None } && o.label.contains(label))
        };
        let send = async |s: &Shop, id: String, key: &ed25519_dalek::SigningKey| {
            let Ok(Reply::Approval(b)) = s.core().ask(Request::Approval { id }).await else { panic!() };
            let signature = kermanich_sign::sign(&b, NAMESPACE, key);
            let place = Content::decode(&b).unwrap().lost.first().map(|l| l.namespace.clone());
            (
                s.core().ask(Request::Approve { content: b, signature }).await.map(drop).map_err(|f| f.text),
                place,
            )
        };
        send(&s, waiting(&s, "bob").unwrap().id, &all).await.0.unwrap();

        let target = s.files.keys().find(|k| k.ends_with("/target.yaml")).unwrap().clone();
        edit(&mut s.files, &target, "namespace: /shop", "namespace: /new");
        s.commit().await.unwrap();
        s.settles(300).await;
        s.files.remove("packages/shop/database.yaml");
        edit(&mut s.files, SHOP, "    - {ref: Postgres/orders, as: DB}\n", "");
        let text = String::from_utf8(s.files[SHOP].clone()).unwrap();
        let rest: Vec<&str> = text.split("---\n").filter(|d| !d.contains("name: migrate")).collect();
        s.files.insert(SHOP.into(), rest.join("---\n").into());
        s.commit().await.unwrap();
        s.until(120, "somebody is asked", async || waiting(&s, "orders").is_some()).await;
        let (said, place) = send(&s, waiting(&s, "orders").unwrap().id, &small).await;
        assert_eq!(place.as_deref(), Some("/new"));
        assert!(said.as_ref().is_err_and(|t| t.contains("/shop, where this was before")), "{said:?}");
        assert_eq!(send(&s, waiting(&s, "orders").unwrap().id, &all).await.0, Ok(()));
    });
}

const RELEASE: &str = "kind: Workflow
name: release
spec:
  inputs: {version: {type: text}, pause: {type: duration, default: 5m}, calm: {type: duration, default: 2m}}
  steps:
    - {id: ask, ask: Is everybody told?, deadline: 1h}
    - {id: smoke, after: [ask], run: {job: Job/migrate}, deadline: 10m}
    - {id: watch, after: [smoke], check: {health: Service/shop, for: $calm}, deadline: 1h}
    - {id: wait, after: [watch], wait: $pause, deadline: 1h}
";
async fn start(s: &Shop, name: &str, set: &[(&str, &str)]) -> Result<String, Fault> {
    let inputs = set.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    let r = Request::StartWorkflow { namespace: "/shop".into(), name: name.into(), inputs };
    match s.core().ask(r).await? {
        Reply::Done(t) => Ok(t.split(' ').nth(1).unwrap().to_owned()),
        x => panic!("{x:?}"),
    }
}
async fn run_now(s: &Shop, id: &str) -> kermanich_proto::change::RunView {
    match s.core().ask(Request::WorkflowRuns { of: None }).await {
        Ok(Reply::WorkflowRuns(l)) => l.into_iter().find(|r| r.id == id).unwrap(),
        x => panic!("{x:?}"),
    }
}
/// Answers the question of a run, when there is one.
async fn answer(s: &Shop, answer: &str) -> usize {
    let open = s.core().db.view().rows::<OpRow>("");
    let mine: Vec<OpRow> = open.into_iter().filter(|o| o.label == "Workflow/release").collect();
    for q in &mine {
        assert!(matches!(&q.kind, OpKind::Question { question, .. } if question == "Is everybody told?"));
        let _ = s.core().ask(Request::Answer { question: q.id.clone(), choice: answer.into() }).await;
    }
    mine.len()
}
fn migrations(s: &Shop) -> usize {
    s.node.see(|n| n.done("Job/migrate"))
}
async fn with_release(seed: u64) -> Shop {
    let mut s = Shop::new(seed);
    let text = std::mem::take(s.files.get_mut(SHOP).unwrap());
    s.files.insert(SHOP.into(), [text, b"---\n".into(), RELEASE.into()].concat());
    s.commit().await.unwrap();
    s.settles(300).await;
    s.until(300, "the first migration", async || migrations(&s) == 1).await;
    s
}
#[test]
fn a_workflow_from_the_question_to_the_end() {
    paused(async {
        let s = with_release(3).await;
        assert_eq!(migrations(&s), 1);
        let bad = [("release", vec![]), ("release", vec![("version", "1"), ("x", "y")]), ("nothing", vec![])];
        for (name, given) in bad {
            assert!(start(&s, name, &given).await.is_err(), "{name} {given:?}");
        }
        let id = start(&s, "release", &[("version", "1")]).await.unwrap();
        sleep_ms(60_000).await;
        assert_eq!((answer(&s, "no").await, migrations(&s)), (1, 1));
        sleep_ms(20_000).await;
        let r = run_now(&s, &id).await;
        assert_eq!(
            (r.phase, r.text.contains("ask"), r.steps[1].phase),
            (Phase::Failed, true, Phase::Planned)
        );

        let given = [("version", "1"), ("pause", "10m")];
        let id = start(&s, "release", &given).await.unwrap();
        sleep_ms(20_000).await;
        assert_eq!(answer(&s, "yes").await, 1);
        s.until(60, "the job", async || migrations(&s) == 2).await;
        let pause = claim(&s, "Workflow/release", ClaimKind::Pause, 0, 1_200_000).await.unwrap();
        sleep_ms(900_000).await;
        let r = run_now(&s, &id).await;
        assert_eq!(
            (r.steps[1].phase, r.steps[3].phase),
            (Phase::Done, Phase::Planned),
            "nothing begins in a pause"
        );
        s.core().ask(Request::Cancel { id: pause }).await.unwrap();
        sleep_ms(300_000).await;
        assert_eq!(run_now(&s, &id).await.phase, Phase::Running, "the input says ten minutes");
        sleep_ms(600_000).await;
        let r = run_now(&s, &id).await;
        assert_eq!((r.phase, r.steps.iter().all(|s| s.phase == Phase::Done)), (Phase::Done, true), "{r:?}");
        assert_eq!((answer(&s, "yes").await, migrations(&s)), (0, 2));
        // An installation without open runs writes nothing.
        let before = s.core().db.view().revision();
        sleep_ms(3_600_000).await;
        assert_eq!(s.core().db.view().revision(), before);

        // Nobody answers: the deadline ends it, and the question goes away.
        let id = start(&s, "release", &given).await.unwrap();
        sleep_ms(3_700_000).await;
        assert_eq!((run_now(&s, &id).await.phase, answer(&s, "yes").await), (Phase::Failed, 0));
        let id = start(&s, "release", &given).await.unwrap();
        sleep_ms(20_000).await;
        s.core().ask(Request::Cancel { id: id.clone() }).await.unwrap();
        assert_eq!((run_now(&s, &id).await.phase, answer(&s, "yes").await), (Phase::Cancelled, 0));
    });
}
/// The program dies at every one of its writes, before or after it, and each time while a run is
/// open. The job runs once, and the question is asked once.
#[test]
fn a_workflow_that_is_killed_at_every_write() {
    paused(async {
        let mut s = with_release(4).await;
        // Each write, once from each side.
        for first in [false, true] {
            let mut n = 1;
            loop {
                let after = first != (n % 2 == 0);
                let before = migrations(&s);

                let given = [("version", "1"), ("pause", "5s"), ("calm", "5s")];
                let id = start(&s, "release", &given).await.unwrap();
                s.start(n, after);
                let (mut dead, mut asked) = (false, 0);
                for _ in 0..200 {
                    sleep_ms(5_000).await;
                    if s.core().fuse.blown.load(Relaxed) {
                        dead = true;
                        s.start(i64::MAX, false);
                    }
                    // It may die while we answer.
                    let n = tokio::time::timeout(std::time::Duration::from_secs(5), answer(&s, "yes")).await;
                    asked = asked.max(n.unwrap_or(1));
                    if run_now(&s, &id).await.phase != Phase::Running {
                        break;
                    }
                }
                let r = run_now(&s, &id).await;
                assert_eq!(r.phase, Phase::Done, "write {n}, after: {after}: {r:?}");
                assert_eq!((migrations(&s), asked), (before + 1, 1), "write {n}, after: {after}");
                s.start(i64::MAX, false);
                if !dead {
                    break;
                }
                n += 1;
            }
            println!("{} writes", n - 1);
            assert!(n > 10);
        }
        s.fine();
    });
}
