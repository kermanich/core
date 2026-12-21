//! What the pages of the web console are told.
use super::{
    shop::{SHOP, Shop, edit},
    *,
};
use crate::{db::RolloutRow, world::sleep_ms};
use kermanich_proto::{
    change::{ClaimKind, RolloutOrder},
    health::{Judgement, Measure},
    look::{NetworkView, Question, RolloutView, Told},
};

const NS: &str = "/shop";
fn name(label: &str) -> (String, String) {
    (NS.into(), label.into())
}
async fn look(s: &Shop, q: Question) -> Result<Told, Fault> {
    match s.core().ask(Request::Look(q)).await? {
        Reply::Look(t) => Ok(t),
        x => panic!("{x:?}"),
    }
}
async fn rollout(s: &Shop) -> RolloutView {
    match look(s, Question::Rollouts { of: Some(name("Service/shop")) }).await {
        Ok(Told::Rollouts(mut l)) => l.remove(0),
        x => panic!("{x:?}"),
    }
}
async fn network(s: &Shop, label: &str) -> NetworkView {
    let (namespace, label) = name(label);
    match look(s, Question::Network { namespace, label }).await {
        Ok(Told::Network(n)) => n,
        x => panic!("{x:?}"),
    }
}

#[test]
fn a_rollout_as_its_page_shows_it() {
    paused(async {
        let mut s = Shop::new(23);
        let steps = "firstCopyFor: 5s, deadline: 2m, watch: 2m, hold: 1m, steps: [10%, 50%]}";
        edit(&mut s.files, SHOP, "firstCopyFor: 5s, deadline: 1m, watch: 10s}", steps);
        s.commit().await.unwrap();
        s.settles(300).await;
        let r = rollout(&s).await;
        assert!(r.run.is_none() && r.versions.len() == 1 && r.says.is_empty(), "{r:?}");
        assert_eq!((r.versions[0].ready, r.wanted_copies), (3, 3));
        assert_eq!(r.rules.steps, [10, 50]);
        // Nothing that is worth a place on the page of all rollouts.
        let Told::Rollouts(l) = look(&s, Question::Rollouts { of: None }).await.unwrap() else { panic!() };
        assert!(l.is_empty(), "{l:?}");
        let calm = s.core().db.view().revision();
        let Told::Machine(l) = look(&s, Question::Machine { name: "vm".into() }).await.unwrap() else {
            panic!()
        };
        assert_eq!(l.iter().filter(|c| c.object == "Service/shop" && c.ready).count(), 3, "{l:?}");
        assert!(l.iter().any(|c| c.object == "Service/pg" && c.volumes == ["Volume/pg-data"]), "{l:?}");
        let Told::Machine(l) = look(&s, Question::Machine { name: "x".into() }).await.unwrap() else {
            panic!()
        };
        assert!(l.is_empty());

        edit(&mut s.files, SHOP, "args: [serve]", "args: [serve, again]");
        s.commit().await.unwrap();
        // The numbers that the rollout decides by.
        let (mut seen, mut split, mut paused) = (None, false, None);
        for _ in 0..900 {
            let r = rollout(&s).await;
            let Some(run) = &r.run else {
                if seen.is_some() {
                    break;
                }
                sleep_ms(500).await;
                continue;
            };
            let new = r.versions.iter().find(|v| v.version == run.to).unwrap();
            split |= new.weight == Some(10);
            for c in new.checks.iter().filter(|c| c.measure == Measure::Errors) {
                assert_eq!((c.reporters, c.limit), (1, 10_000));
                if c.answer.value.is_some() {
                    assert!(c.answer.events > 0 && c.answer.seen == 1, "{c:?}");
                    seen = Some(c.judgement);
                }
            }
            if paused.is_none() {
                let (namespace, label) = name("Service/shop");
                let (kind, for_ms, reason) = (ClaimKind::Pause, 60_000, "lunch".into());
                let q = Request::Claim { namespace, label, kind, value: 0, for_ms, reason };
                s.core().ask(q).await.unwrap();
                paused = Some(rollout(&s).await.claims);
            }
            sleep_ms(500).await;
        }
        assert_eq!((seen, split), (Some(Judgement::Good), true));

        edit(&mut s.files, SHOP, "args: [serve, again]", "args: [errors]");
        s.commit().await.unwrap();
        s.until(600, "the way back", async || !rollout(&s).await.rejected.is_empty()).await;
        s.until(300, "the end", async || rollout(&s).await.run.is_none()).await;
        let claim = &paused.unwrap()[0];
        assert_eq!((claim.kind, claim.reason.as_str()), (ClaimKind::Pause, "lunch"));
        let r = rollout(&s).await;
        assert!(r.rejected[0].why.contains("of its requests fail"), "{r:?}");
        let Told::Rollouts(l) = look(&s, Question::Rollouts { of: None }).await.unwrap() else { panic!() };
        assert_eq!(l.len(), 1, "what went back is news");

        // Looking changes nothing.
        s.settles(900).await;
        let before = s.core().db.view().revision();
        assert!(before > calm);
        for _ in 0..50 {
            rollout(&s).await;
            network(&s, "Service/shop").await;
        }
        assert_eq!(s.core().db.view().revision(), before);
        let v = s.core().db.view();
        let id = v.named(&target_id(), "Service/shop").unwrap().id;
        let row: RolloutRow = v.row(id.as_str()).unwrap();
        assert_eq!(r.stable, row.stable.map(|k| k.version));
        let (namespace, label) = name("Service/shop");
        let q = Request::Rollout { namespace, label, order: RolloutOrder::Retry, reason: "again".into() };
        s.core().ask(q).await.unwrap();
        // The failed requests of the first try are less than a minute old, and do not end this one.
        s.until(60, "another try", async || rollout(&s).await.run.is_some()).await;
    });
}

#[test]
fn both_sides_of_the_network() {
    paused(async {
        let mut s = Shop::new(24);
        s.core().open_network().await;
        s.commit().await.unwrap();
        s.settles(300).await;
        assert!(!network(&s, "Service/shop").await.enforced);
        let policy = "kind: NetworkPolicy
name: closed
spec:
  allow:
    - {from: {addresses: [10.20.0.0/16]}, to: Service/shop, port: 8080, why: the office}
    - {from: Service/uploads, to: outside, why: scanner}
";
        s.files.insert("packages/shop/policy.yaml".into(), policy.into());
        s.commit().await.unwrap();
        s.settles(300).await;

        let n = network(&s, "Service/shop").await;
        assert_eq!((n.enforced, n.by_default, n.policies.len()), (true, false, 1));
        let office = n.callers.iter().find(|w| w.what == "10.20.0.0/16").expect("the office");
        assert_eq!((office.port, office.because.path.as_str()), (Some(8080), "spec.allow.0"));
        assert_eq!(office.because.file, "packages/shop/policy.yaml");
        assert!(n.callers.iter().any(|w| w.because.object == "Route/shop"), "{n:?}");
        // The way to its database: written at the shop, and the other end is made by the engine.
        let db = n.callees.iter().find(|w| w.port == Some(5432)).expect("the database");
        assert_eq!(db.who, Some(name("Service/pg")));
        assert_eq!((db.because.object.as_str(), db.because.file.as_str()), ("Service/shop", SHOP));
        assert!(db.because.line > 0);
        // The add-on speaks for its parts.
        let pg = network(&s, "Postgres/orders").await;
        assert!(pg.callers.iter().any(|w| w.who == Some(name("Service/shop"))), "{pg:?}");
        let up = network(&s, "Service/uploads").await;
        assert!(up.callees.iter().any(|w| w.what.contains("outside")), "{up:?}");
        assert!(!n.callees.iter().any(|w| w.what.contains("outside")), "{n:?}");
        assert_eq!(
            look(&s, Question::Rollouts { of: Some(name("Postgres/orders")) }).await.unwrap_err().code,
            "NotPossible"
        );

        // A new installation needs no policy for this, and the shop runs in it.
        let mut s = Shop::new(25);
        s.commit().await.unwrap();
        s.settles(300).await;
        let n = network(&s, "Service/shop").await;
        assert_eq!((n.enforced, n.by_default, n.policies.len()), (true, true, 0));
        assert!(
            n.callees.iter().any(|w| w.port == Some(5432))
                && n.callers.iter().any(|w| w.because.object == "Route/shop")
        );
    });
}
