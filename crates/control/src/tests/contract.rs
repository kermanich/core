//! What `CONTRACT.md` promises to engines, rule by rule.
use super::{
    shop::{SHOP, Shop, edit},
    *,
};
use crate::{
    courier::version,
    db::{Intent, OpKind, OpRow, StrayRow},
    world::sleep_ms,
};
use kermanich_model::{Loss, Object, PlanLine, State};
use kermanich_proto::engine::{
    Found, Manifest, Next, Outcome, Perform, PlanInput, Reading, Step, Subject, TypeInfo,
};
use kermanich_sim::{Cloud, Fate, Faults};
use std::time::Duration;

fn one(kind: &str) -> Tree {
    let target = format!("target: {TARGET}\ninstallation: e2e\nnamespace: /shop\n");
    let x = format!("kind: {kind}\nname: x\nspec: {{}}\n");
    Tree::from([("t/target.yaml".into(), target.into()), ("t/x.yaml".into(), x.into())])
}
fn object(c: &Core, label: &str) -> Object {
    c.db.view().named(&target_id(), label).unwrap_or_else(|| panic!("no {label}"))
}

/// Counts in its own state how often it was told something.
struct Asks;
impl Engine for Asks {
    fn describe(&self) -> Manifest {
        let t = TypeInfo {
            kind: "Postgres".into(),
            classes: vec![],
            longest_call_seconds: 60,
            listing_delay_seconds: 0,
        };
        Manifest {
            name: "asks".into(),
            version: "0".into(),
            types: vec![t],
            child_kinds: vec![],
            needs_network: false,
        }
    }
    fn check(&self, _: &Object) -> Vec<Fault> {
        vec![]
    }
    fn next(&self, s: &Subject) -> Next {
        let count = |k: &str| s.object.engine_state.get(k).and_then(Value::as_int).unwrap_or(0);
        let answers = count("answers") + i64::from(s.answers.get("Q").is_some_and(|a| a == "yes"));
        let rotations = count("rotations") + i64::from(s.operation.as_deref() == Some("rotate"));
        let step = if answers == 0 {
            Step::Ask {
                code: "Q".into(),
                question: "Shall I?".into(),
                answers: vec!["yes".into(), "no".into()],
            }
        } else {
            Step::Settled { recheck_seconds: 5 }
        };
        let engine_state = Value::map([("answers", answers.into()), ("rotations", rotations.into())]);
        Next { step, engine_state, status: Value::Null, connection: None }
    }
    fn read<'a>(&'a self, _: &'a Subject) -> BoxFuture<'a, Reading> {
        Box::pin(async { Reading::NotFound })
    }
    fn plan<'a>(&'a self, _: &'a PlanInput) -> BoxFuture<'a, Result<Vec<PlanLine>, Fault>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn perform<'a>(&'a self, _: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async { unreachable!("it never calls") })
    }
    fn find<'a>(&'a self, _: &'a Perform) -> BoxFuture<'a, Result<Vec<Found>, Fault>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn list<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<Vec<Found>, Fault>> {
        Box::pin(async { Ok(vec![]) })
    }
}

/// 1. Wherever the core dies, an answer and an operation reach one stored `Next`, and only one.
#[test]
fn answers_and_operations_are_seen_once() {
    for fuse in 1..12 {
        for after in [false, true] {
            paused(async move {
                let mut m = Machine::new(fuse as u64);
                m.engines = vec![("postgres", Arc::new(Asks))];
                let c = m.run();
                c.apply(&one("Postgres"), "t").await.unwrap();
                sleep_ms(5_000).await;
                let ops: Vec<OpRow> = c.db.view().rows("");
                assert!(matches!(ops[0].kind, OpKind::Question { .. }));
                drop(c);

                // The two requests take one write each. The rest of the fuse burns in the driver.
                let mut c = m.start(fuse, after);
                let requests = [
                    Request::Answer { question: ops[0].id.clone(), choice: "yes".into() },
                    Request::Operate {
                        namespace: "/shop".into(),
                        label: "Postgres/x".into(),
                        operation: "rotate".into(),
                    },
                ];
                for (r, done) in requests.into_iter().zip(["answered", "`rotate` started"]) {
                    let _ = tokio::time::timeout(Duration::from_secs(1), c.ask(r.clone())).await;
                    if c.fuse.blown.load(Relaxed) {
                        c = m.run();
                        if !c.db.view().audit().iter().any(|a| a.what == done) {
                            c.ask(r).await.unwrap();
                        }
                    }
                }
                sleep_ms(30_000).await;
                let c = if c.fuse.blown.load(Relaxed) { m.run() } else { c };
                sleep_ms(60_000).await;
                let want = Value::map([("answers", 1.into()), ("rotations", 1.into())]);
                assert_eq!(object(&c, "Postgres/x").engine_state, want, "died at {fuse}, {after}");
                assert!(c.db.view().rows::<OpRow>("").is_empty());
                let r = Request::Operate {
                    namespace: "/shop".into(),
                    label: "Postgres/x".into(),
                    operation: "zap".into(),
                };
                assert_eq!(c.ask(r).await.unwrap_err().code, "UnknownOperation");
            });
        }
    }
}

/// 2. and 3. Two databases on one server.
#[test]
fn shared_children_and_their_secrets() {
    paused(async {
        let mut s = Shop::new(5);
        let more = "kind: Postgres\nname: second\nspec: {}\n";
        s.files.insert("packages/shop/second.yaml".into(), more.into());
        s.commit().await.unwrap();
        s.settles(300).await;
        let v = s.core().db.view();
        let (a, b) = (object(s.core(), "Postgres/orders"), object(s.core(), "Postgres/second"));
        let names = |o: &Object| v.children(&o.id).iter().map(Object::label).collect::<BTreeSet<_>>();
        let shared = ["Secret/pg-admin", "Service/pg", "Volume/pg-data"];
        assert!(shared.iter().all(|l| names(&a).contains(*l) && names(&b).contains(*l)));
        assert!(names(&a).contains("Secret/orders-app") && !names(&b).contains("Secret/orders-app"));
        assert_eq!(v.of_kind("Volume").len(), 2, "one disk for both, and the one for uploads");

        let uses = s.core().links.placements.now().uses;
        let may = |who: &Object, secret: &str| {
            let x = object(s.core(), secret);
            uses.iter().any(|(id, r)| *id == who.id && r.secret == x.id && r.version == version(&x))
        };
        assert!(may(&a, "Secret/orders-app") && may(&a, "Secret/pg-admin") && may(&b, "Secret/pg-admin"));
        assert!(
            !may(&b, "Secret/orders-app") && !may(&a, "Secret/second-app") && !may(&a, "Secret/session-key")
        );

        // The first parent goes. What both used stays with the second one.
        s.files.remove("packages/shop/database.yaml");
        edit(
            &mut s.files,
            SHOP,
            "    - {ref: Postgres/orders, as: DB}\n",
            "    - {ref: Postgres/second, as: DB}\n",
        );
        edit(
            &mut s.files,
            SHOP,
            "{ref: Postgres/orders, as: DB, access: owner}",
            "{ref: Postgres/second, as: DB}",
        );
        s.commit().await.unwrap();
        sleep_ms(120_000).await;
        assert_eq!(s.allow().await, ["Postgres/orders drop-database"]);
        s.until(180, "orders goes", async || s.state("Postgres/orders").is_none()).await;
        s.settles(180).await;
        assert!(s.allow().await.is_empty(), "nothing shared is planned as a delete");
        assert!(shared.iter().all(|l| s.state(l) == Some(State::Wanted)));
        assert_eq!(s.state("Secret/orders-app"), None);

        // The last one takes them along.
        s.files.remove("packages/shop/second.yaml");
        edit(&mut s.files, SHOP, "    - {ref: Postgres/second, as: DB}\n", "");
        edit(
            &mut s.files,
            SHOP,
            "    - {ref: Postgres/second, as: DB}\n",
            "    - {ref: Config/switches, as: S}\n",
        );
        s.commit().await.unwrap();
        sleep_ms(120_000).await;
        s.allow().await;
        s.until(180, "the server goes", async || s.state("Service/pg").is_none()).await;
        assert_eq!(s.state("Volume/pg-data"), Some(State::Retiring));
        s.fine();
    });
}

/// 4. A value that can be made again is no loss.
#[test]
fn only_secrets_that_cannot_come_back_need_a_person() {
    paused(async {
        let m = Machine::new(6);
        let c = m.run();
        let mut t = one("Config");
        t.remove("t/x.yaml");
        for i in 0..12 {
            t.insert(
                format!("t/c{i}.yaml"),
                format!("kind: Config\nname: c{i}\nspec: {{empty: true}}\n").into(),
            );
        }
        let mut with = t.clone();
        for (name, more) in [("keep", ""), ("again", "  onLoss: reissue\n")] {
            let text = format!(
                "kind: Secret\nname: {name}\nspec:\n  source: {{generate: {{keys: {{k: {{password: 20}}}}}}}}\n{more}"
            );
            with.insert(format!("t/{name}.yaml"), text.into());
        }
        c.apply(&with, "t").await.unwrap();
        sleep_ms(10_000).await;
        assert_eq!(m.courier.there.lock().unwrap().len(), 2);
        let plan = c.apply(&t, "t").await.unwrap();
        let loss = |l: &str| plan.lines.iter().find(|x| x.object == l).unwrap().loss.clone();
        assert_eq!(loss("Secret/again"), Loss::Nothing);
        assert!(loss("Secret/keep").is_loss());
        let waits: Vec<&str> = plan.waits_for.iter().map(|w| w.object.as_str()).collect();
        assert_eq!(waits, ["Secret/keep"]);
        sleep_ms(60_000).await;
        let left: Vec<String> = c.db.view().of_kind("Secret").iter().map(Object::label).collect();
        assert_eq!(left, ["Secret/keep"]);
        assert_eq!(m.courier.there.lock().unwrap().len(), 1);
    });
}

/// 5. A copy counts until its node says that it is gone.
#[test]
fn secrets_know_how_many_copies_hold_them() {
    paused(async {
        let mut s = Shop::new(7);
        s.commit().await.unwrap();
        s.settles(300).await;
        sleep_ms(10_000).await;
        let holders = |s: &Shop| object(s.core(), "Secret/session-key").status.get("holders").cloned();
        assert_eq!(holders(&s), Some(3.into()));
        s.link = JoinSet::new(); // The node cannot be reached any more.
        edit(&mut s.files, SHOP, "copies: 3", "copies: 0");
        s.commit().await.unwrap();
        sleep_ms(1_800_000).await;
        assert_eq!(holders(&s), Some(3.into()));
        s.link = s.node.connect(s.core().links.clone());
        sleep_ms(30_000).await;
        assert_eq!(holders(&s), Some(0.into()));
        s.fine();
    });
}

/// 6. A refusal says nothing about the attempt before it.
#[test]
fn an_unclear_create_keeps_its_token() {
    paused(async {
        let cloud = Cloud::new(1, Faults::NONE);
        cloud.force([Fate::LostAnswer, Fate::Throttled, Fate::Denied, Fate::Throttled]);
        let mut m = Machine::new(8);
        m.engines = vec![("sim", Arc::new(cloud.clone()))];
        let c = m.run();
        c.apply(&one("Database"), "t").await.unwrap();
        let id = object(&c, "Database/x").id;
        let (mut names, mut attempts) = (BTreeSet::new(), 0);
        for _ in 0..6000 {
            sleep_ms(100).await;
            if let Some(i) = c.db.view().row::<Intent>(id.as_str()) {
                attempts = attempts.max(i.attempt);
                names.insert((i.token, i.fresh_name));
            }
        }
        assert_eq!((names.len(), attempts, cloud.things().len()), (1, 5, 1));
        assert!(object(&c, "Database/x").is_ready());
    });
}

/// 7. Not being found once proves nothing.
#[test]
fn absence_is_believed_late() {
    paused(async {
        let cloud = Cloud::new(1, Faults::NONE);
        let mut m = Machine::new(9);
        m.engines = vec![("sim", Arc::new(cloud.clone()))];
        let c = m.run();
        c.apply(&one("Network"), "t").await.unwrap();
        sleep_ms(60_000).await;
        assert!(cloud.stranger_deletes(&cloud.things()[0].handle));
        while object(&c, "Network/x").condition("Ready").unwrap().reason != "CannotFind" {
            sleep_ms(100).await;
        }
        let seen = cloud.now();
        sleep_ms(80_000).await;
        assert_eq!(cloud.things().len(), 0);
        sleep_ms(60_000).await;
        assert_eq!(cloud.things().len(), 1);
        let sure = u64::from(kermanich_sim::LONGEST_CALL + kermanich_sim::LISTING_DELAY) * 1000;
        assert!(cloud.things()[0].born >= seen + sure - 1000);
    });
}

/// 8. An engine that cannot list says nothing about what exists.
#[test]
fn an_engine_that_cannot_list() {
    paused(async {
        let mut s = Shop::new(10);
        s.commit().await.unwrap();
        s.settles(300).await;
        sleep_ms(15_000).await;
        let before = s.core().db.view().revision();
        sleep_ms(2 * 3_600_000).await;
        let v = s.core().db.view();
        assert_eq!(v.revision(), before);
        assert!(v.rows::<StrayRow>("").is_empty());
        assert!(v.all_objects().iter().all(Object::is_ready));
        s.fine();
    });
}
