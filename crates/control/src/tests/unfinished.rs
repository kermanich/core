//! An upgrade that nobody has finished yet: programs from before can come back and have to read everything.
use super::{contract::one, node::FakeNode, *};
use crate::world::sleep_ms;
use crate::{
    db::{NodeRow, WriteError},
    engines::Engines,
    nodes,
    people::GrantRow,
    words::{FINISH, behind, specs},
};
use kermanich_model::{Object, PlanLine};
use kermanich_proto::{
    cluster::{ClusterReply, ClusterRequest, Role},
    engine::{Child, Found, Manifest, Next, Outcome, Perform, PlanInput, Reading, Step, Subject, TypeInfo},
    version::{FORMAT, Program},
};
use kermanich_store::{Batch, Key, Store, Write};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Programs that read formats up to 2 have written this store, and what these tests order came with 3.
fn before() -> Machine {
    at(2)
}
fn at(format: u32) -> Machine {
    let mut m = Machine::new(1);
    m.store = MemoryStore::of_format(format);
    m
}
fn grant(role: Role) -> Request {
    Request::Cluster(ClusterRequest::Grant { person: "ann".into(), namespace: "/shop".into(), role })
}

async fn root(c: &Core, q: Request) -> Result<Reply, Fault> {
    let (tx, _rx) = mpsc::channel(16);
    c.api.answer("root", q, &tx).await
}

/// Kind, spec, and the word that a person hears of.
fn came_with_3() -> Vec<(&'static str, String, &'static str)> {
    let bucket = "backup: {to: {endpoint: s3.example.com, bucket: b, login: Secret/l, reader: Secret/r}}";
    let image = "{image: \"example.com/a@sha256:{}\", resources: {cpu: 100m, memory: 64Mi}}";
    let image = image.replace("{}", &"a".repeat(64));
    vec![
        ("Postgres", "{class: production}".to_owned(), "`class`"),
        ("Postgres", format!("{{{bucket}}}"), "`backup`"),
        ("Postgres", "{access: [{to: Postgres/y, role: restore}]}".into(), "`access.0.role`"),
        ("Volume", "{size: 1Gi, backup: {every: 1h, keep: 1d}}".into(), "`backup`"),
        ("Volume", "{size: 1Gi, from: \"Volume/a@backup/2026-12-21T10:00:00Z\"}".into(), "`from`"),
        ("TestPool", "{capture: a}".into(), "TestPool/x"),
        (
            "Domain",
            "{dnsName: a.example.com, visibility: public, to: Entry/y, \
                 certificate: {from: acme, agreeToTerms: true}}"
                .into(),
            "`certificate`",
        ),
        (
            "Authority",
            "{acme: {directory: \"https://acme.example.com/d\", agreeToTerms: true}}".into(),
            "Authority/x",
        ),
        (
            "Service",
            format!("{{pod: {{containers: {{main: {image}}}, processors: [amd64]}}}}"),
            "`pod.processors`",
        ),
    ]
}
#[test]
fn new_kinds_and_fields_wait_for_its_end() {
    paused(async {
        let c = before().run();
        for (kind, spec, path) in came_with_3() {
            let mut t = one(kind);
            t.insert("t/x.yaml".into(), format!("kind: {kind}\nname: x\nspec: {spec}\n").into());
            let r = format!("{:?}", c.apply(&t, "t").await.map(|_| ()));
            assert!(r.contains(FINISH) && r.contains(path), "{kind} {spec}: {r}");
        }
        // What the programs from before know goes on.
        let mut t = one("Volume");
        t.insert("t/x.yaml".into(), "kind: Volume\nname: x\nspec: {size: 1Gi}\n".into());
        c.apply(&t, "t").await.unwrap();
    });
}
/// An installation has finished the upgrade to format 3 and uses what came with it. While the end of the next upgrade is
/// awaited nothing of that is taken away.
#[test]
fn what_came_with_format_3_does_not_wait_for_the_next_one() {
    paused(async {
        let m = at(3);
        let c = m.run();
        for (kind, spec, _) in came_with_3() {
            let mut t = one(kind);
            t.insert("t/x.yaml".into(), format!("kind: {kind}\nname: x\nspec: {spec}\n").into());
            // What these name is not there, so there are other faults.
            let r = format!("{:?}", c.apply(&t, "t").await.map(|_| ()));
            assert!(!r.contains(FINISH), "{kind} {spec}: {r}");
        }
        root(&c, grant(Role::Tester)).await.unwrap();
        let v = c.db.view();
        crate::words::ready(&v, 3, "captures").unwrap();
        // This one belongs to a format that is still to come.
        assert_eq!(crate::words::ready(&v, FORMAT + 1, "x").is_ok(), FORMAT == 3);
        // An operation, and a word that only an engine writes.
        for (kind, name) in [("Postgres", "new-backup-key"), ("Postgres", "rotate")] {
            assert!(!crate::words::operation(&v, kind, name), "{name}");
        }
    });
}
/// No way around the plan either.
#[test]
fn orders_with_new_words_wait_too() {
    paused(async {
        let m = before();
        let c = m.run();
        root(&c, grant(Role::Developer)).await.unwrap();
        let f = root(&c, grant(Role::Tester)).await.map(|_| ()).unwrap_err();
        assert!(f.code == "UpgradeNotFinished" && f.fix.contains("upgrade finish"), "{f:?}");
        let Ok(Reply::Cluster(ClusterReply::Grants(l))) =
            root(&c, Request::Cluster(ClusterRequest::Grants)).await
        else {
            panic!()
        };
        assert!(l.iter().all(|g| g.role != Role::Tester), "{l:?}");
    });
}
/// Whoever writes a word and forgets the question writes nothing, and `status` says why.
#[test]
fn a_forgotten_question_ends_at_the_store() {
    paused(async {
        let m = before();
        let c = m.run();
        let write = async |role| {
            let mut tx = c.db.tx("test");
            tx.put(GrantRow {
                rev: 0,
                person: "ann".into(),
                namespace: "/".into(),
                role,
                by: "x".into(),
                since: 1,
            });
            c.db.commit(tx).await
        };
        let e = write(Role::Tester).await.unwrap_err();
        assert_eq!(e, WriteError::TooNew("Role::Tester".into()));
        assert!(c.db.view().rows::<GrantRow>("").is_empty());
        let Reply::Status(v) = c.ask(Request::Status).await.unwrap() else { panic!() };
        let said = format!("{:?}", v.get("notes"));
        assert!(said.contains("Role::Tester") && said.contains("kermanich upgrade finish"), "{said}");
        write(Role::Developer).await.unwrap();
    });
}
/// The list of the published definitions is not empty, and each word needs the format that it came with.
#[test]
fn the_lists_are_of_the_published_state() {
    let has = |w: &str| specs().all().any(|(x, _)| x == format!("spec {w}"));
    assert!(has("Postgres") && has("Volume.size") && has("Postgres!rotate"));
    for w in ["TestPool", "Volume.backup", "Postgres!new-backup-key"] {
        assert_eq!(specs().needs("spec", w), 3, "{w}");
    }
}
/// Both programs say 0.2.0 here, so only the format that they read counts. A machine that has not ended its greeting, or
/// is away, is named too.
#[test]
fn whoever_has_not_said_what_it_reads_is_named() {
    paused(async {
        let m = before();
        let c = m.run();
        let hello = FakeNode::numbered(&m, 1, None).0.hello().clone();
        let mut tx = c.db.tx("test");
        for (i, format) in [Some(FORMAT), Some(2), None].into_iter().enumerate() {
            let i = i as u8 + 1;
            let mut h = hello.clone();
            (h.node, h.name) = (Id::from_parts(START, u128::from(i)), format!("n{i}"));
            h.address = [100, 64, i, 1].into();
            h.program = Program { format: format.unwrap_or(FORMAT), ..Program::this() };
            nodes::admit(&c.db.view(), &mut tx, &h, None).unwrap();
            if format.is_some() {
                tx.put(NodeRow { rev: 0, hello: h, booted: 0 });
            }
        }
        c.db.commit(tx).await.unwrap();
        let no = behind(&c.db.view(), &Engines::default()).await;
        assert_eq!(no.len(), 2, "{no:?}");
        assert!(no[0].contains("the agent of n2 reads formats up to 2"), "{no:?}");
        assert!(no[1].contains("the agent of n3 has not said yet"), "{no:?}");
    });
}

/// Makes a server as `postgres/src/names.rs` does: the published engine without `processors`, ours with it. Whether the
/// core has left the hint out makes no difference to it.
struct Server(Arc<AtomicBool>);
impl Engine for Server {
    fn describe(&self) -> Manifest {
        let t = TypeInfo {
            kind: "Postgres".into(),
            classes: vec!["single".into(), "production".into()],
            longest_call_seconds: 60,
            listing_delay_seconds: 0,
            maturity: None,
        };
        Manifest {
            name: "server".into(),
            version: "0".into(),
            types: vec![t],
            child_kinds: vec!["StatefulService".into()],
            needs_network: false,
            in_cloud: false,
            program: Program::this(),
        }
    }
    fn check(&self, _: &Object) -> Vec<Fault> {
        vec![]
    }
    fn next(&self, s: &Subject) -> Next {
        let image = format!("example.com/pg@sha256:{}", "b".repeat(64));
        let mut pod =
            vec![("containers", Value::map([("main", Value::map([("image", image.as_str().into())]))]))];
        if self.0.load(Relaxed) {
            pod.push(("processors", Value::List(vec!["amd64".into()])));
        }
        let spec = Value::map([("pod", Value::map(pod))]);
        let child = Child {
            kind: "StatefulService".into(),
            name: format!("{}-pg", s.object.name),
            spec: spec.clone(),
            shared: false,
        };
        // Names its part again and again, so the core decides each time.
        let there =
            s.children.first().is_some_and(|c| !(s.now / 1000).is_multiple_of(3) && c.name == child.name);
        Next::new(if there { Step::Settled { recheck_seconds: 5 } } else { Step::Children(vec![child]) })
    }
    fn read<'a>(&'a self, _: &'a Subject) -> BoxFuture<'a, Reading> {
        Box::pin(async { Reading::NotFound })
    }
    fn plan<'a>(&'a self, _: &'a PlanInput) -> BoxFuture<'a, Result<Vec<PlanLine>, Fault>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn perform<'a>(&'a self, _: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async { Outcome::Done { handle: None, reading: None } })
    }
    fn find<'a>(&'a self, _: &'a Perform) -> BoxFuture<'a, Result<Vec<Found>, Fault>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn list<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<Vec<Found>, Fault>> {
        Box::pin(async { Ok(vec![]) })
    }
}

/// What the new engine asks for on top must not reach a pod that is there: the programs from before would not read it, and
/// the only copy would start again.
#[test]
fn a_database_that_runs_keeps_its_pod() {
    paused(async {
        let new = Arc::new(AtomicBool::new(false));
        let mut m = before();
        m.engines = vec![("postgres", Arc::new(Server(new.clone())))];
        let c = m.run();
        let mut t = one("Config");
        t.remove("t/x.yaml");
        let set = |name: &str| {
            let v = c.db.view();
            let o =
                v.of_kind("StatefulService").into_iter().find(|o| o.name == format!("{name}-pg")).unwrap();
            let why = v.of_kind("Postgres").into_iter().find(|o| o.name == name).unwrap();
            let why = why.condition("Ready").map(|r| r.reason.clone()).unwrap();
            assert_ne!(why, "UpgradeNotFinished", "{name}");
            (o.spec_version, o.spec.get("pod.processors").is_some())
        };
        let mut make = |name: &str| {
            t.insert(
                format!("t/{name}.yaml"),
                format!("kind: Postgres\nname: {name}\nspec: {}\n", "{}").into(),
            );
            t.clone()
        };
        c.apply(&make("old"), "t").await.unwrap();
        sleep_ms(120_000).await;
        let old = set("old");
        assert!(!old.1);
        new.store(true, Relaxed);
        c.apply(&make("between"), "t").await.unwrap();
        sleep_ms(600_000).await;
        let between = set("between");
        assert_eq!((set("old"), between.1), (old, false));
        // `kermanich upgrade finish`.
        m.store.raise(FORMAT);
        c.apply(&make("later"), "t").await.unwrap();
        sleep_ms(600_000).await;
        assert_eq!((set("old"), set("between"), set("later").1), (old, between, true));
    });
}

/// It counts as new only if that was read for certain. A part that cannot be read, or whose name is there without it, is
/// never made anew, whatever the format is.
#[test]
fn a_part_that_cannot_be_read_stays_as_it_is() {
    for (format, damaged) in [(2, true), (2, false), (3, true), (3, false)] {
        paused(async {
            let new = Arc::new(AtomicBool::new(false));
            let mut m = before();
            m.engines = vec![("postgres", Arc::new(Server(new.clone())))];
            let c = m.run();
            let mut t = one("Config");
            t.insert("t/x.yaml".into(), "kind: Postgres\nname: old\nspec: {}\n".into());
            c.apply(&t, "t").await.unwrap();
            sleep_ms(120_000).await;
            let id = c.db.view().of_kind("StatefulService").remove(0).id;
            let key = Key::new("objects", id.as_str());
            let mut b = Batch::default();
            b.writes.push(match damaged {
                true => Write::Put(key, b"no row".to_vec()),
                false => Write::Delete(key),
            });
            m.store.raise(format);
            new.store(true, Relaxed);
            m.store.commit(b).await.unwrap();
            let all = || -> Vec<(String, bool)> {
                let all = m.store.snapshot().scan("objects", "", None, 100);
                all.into_iter().map(|(k, e)| (k, &e.value[..] == b"no row")).collect()
            };
            let was = all();
            sleep_ms(600_000).await;
            assert_eq!(all(), was, "{format} {damaged}");
        });
    }
}
#[test]
fn the_hint_comes_with_a_new_version_and_never_alone() {
    let d = kermanich_types::get("StatefulService").unwrap();
    let spec = |image: &str, hint: bool| {
        let main = Value::map([("image", Value::text(format!("example.com/a@sha256:{}", image.repeat(64))))]);
        let mut pod = vec![("containers", Value::map([("main", main)]))];
        pod.extend(hint.then(|| ("processors", Value::List(vec!["amd64".into()]))));
        d.check(&Value::map([("pod", Value::map(pod))])).unwrap()
    };
    let id = || Id::from_parts(START, 1);
    // The format, the part that is there, the image that is wanted now, and whether the hint is in it.
    for (format, old, image, want) in [
        // A record of the format that is missing or cannot be read counts as 1.
        (1, None, "a", false),
        (2, None, "a", false),
        (2, Some(false), "a", false),
        (2, Some(false), "b", false),
        (3, None, "a", true),
        (3, Some(false), "a", false),
        (3, Some(false), "b", true),
        (3, Some(true), "a", true),
        (2, Some(true), "a", true),
    ] {
        let old = old.map(|h| crate::db::new_object(id(), "StatefulService", id(), "x", spec("a", h), 0));
        let mut now = spec(image, true);
        crate::words::without_hint(d, format, old.as_ref(), &mut now);
        assert_eq!(now, spec(image, want), "{format} {old:?} {image}");
    }
    assert_eq!(MemoryStore::default().snapshot().get("_raft", "format").map(|_| ()), None);
    assert_eq!(crate::db::View::of(MemoryStore::default().snapshot()).format(), 1);
}
