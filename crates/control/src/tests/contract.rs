//! What `CONTRACT.md` promises to engines, rule by rule.
use super::{
    shop::{SHOP, Shop, edit},
    *,
};
use crate::{
    courier::version,
    db::{Intent, OpKind, OpRow, StrayRow, VolumeRow},
    world::sleep_ms,
};
use kermanich_model::{Loss, Object, PlanLine, State};
use kermanich_proto::engine::{
    Again, Effect, Found, Manifest, Next, Outcome, Perform, PlanInput, Reading, Step, Subject, TypeInfo,
};
use kermanich_proto::{node::VolumeWant, secrets::VersionRef, wire};
use kermanich_sim::{Cloud, Fate, Faults};
use std::{sync::atomic::AtomicU32, time::Duration};

pub fn one(kind: &str) -> Tree {
    let target = format!("target: {TARGET}\ninstallation: e2e\nnamespace: /shop\n");
    let x = format!("kind: {kind}\nname: x\nspec: {{}}\n");
    Tree::from([("t/target.yaml".into(), target.into()), ("t/x.yaml".into(), x.into())])
}
pub fn object(c: &Core, label: &str) -> Object {
    c.db.view().named(&target_id(), label).unwrap_or_else(|| panic!("no {label}"))
}

/// Counts in its own state how often it was told something, or makes the same call for ever.
struct Asks(Option<Arc<AtomicU32>>);
impl Engine for Asks {
    fn describe(&self) -> Manifest {
        let t = TypeInfo {
            kind: "Postgres".into(),
            classes: vec![],
            longest_call_seconds: 60,
            listing_delay_seconds: 0,
            maturity: None,
        };
        Manifest {
            name: "asks".into(),
            version: "0".into(),
            types: vec![t],
            child_kinds: vec![],
            needs_network: false,
            in_cloud: false,
            program: kermanich_proto::version::Program::this(),
        }
    }
    fn check(&self, _: &Object) -> Vec<Fault> {
        vec![]
    }
    fn next(&self, s: &Subject) -> Next {
        let count = |k: &str| s.object.engine_state.get(k).and_then(Value::as_int).unwrap_or(0);
        let answers = count("answers") + i64::from(s.answers.get("Q").is_some_and(|a| a == "yes"));
        let rotations = count("rotations") + i64::from(s.operation.as_deref() == Some("rotate"));
        let step = if self.0.is_some() {
            Step::Call(kermanich_proto::engine::Call {
                step: "polish".into(),
                effect: Effect::Change,
                again: Again::Harmless,
                loss: Loss::Nothing,
                target: None,
                longest_seconds: 5,
                request: Value::Null,
            })
        } else if answers == 0 {
            Step::Ask {
                code: "Q".into(),
                question: "Shall I?".into(),
                answers: vec!["yes".into(), "no".into()],
            }
        } else {
            Step::Settled { recheck_seconds: 5 }
        };
        let engine_state = Value::map([("answers", answers.into()), ("rotations", rotations.into())]);
        Next { step, engine_state, status: Value::Null, connection: None, drift: vec![] }
    }
    fn read<'a>(&'a self, _: &'a Subject) -> BoxFuture<'a, Reading> {
        Box::pin(async { Reading::NotFound })
    }
    fn plan<'a>(&'a self, _: &'a PlanInput) -> BoxFuture<'a, Result<Vec<PlanLine>, Fault>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn perform<'a>(&'a self, _: &'a Perform) -> BoxFuture<'a, Outcome> {
        self.0.as_ref().expect("it never calls").fetch_add(1, Relaxed);
        Box::pin(async { Outcome::Done { handle: None, reading: None } })
    }
    fn find<'a>(&'a self, _: &'a Perform) -> BoxFuture<'a, Result<Vec<Found>, Fault>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn list<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<Vec<Found>, Fault>> {
        Box::pin(async { Ok(vec![]) })
    }
}

/// The engine in its own program, which can hang, die, say nonsense or not be there.
fn serve(path: &std::path::Path, mood: Arc<Mutex<&'static str>>) -> tokio::task::JoinHandle<()> {
    use kermanich_proto::engine::{Reply, Request};
    let _ = std::fs::remove_file(path);
    let l = tokio::net::UnixListener::bind(path).unwrap();
    let answer = move |_, q: Request, _: wire::Early<Reply>| {
        let mood = *mood.lock().unwrap();
        async move {
            let e = Asks(None);
            Ok(match q {
                Request::Describe => Reply::Manifest(e.describe()),
                _ if mood == "dies" => panic!("this engine ends here, as the test wants"),
                _ if mood == "nonsense" => Reply::Faults(vec![]),
                Request::Check(o) => Reply::Faults(e.check(&o)),
                Request::Next(s) if mood == "greedy" => {
                    let mut n = e.next(&s);
                    n.engine_state = Value::map([("x", "y".repeat(65 << 10).into())]);
                    Reply::Next(Box::new(n))
                }
                Request::Next(s) => Reply::Next(Box::new(e.next(&s))),
                Request::Read(s) => Reply::Reading(e.read(&s).await),
                Request::Plan(p) => Reply::Plan(e.plan(&p).await?),
                _ => Reply::Found(vec![]),
            })
        }
    };
    tokio::spawn(async move { drop(wire::serve(l, answer).await) })
}

/// An engine that did not decide has seen nothing, and what it cannot say is never "absent".
#[test]
fn an_engine_in_another_program_may_break_at_any_time() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let folder = std::env::temp_dir().join(format!("kermanich-control-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("postgres.sock");
        let mood = Arc::new(Mutex::new(""));
        let engine = serve(&path, mood.clone());
        let mut m = Machine::new(1);
        m.remote = Some(folder.clone());
        let c = m.run();
        c.apply(&one("Postgres"), "t").await.unwrap();
        let until = async |what: &str, f: &dyn Fn() -> bool| {
            for _ in 0..600 {
                if f() {
                    return;
                }
                sleep_ms(50).await;
            }
            panic!("{what} did not happen");
        };
        let questions = || c.db.view().rows::<OpRow>("");
        until("the question", &|| !questions().is_empty()).await;
        let question = questions()[0].id.clone();
        let x = || object(&c, "Postgres/x");
        for broken in ["dies", "nonsense", "greedy", "away"] {
            *mood.lock().unwrap() = broken;
            if broken == "away" {
                engine.abort();
                std::fs::remove_file(&path).unwrap();
            }
            if broken == "dies" {
                c.ask(Request::Answer { question: question.clone(), choice: "yes".into() }).await.unwrap();
            }
            let code = match broken {
                "dies" => "Interrupted",
                "nonsense" => "BadAnswer",
                "greedy" => "StateTooLarge",
                _ => "Unreachable",
            };
            until(code, &|| x().condition("Ready").is_some_and(|r| r.reason == code)).await;
            assert_eq!(x().engine_state.get("answers"), Some(&0.into()));
        }
        *mood.lock().unwrap() = "";
        let engine = serve(&path, mood.clone());
        until("the answer", &|| x().engine_state.get("answers") == Some(&1.into())).await;

        // Five crashes on one object, then it is left alone. Others are still served.
        let r = crate::remote::Remote::new(path.clone());
        let s = crate::driver::subject(&c.db.view(), &x(), &c.db.view().work(&x().id), "e2e", None, 0);
        *mood.lock().unwrap() = "dies";
        for i in 0..7 {
            let want = if i < 5 { "Interrupted" } else { "EngineCrashes" };
            assert_eq!(r.decide(&s).await.unwrap_err().code, want);
        }
        assert!(matches!(r.read(&s).await, Reading::CannotTell { .. }));
        *mood.lock().unwrap() = "";
        let mut other = s.clone();
        other.object.spec_version += 1;
        assert!(r.decide(&other).await.is_ok());
        engine.abort();
        std::fs::remove_dir_all(&folder).unwrap();
    });
}

/// An engine that never gets where it wants to go must not cost a fortune.
#[test]
fn a_call_that_repeats_for_ever_slows_down() {
    paused(async {
        let calls = Arc::new(AtomicU32::new(0));
        let mut m = Machine::new(1);
        m.engines = vec![("postgres", Arc::new(Asks(Some(calls.clone()))))];
        let c = m.run();
        c.apply(&one("Postgres"), "t").await.unwrap();
        sleep_ms(3_600_000).await;
        let n = calls.load(Relaxed);
        assert!((25..50).contains(&n), "{n} calls in an hour");
    });
}

/// 1. Wherever the core dies, an answer and an operation reach one stored `Next`, and only one.
#[test]
fn answers_and_operations_are_seen_once() {
    for fuse in 1..12 {
        for after in [false, true] {
            paused(async move {
                let mut m = Machine::new(fuse as u64);
                m.engines = vec![("postgres", Arc::new(Asks(None)))];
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

#[test]
fn a_field_without_effect_is_said_at_every_apply() {
    paused(async {
        let m = Machine::new(6);
        let c = m.run();
        let mut t = one("Config");
        t.remove("t/x.yaml");
        let secret = |keep: u32| {
            format!(
                "kind: Secret\nname: s\nspec:\n  source: {{generate: {{keys: {{k: {{password: 20}}}}}}}}\n  \
                 keepVersions: {keep}\n"
            )
        };
        for (keep, said) in [(5, false), (2, true), (2, true)] {
            t.insert("t/s.yaml".into(), secret(keep).into());
            let plan = c.apply(&t, "t").await.unwrap();
            let there = plan.notes.iter().any(|n| n == "Secret/s: `spec.keepVersions` has no effect yet");
            assert_eq!(there, said, "{keep}: {:?}", plan.notes);
            sleep_ms(5_000).await;
        }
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
        for (name, more) in [("keep", "  loses: ten backups\n"), ("again", "  onLoss: reissue\n")] {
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
        let Loss::Named(what) = loss("Secret/keep") else { panic!("{plan:?}") };
        assert_eq!(what, "the secret value, and with it ten backups");
        let waits: Vec<&str> = plan.waits_for.iter().map(|w| w.object.as_str()).collect();
        assert_eq!(waits, ["Secret/keep"]);
        sleep_ms(60_000).await;
        let left: Vec<String> = c.db.view().of_kind("Secret").iter().map(Object::label).collect();
        assert_eq!(left, ["Secret/keep"]);
        assert_eq!(m.courier.there.lock().unwrap().len(), 1);
    });
}

/// Two ordinary commits must not do what one may not do.
#[test]
fn a_secret_stays_precious_when_a_field_says_otherwise() {
    paused(async {
        let m = Machine::new(16);
        let c = m.run();
        let mut t = one("Config");
        t.remove("t/x.yaml");
        for i in 0..12 {
            let text = format!("kind: Config\nname: c{i}\nspec: {{empty: true}}\n");
            t.insert(format!("t/c{i}.yaml"), text.into());
        }
        let mut with = t.clone();
        let text = "kind: Secret\nname: keep\nspec:\n  source: {generate: {keys: {k: {password: 20}}}}\n";
        with.insert("t/keep.yaml".into(), text.into());
        c.apply(&with, "t").await.unwrap();
        sleep_ms(10_000).await;
        with.insert("t/keep.yaml".into(), format!("{text}  onLoss: reissue\n").into());
        c.apply(&with, "t").await.unwrap();
        sleep_ms(600_000).await;
        let plan = c.apply(&t, "t").await.unwrap();
        assert_eq!(plan.waits_for.len(), 1, "{plan:?}");
        sleep_ms(60_000).await;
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

/// A new disk is encrypted. Without its key nobody touches it, and the key goes with it.
#[test]
fn a_disk_and_its_key() {
    paused(async {
        let mut s = Shop::new(13);
        s.commit().await.unwrap();
        s.settles(300).await;
        let disk = |s: &Shop| object(s.core(), "Volume/uploads");
        let row = |s: &Shop| s.core().db.view().row::<VolumeRow>(disk(s).id.as_str()).unwrap();
        let there = |s: &Shop, k: &VersionRef| s.m.courier.there.lock().unwrap().contains(k);
        let key = row(&s).key.unwrap();
        assert!(key.secret == disk(&s).id && there(&s, &key));
        assert_eq!(disk(&s).status.get("encrypted"), Some(&true.into()));
        let given = |s: &Shop| {
            let p = crate::courier::placements(&s.core().db.view());
            p.copies
                .into_iter()
                .filter(|c| c.secrets.contains(&key))
                .map(|c| (c.copy, c.node))
                .collect::<Vec<_>>()
        };
        assert_eq!(given(&s), [(disk(&s).id, row(&s).node)], "only for its node, under its own ID");

        // The node lost it, and the secret store as well.
        s.node.state.lock().unwrap().no_keys = true;
        s.m.courier.there.lock().unwrap().remove(&key);
        // A standby of OpenBao cannot say that it is lost. Nobody is asked then, and the volume says why.
        let standby = |s: &Shop, is| s.m.courier.standby.store(is, std::sync::atomic::Ordering::SeqCst);
        standby(&s, true);
        edit(&mut s.files, SHOP, "size: 1Gi", "size: 2Gi");
        s.commit().await.unwrap();
        let says = |s: &Shop| disk(s).condition("Ready").map(|c| c.text.clone()).unwrap_or_default();
        s.until(600, "why it waits", async || says(&s).contains("only the active OpenBao")).await;
        sleep_ms(3 * 3_600_000).await;
        let questions = s.core().db.view().rows::<OpRow>("");
        assert!(!questions.iter().any(|o| matches!(&o.kind, OpKind::Question { .. })), "{questions:?}");
        assert!(!there(&s, &key), "and no new key");
        standby(&s, false);
        let asked = |s: &Shop| {
            let ops = s.core().db.view().rows::<OpRow>("");
            ops.into_iter().find(
                |o| matches!(&o.kind, OpKind::Question { code, answer: None, .. } if code == "KeyMissing"),
            )
        };
        s.until(600, "a question", async || asked(&s).is_some()).await;
        assert!(!disk(&s).is_ready());
        let order = row(&s).order;
        sleep_ms(3 * 3_600_000).await;
        assert_eq!(row(&s).order, order, "it waits, and orders nothing");
        assert!(!there(&s, &key), "a new key would open nothing");
        s.m.courier.there.lock().unwrap().insert(key.clone());
        s.node.state.lock().unwrap().no_keys = false;
        let question = asked(&s).unwrap().id;
        s.core().ask(Request::Answer { question, choice: "look-again".into() }).await.unwrap();
        s.settles(600).await;
        assert_eq!(row(&s).key.as_ref(), Some(&key));

        // Into the trash with its key, and back.
        let all = s.files.clone();
        let text = String::from_utf8(all[SHOP].clone()).unwrap();
        let out = |d: &&str| !d.contains("name: uploads") && !d.contains("kind: Route");
        s.files.insert(SHOP.into(), text.split("---\n").filter(out).collect::<Vec<_>>().join("---\n").into());
        s.commit().await.unwrap();
        for _ in 0..3 {
            sleep_ms(60_000).await;
            s.allow().await;
        }
        sleep_ms(60_000).await;
        assert_eq!(disk(&s).status.get("state"), Some(&"Trashed".into()));
        assert!(there(&s, &key) && given(&s).len() == 1);
        s.files = all;
        s.commit().await.unwrap();
        s.settles(600).await;
        assert!(matches!(&row(&s).want, VolumeWant::Exists { key: Some(k), .. } if *k == key));

        // Away for good.
        s.files.insert(SHOP.into(), text.split("---\n").filter(out).collect::<Vec<_>>().join("---\n").into());
        s.commit().await.unwrap();
        for _ in 0..3 {
            sleep_ms(60_000).await;
            s.allow().await;
        }
        sleep_ms(60_000).await;
        let (namespace, label) = ("/shop".into(), "Volume/uploads".into());
        let r = Request::Operate { namespace, label, operation: "destroy".into() };
        s.core().ask(r).await.unwrap();
        s.allow().await;
        s.until(120, "the disk goes", async || s.state("Volume/uploads").is_none()).await;
        assert!(!there(&s, &key), "nobody can read an old copy of it");
        s.fine();
    });
}
/// By hand, by rule, and a new volume from one. Never over the old one, and never an empty one instead.
#[test]
fn snapshots_and_a_volume_from_one() {
    paused(async {
        let mut s = Shop::new(15);
        s.commit().await.unwrap();
        s.settles(300).await;
        let disk = |s: &Shop, label: &str| object(s.core(), label);
        let row = |s: &Shop, l: &str| s.core().db.view().row::<VolumeRow>(disk(s, l).id.as_str()).unwrap();
        let (namespace, label) = ("/shop".into(), "Volume/uploads".into());
        s.core().ask(Request::Operate { namespace, label, operation: "snapshot".into() }).await.unwrap();
        s.until(60, "a snapshot", async || !row(&s, "Volume/uploads").snapshots.is_empty()).await;
        s.settles(60).await;
        sleep_ms(3_600_000).await;
        let at = row(&s, "Volume/uploads").snapshots;
        assert_eq!(at.len(), 1, "one wish, one snapshot");
        let time = crate::builtin::cron::rfc3339(at[0] * 1000);
        assert_eq!(
            disk(&s, "Volume/uploads").status.get("snapshots"),
            Some(&Value::List(vec![time.as_str().into()]))
        );

        let good = s.files.clone();
        let why_not = async |s: &mut Shop| match s.commit().await {
            Err(f) => format!("{f:?}"),
            Ok(_) => format!("{:?}", s.core().status().await),
        };
        let new = |from: &str| format!("kind: Volume\nname: again\nspec:\n  size: 2Gi\n  from: {from}\n");
        const FILE: &str = "targets/dev/again.yaml";
        for (from, reason) in [
            ("Volume/uploads@2020-01-01T00:00:00Z".to_owned(), "has no snapshot of 2020"),
            (format!("Volume/none@{time}"), "there is no Volume/none"),
            (format!("Volume/pg-data@{time}"), "has no snapshots"),
            ("Volume/uploads".to_owned(), "is not like"),
            (format!("Secret/uploads@{time}"), "is not like"),
        ] {
            s.files.insert(FILE.into(), new(&from).into());
            let said = why_not(&mut s).await;
            assert!(said.contains(reason), "{reason}: {said}");
        }
        s.files = good.clone();
        for (size, reason) in [
            (format!("size: 1Gi\n  from: Volume/uploads@{time}"), "Nothing is written over a volume"),
            ("size: 1Gi\n  snapshots: {every: 1m, keep: 1d}".into(), "is less than 5m"),
            ("size: 1Gi\n  snapshots: {every: 1d, keep: 1h}".into(), "is less than `every`"),
            ("size: 1Gi\n  snapshots: {every: 5m, keep: 30d}".into(), "200 are the most"),
        ] {
            s.files = good.clone();
            edit(&mut s.files, SHOP, "size: 1Gi", &size);
            let said = why_not(&mut s).await;
            assert!(said.contains(reason), "{reason}: {said}");
        }

        // The node has lost its key while it is made. That it begins with a snapshot is not forgotten.
        s.files = good;
        s.files.insert(FILE.into(), new(&format!("Volume/uploads@{time}")).into());
        s.node.state.lock().unwrap().no_keys = true;
        s.commit().await.unwrap();
        s.until(60, "an order", async || {
            let v = s.core().db.view();
            let o = v.named(&target_id(), "Volume/again");
            o.and_then(|o| v.row::<VolumeRow>(o.id.as_str())).is_some_and(|r| r.state.is_some())
        })
        .await;
        let from = |s: &Shop| match row(s, "Volume/again").want {
            VolumeWant::Exists { from, first, .. } => (from, first),
            w => panic!("{w:?}"),
        };
        let old = row(&s, "Volume/uploads");
        let given = |s: &Shop| {
            let p = crate::courier::placements(&s.core().db.view());
            p.copies.into_iter().find(|c| c.copy == row(s, "Volume/again").volume).unwrap().secrets
        };
        assert_eq!(given(&s), [row(&s, "Volume/again").key.unwrap(), old.key.clone().unwrap()]);
        s.node.state.lock().unwrap().no_keys = false;
        edit(&mut s.files, FILE, "size: 2Gi", "size: 3Gi");
        s.commit().await.unwrap();
        s.settles(300).await;
        assert_eq!(from(&s), (None, false));
        assert_eq!(given(&s).len(), 1, "the key of the old one is not needed any more");
        let new = row(&s, "Volume/again");
        assert!(new.node == old.node && new.key != old.key);
        assert_eq!(row(&s, "Volume/uploads").want, old.want, "the old one is as it was");

        // The snapshot goes, and the line may stay in the file. By rule from now on.
        edit(&mut s.files, SHOP, "size: 1Gi", "size: 1Gi\n  snapshots: {every: 6h, keep: 3d}");
        s.node.state.lock().unwrap().snapshots.clear();
        s.commit().await.unwrap();
        sleep_ms(60_000).await;
        // The one by hand was to stay for 7 days.
        assert_eq!(s.allow().await, ["Volume/uploads set-snapshots"]);
        sleep_ms(30_000).await;
        s.settles(300).await;
        let VolumeWant::Exists { snapshots, .. } = row(&s, "Volume/uploads").want else { panic!() };
        assert_eq!(snapshots.map(|r| (r.every, r.keep)), Some((6 * 3600, 3 * 86_400)));
        // Keeping less loses the older ones, and that needs a person.
        let id = disk(&s, "Volume/uploads").id;
        s.node.state.lock().unwrap().snapshots.insert(id, vec![1000]);
        let (namespace, label) = ("/shop".into(), "Volume/uploads".into());
        s.core().ask(Request::Operate { namespace, label, operation: "snapshot".into() }).await.unwrap();
        s.until(60, "the core knows of both", async || row(&s, "Volume/uploads").snapshots.len() == 2).await;
        s.settles(60).await;
        edit(&mut s.files, SHOP, "keep: 3d", "keep: 1d");
        s.commit().await.unwrap();
        sleep_ms(60_000).await;
        let kept = match row(&s, "Volume/uploads").want {
            VolumeWant::Exists { snapshots, .. } => snapshots.unwrap().keep,
            w => panic!("{w:?}"),
        };
        assert_eq!(kept, 3 * 86_400, "it waits");
        assert_eq!(s.allow().await, ["Volume/uploads set-snapshots"]);
        sleep_ms(30_000).await;
        s.settles(300).await;
        let VolumeWant::Exists { snapshots, .. } = row(&s, "Volume/uploads").want else { panic!() };
        assert_eq!(snapshots.map(|r| r.keep), Some(86_400));
        s.fine();
    });
}
/// Programs of the release before would not know the order and make a disk that is open to all.
#[test]
fn no_keys_before_the_upgrade_is_finished() {
    paused(async {
        let mut m = Machine::new(14);
        m.store = MemoryStore::of_format(1);
        let mut s = Shop::of(m);
        s.commit().await.unwrap();
        s.settles(300).await;
        let id = object(s.core(), "Volume/uploads").id;
        assert_eq!(s.core().db.view().row::<VolumeRow>(id.as_str()).unwrap().key, None);
        assert_eq!(object(s.core(), "Volume/uploads").status.get("encrypted"), Some(&false.into()));
        s.fine();
    });
}

/// An operation that loses something is a loss like any other.
#[test]
fn operations_that_lose_data_need_a_person() {
    paused(async {
        let mut s = Shop::new(11);
        s.commit().await.unwrap();
        s.settles(300).await;
        let operate = async |s: &Shop, label: &str, operation: &str| {
            let (namespace, label, operation) = ("/shop".into(), label.into(), operation.into());
            s.core().ask(Request::Operate { namespace, label, operation }).await
        };
        let f = operate(&s, "Postgres/orders", "zap").await.unwrap_err();
        assert!(
            f.code == "UnknownOperation" && f.text.contains("adopt, new-backup-key, rotate, update"),
            "{f:?}"
        );
        assert_eq!(operate(&s, "Volume/uploads", "destroy").await.unwrap_err().code, "NotNow");

        assert!(
            matches!(operate(&s, "Postgres/orders", "rotate").await, Ok(Reply::Done(t)) if t.contains("begins"))
        );

        // A disk in the trash goes at once, with one permit for exactly that.
        let text = String::from_utf8(s.files[SHOP].clone()).unwrap();
        let out = |d: &&str| !d.contains("name: uploads") && !d.contains("kind: Route");
        let rest: Vec<&str> = text.split("---\n").filter(out).collect();
        s.files.insert(SHOP.into(), rest.join("---\n").into());
        s.commit().await.unwrap();
        // Three deletes are many for this target, so each of them asks, one after the other.
        for _ in 0..3 {
            sleep_ms(60_000).await;
            s.allow().await;
        }
        sleep_ms(60_000).await;
        let disk = |s: &Shop| object(s.core(), "Volume/uploads").status.get("state").cloned();
        assert_eq!(disk(&s), Some("Trashed".into()));
        let Ok(Reply::Done(t)) = operate(&s, "Volume/uploads", "destroy").await else { panic!() };
        assert!(t.contains("kermanich approve op-"));
        // It waits as long as it takes, and nothing has started.
        sleep_ms(2 * 3_600_000).await;
        assert_eq!(disk(&s), Some("Trashed".into()));
        assert_eq!(s.allow().await, ["Volume/uploads destroy"]);
        s.until(60, "the disk goes", async || s.state("Volume/uploads").is_none()).await;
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

/// Cores of the release before do not know these kinds, so they wait for `kermanich upgrade finish`.
#[test]
fn telemetry_waits_for_the_end_of_an_upgrade() {
    paused(async {
        let mut m = Machine::new(1);
        // A store that the release before made.
        m.store = kermanich_store::MemoryStore::default();
        let c = m.run();
        let refused = c.apply(&one("Telemetry"), "t").await.map(|_| ()).unwrap_err();
        assert!(format!("{refused:?}").contains("finish the upgrade first"), "{refused:?}");
        let authority = "acme: {directory: \"https://acme.example.com/directory\", agreeToTerms: true}";
        let zone = "dnsName: example.com, rfc2136: {server: \"192.0.2.53:53\", key: k, secret: Secret/k}";
        for (kind, spec) in [("Authority", authority), ("Zone", zone)] {
            let mut files = one(kind);
            let text = format!("kind: {kind}\nname: x\nspec: {{{spec}}}\n");
            files.insert("t/x.yaml".into(), text.into());
            let refused = c.apply(&files, "t").await.map(|_| ()).unwrap_err();
            assert!(format!("{refused:?}").contains("finish the upgrade first"), "{refused:?}");
        }
        let key = kermanich_store::Key::new("_raft", "format");
        let to = kermanich_store::Write::Put(key, 2u32.to_le_bytes().to_vec());
        m.store.commit(kermanich_store::Batch { writes: vec![to], ..Default::default() }).await.unwrap();
        c.apply(&one("Telemetry"), "t").await.unwrap();
    });
}

/// A folder on a server of somebody else: many copies write at once, on every node that knows how, and a delete
/// asks nobody.
#[test]
fn files_on_a_server() {
    paused(async {
        let mut s = Shop::new(16);
        s.commit().await.unwrap();
        s.settles(300).await;
        let why_not = async |s: &mut Shop| match s.commit().await {
            Err(f) => format!("{f:?}"),
            Ok(_) => format!("{:?}", s.core().status().await),
        };
        let good = s.files.clone();
        let volume = |more: &str| format!("kind: Volume\nname: photos\nspec:\n  mode: shared\n{more}");
        let nfs = |server: &str, path: &str| format!("  nfs: {{server: {server}, path: {path}}}\n");
        let at = "targets/dev/photos.yaml";
        for (text, why) in [
            (volume(""), "needs the server"),
            (volume(&nfs("127.0.0.1", "/srv")), "another server on each machine"),
            (volume(&nfs("nas_1", "/srv")), "neither a host name"),
            (volume(&nfs("nas", "srv")), "not a full path"),
            (volume(&nfs("nas", "/srv/../etc")), "not a full path"),
            (volume(&format!("  size: 1Gi\n{}", nfs("nas", "/srv"))), "the server decides"),
            (
                volume(&format!("  snapshots: {{every: 1h, keep: 1d}}\n{}", nfs("nas", "/srv"))),
                "make them on",
            ),
            ("kind: Volume\nname: photos\nspec: {}\n".into(), "A disk needs it"),
        ] {
            s.files.insert(at.into(), text.clone().into());
            let said = why_not(&mut s).await;
            assert!(said.contains(why), "{text}\n{said}");
        }

        let service = "---\nkind: Service\nname: album\nspec:\n  copies: 3\n  pod:\n    containers:\n      \
                       main: {image: IMAGE, resources: {cpu: 10m, memory: 16Mi}}\n  uses:\n    \
                       - {ref: Volume/photos, at: /photos}\n";
        let shop = String::from_utf8(good[SHOP].clone()).unwrap();
        let image = shop.split("image: ").nth(1).unwrap().split([',', '\n', '}']).next().unwrap();
        let text = format!("{}{}", volume(&nfs("nas", "/srv/photos")), service.replace("IMAGE", image));
        s.files.insert(at.into(), text.into());
        s.commit().await.unwrap();
        s.settles(600).await;
        let v = s.core().db.view();
        let photos = object(s.core(), "Volume/photos");
        assert_eq!(photos.status.get("server"), Some(&"nas:/srv/photos".into()));
        assert!(v.row::<VolumeRow>(photos.id.as_str()).is_none(), "no disk");
        let album = object(s.core(), "Service/album");
        let copies: Vec<_> =
            v.rows::<crate::db::CopyRow>("").into_iter().filter(|c| c.workload == album.id).collect();
        assert_eq!(copies.len(), 3, "all write at once");
        assert!(copies.iter().all(|c| c.volumes.is_empty()), "and are bound to no node");
        let t = v.template(&album.id, &copies[0].version).unwrap();
        assert!(t.needs.contains(&"shared-files".into()) && t.volumes.is_empty());
        let f = &t.shared[0];
        assert_eq!((&*f.server, &*f.from, &*f.path, f.read_only), ("nas", "/srv/photos", "/photos", false));

        // A program with a disk as well. The disk is placed without waiting for the folder, which is nowhere.
        let both = "kind: Volume\nname: own\nspec: {size: 1Gi}\n---\nkind: Service\nname: both\nspec:\n  copies: 1\n  \
                    pod:\n    containers:\n      main: {image: IMAGE, resources: {cpu: 10m, memory: 16Mi}}\n  uses:\n    \
                    - {ref: Volume/photos, at: /photos}\n    - {ref: Volume/own, at: /own}\n";
        s.files.insert("targets/dev/both.yaml".into(), both.replace("IMAGE", image).into());
        s.commit().await.unwrap();
        s.settles(600).await;
        assert_eq!(s.node.ready("Service/both").len(), 1);

        let (namespace, label) = ("/shop".into(), "Volume/photos".into());
        let no = s.core().ask(Request::Operate { namespace, label, operation: "snapshot".into() }).await;
        assert!(format!("{no:?}").contains("not ours"), "{no:?}");

        // Nobody has to allow it, because nothing is lost.
        s.files.remove(at);
        let without = both.replace("IMAGE", image).replace("    - {ref: Volume/photos, at: /photos}\n", "");
        s.files.insert("targets/dev/both.yaml".into(), without.into());
        s.commit().await.unwrap();
        s.until(300, "it goes", async || s.state("Volume/photos").is_none()).await;
    });
}
