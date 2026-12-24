//! `from:` of a database across namespaces that come and go.
use super::{contract::one, *};
use crate::{
    db::{OpKind, OpRow},
    past::PastRow,
    world::sleep_ms,
};
use kermanich_model::{Object, PlanLine, State, value::Map};
use kermanich_proto::backup::Adoption;
use kermanich_proto::cluster::{ClusterReply, ClusterRequest};
use kermanich_proto::engine::{
    Child, Found, Manifest, Next, Outcome, Perform, PlanInput, Reading, Step, Subject, TypeInfo,
};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Has a backup, and a key for it that goes only after a question, like the real one.
struct Backed;
impl Engine for Backed {
    fn describe(&self) -> Manifest {
        let t = TypeInfo {
            kind: "Postgres".into(),
            classes: vec!["production".into()],
            longest_call_seconds: 60,
            listing_delay_seconds: 0,
            maturity: None,
        };
        Manifest {
            name: "backed".into(),
            version: "0".into(),
            types: vec![t],
            child_kinds: vec!["Secret".into(), "StatefulService".into()],
            needs_network: false,
            in_cloud: false,
            program: kermanich_proto::version::Program::this(),
        }
    }
    fn check(&self, _: &Object) -> Vec<Fault> {
        vec![]
    }
    fn next(&self, s: &Subject) -> Next {
        let key = Value::map([("key", Value::map([("password", Value::Int(32))]))]);
        let spec = Value::map([
            ("source", Value::map([("generate", Value::map([("keys", key)]))])),
            ("onLoss", "ask".into()),
            ("loses", "all backups".into()),
        ]);
        let mut name = format!("{}-pg-backup-{}", s.object.name, s.object.id.short());
        // As it was once: the same name for every database that is called so.
        if s.object.name == "plain" {
            name = "plain-pg-backup".into();
        }
        let mut folder = Map::from([("number".into(), Value::Int(1)), ("key".into(), name.as_str().into())]);
        // The state may be from before the first backup, although there are some.
        if s.object.name != "early" {
            folder.extend([("first".into(), Value::Int(100)), ("last".into(), Value::Int(200))]);
        }
        // An engine of another release leads for a while, and writes no key.
        if s.object.name == "unread" && OTHER_RELEASE.load(Relaxed) {
            folder.remove("key");
        }
        let folder = Value::Map(folder);
        let key = Child { kind: "Secret".into(), name, spec, shared: false };
        let step = match (&s.object.state, s.children.is_empty()) {
            (State::Wanted, true) if s.object.name == "back" => {
                let name = format!("back-pg-source-{}-1", s.object.id.short());
                let source = Child { name, spec: reissued(), ..key.clone() };
                Step::Children(vec![key, source, server("back")])
            }
            (State::Wanted, true) => Step::Children(vec![key, server(&s.object.name)]),
            (State::Wanted, false) => Step::Settled { recheck_seconds: 5 },
            (_, false) if s.children.iter().any(|c| c.state == State::Wanted) => Step::Children(vec![]),
            _ => Step::Gone,
        };
        let status = Value::map([("backup", Value::map([("from", Value::Int(100))]))]);
        // One that begins with the backups of another has no content yet.
        let made = s.object.spec.get("from").is_none();
        let made = made.then(|| [("system", "42".into()), ("backups", Value::List(vec![folder]))]);
        let engine_state = Value::map(made.into_iter().flatten());
        Next { status, engine_state, ..Next::new(step) }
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

/// Only for the database `unread`.
static OTHER_RELEASE: AtomicBool = AtomicBool::new(true);
fn reissued() -> Value {
    let key = Value::map([("key", Value::map([("password", Value::Int(32))]))]);
    let source = Value::map([("generate", Value::map([("keys", key)]))]);
    Value::map([("source", source), ("onLoss", "reissue".into())])
}
fn server(name: &str) -> Child {
    let image = format!("example.com/pg@sha256:{}", "1".repeat(64));
    let main = Value::map([("image", image.as_str().into())]);
    let pod = Value::map([("containers", Value::map([("main", main)]))]);
    let spec = Value::map([("pod", pod)]);
    Child { kind: "StatefulService".into(), name: format!("{name}-pg"), spec, shared: false }
}

/// `backup.to` opens one port of one server for the programs of this database, and nothing else does.
#[test]
fn backups_find_their_way_out() {
    paused(async {
        let mut m = Machine::new(62);
        m.engines = vec![("postgres", Arc::new(Backed))];
        let c = m.run();
        let to = |host: &str| {
            format!(
                "\n  backup:\n    to: {{endpoint: {host}, port: 7443, bucket: b, login: Secret/key, reader: Secret/key}}"
            )
        };
        let files = |backup: &str, more: &str| {
            let mut all = one("Config");
            let yaml = format!(
                "kind: NetworkPolicy\nname: closed\nspec: {{allow: []}}\n---\nkind: Secret\nname: key\nspec:\n  \
                 source: {{import: {{keys: [key, secret]}}}}\n  access: [{{to: StatefulService/orders-pg}}, \
                 {{to: Job/orders-pg-test}}, {{to: StatefulService/again-pg}}]\n---\nkind: Postgres\nname: \
                 orders\nspec:\n  class: production\n  access: [{{to: Postgres/again, role: restore}}]{backup}\n{more}"
            );
            all.insert("t/x.yaml".into(), yaml.into());
            all
        };
        let ways = || {
            let v = c.db.view();
            let all = crate::network::picture(&v, &[], "home", 0).ways_out.into_iter();
            all.map(|w| format!("{} {} {}", v.object(&w.from).unwrap().label(), w.host, w.port))
                .collect::<Vec<_>>()
        };
        let apply = async |f: &Tree| {
            let p = c.apply(f, "t").await.unwrap();
            sleep_ms(30_000).await;
            p.notes.into_iter().filter(|n| n.contains("connect to")).collect::<Vec<_>>()
        };
        assert!(apply(&files("", "")).await.is_empty());
        assert!(ways().is_empty());
        let notes = apply(&files(&to("Backup.example.com"), "")).await;
        let now =
            "Postgres/orders: its programs may now connect to backup.example.com, port 7443 (`backup.to`)";
        assert_eq!(notes, [now]);
        assert_eq!(ways(), ["StatefulService/orders-pg backup.example.com 7443"]);
        assert!(apply(&files(&to("Backup.example.com"), "")).await.is_empty(), "said once");
        // A restore reads them there as well.
        let again =
            "---\nkind: Postgres\nname: again\nspec: {class: production, from: Postgres/orders@newest}\n";
        let notes = apply(&files(&to("backup.example.com"), again)).await;
        let reads = "Postgres/again: its programs may connect to backup.example.com, port 7443, until the restore is done";
        assert_eq!(notes, [reads]);
        let mut both = ways();
        both.sort();
        let new = "StatefulService/again-pg backup.example.com 7443";
        assert_eq!(both, [new, "StatefulService/orders-pg backup.example.com 7443"]);
        // Another place: the old one closes.
        let notes = apply(&files(&to("192.0.2.7"), again)).await;
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(
            notes[0].contains("no longer connect to backup.example.com") || notes[1].contains("no longer")
        );
        assert!(ways().iter().all(|w| w.ends_with(" 192.0.2.7 7443")), "{:?}", ways());
        apply(&files("", again)).await;
        assert!(ways().is_empty(), "it goes away with `backup.to`");
    });
}

/// Whoever makes a namespace again under an old name gets no backup of the databases that were in it: not while
/// they wait for a signature, not after that, and not with the old ID, which stands in the files.
#[test]
fn a_new_namespace_with_an_old_name_reads_no_database_of_it() {
    paused(async {
        let mut m = Machine::new(61);
        m.engines = vec![("postgres", Arc::new(Backed))];
        let c = m.run();
        let old = "kind: Postgres\nname: orders\nspec:\n  class: production\n  \
                   access:\n    - {to: Postgres/again, role: restore}\n";
        let new =
            "---\nkind: Postgres\nname: again\nspec: {class: production, from: Postgres/orders@newest}\n";
        let files = |id: Option<&Id>, yaml: &str| {
            let mut all = one("Config");
            all.insert("t/x.yaml".into(), "kind: Config\nname: x\nspec: {empty: true}\n".into());
            if let Some(id) = id {
                all.insert("t/team/namespace.yaml".into(), format!("name: team\nid: {id}\n").into());
                all.insert("t/team/all.yaml".into(), yaml.to_owned().into());
            }
            all
        };
        let v = || c.db.view();
        let sign = async || {
            for op in v().rows::<OpRow>("").iter().filter(|o| o.kind == OpKind::Permit { at: None }) {
                c.approve(&op.id).await.unwrap();
            }
            sleep_ms(60_000).await;
        };
        let ids = [Id::fresh(), Id::fresh()];
        c.apply(&files(Some(&ids[0]), old), "t").await.unwrap();
        sleep_ms(60_000).await;
        // The namespace itself may do it, or this test would show nothing.
        let both = format!("{old}{new}");
        c.apply(&files(Some(&ids[0]), &both), "t").await.unwrap();
        sleep_ms(60_000).await;
        let again = v().named(&ids[0], "Postgres/again").unwrap();
        assert_eq!(crate::origin::given(&v(), &again).len(), 1);
        let old = v().named(&ids[0], "Postgres/orders").unwrap();
        let key = format!("Secret/orders-pg-backup-{}", old.id.short());
        let key = v().named(&ids[0], &key).expect("the key of the backups");

        let refused = async |id: &Id, when: &str| {
            let e = c.apply(&files(Some(id), new), "t").await.map(drop).expect_err(when);
            assert!(format!("{e:?}").contains("there is no such database here"), "{when}: {e:?}");
            // Even if such an object were there, its engine would get nothing to see.
            let there = Object { namespace: id.clone(), ..again.clone() };
            assert!(crate::origin::given(&v(), &there).is_empty(), "{when}");
            assert!(v().named(id, &key.label()).is_none(), "{when}");
        };
        c.apply(&files(None, ""), "t").await.unwrap();
        refused(&ids[1], "nobody has signed yet").await;
        sleep_ms(60_000).await;
        assert!(v().object(&key.id).is_some(), "it waits for a person");
        refused(&ids[1], "the old one waits").await;
        for _ in 0..4 {
            sign().await;
        }
        assert!(v().object(&key.id).is_none() && v().namespace(&ids[0]).is_none(), "all of it is gone");
        refused(&ids[1], "it is gone").await;
        refused(&ids[0], "with the old ID").await;
    });
}

/// A deleted database: its key waits for a signature, and as long as it is there a new database may read the backups,
/// with a signature of its own.
#[test]
fn a_deleted_database_comes_back_as_a_new_one() {
    paused(async {
        let mut m = Machine::new(63);
        m.engines = vec![("postgres", Arc::new(Backed))];
        let c = m.run();
        let v = || c.db.view();
        let old = "---\nkind: Postgres\nname: orders\nspec:\n  class: production\n  backup:\n    to: {endpoint: \
                   backup.example.com, port: 7443, bucket: b, login: Secret/key, reader: Secret/key}\n";
        let files = |more: &str| {
            let mut all = one("Config");
            let yaml = format!(
                "kind: NetworkPolicy\nname: closed\nspec: {{allow: []}}\n---\nkind: Secret\nname: key\nspec:\n  \
                 source: {{generate: {{keys: {{key: {{password: 32}}, secret: {{password: 32}}}}}}}}\n  access: [{{to: StatefulService/orders-pg}}, \
                 {{to: Job/orders-pg-test}}, {{to: StatefulService/back-pg}}, {{to: StatefulService/more-pg}}]\n{more}"
            );
            all.insert("t/x.yaml".into(), yaml.into());
            all
        };
        let waits = || -> Vec<OpRow> {
            let mut all = v().rows::<OpRow>("");
            all.retain(|o| o.kind == OpKind::Permit { at: None });
            all
        };
        c.apply(&files(old), "t").await.unwrap();
        sleep_ms(60_000).await;
        let v0 = v();
        let was = v0.of_kind("Postgres").pop().unwrap();
        let key = v0.named(&was.namespace, &format!("Secret/orders-pg-backup-{}", was.id.short())).unwrap();
        assert!(v().rows::<PastRow>("").is_empty(), "it lives");
        c.apply(&files(""), "t").await.unwrap();
        for _ in 0..4 {
            for op in waits().iter().filter(|o| o.object != key.id) {
                c.approve(&op.id).await.unwrap();
            }
            sleep_ms(60_000).await;
        }
        assert!(v().object(&was.id).is_none(), "it is gone");
        let row = v().rows::<PastRow>("").pop().expect("what is needed to bring it back");
        assert_eq!((&row.id, row.system.as_str(), row.first(), row.last()), (&was.id, "42", 100, 200));
        assert_eq!(row.folders[0].key.secret, key.id);
        assert!(
            crate::backup::notes(&v(), 0).join(" ").contains("1 deleted database can still be brought back")
        );
        let asked = waits();
        assert_eq!(asked.len(), 1, "{asked:?}");
        let words = asked[0].loses.join(" ");
        for w in [
            "1970-01-01T00:01:40Z until at least 1970-01-01T00:03:20Z",
            "nobody can ever bring",
            was.id.as_str(),
        ] {
            assert!(words.contains(w), "{w}: {words}");
        }

        // The name is not enough, and tells which ID is.
        let new = |name: &str, from: &str| {
            format!("---\nkind: Postgres\nname: {name}\nspec: {{class: production, from: {from}}}\n")
        };
        let refused = async |from: &str| {
            let e = c.apply(&files(&new("back", from)), "t").await.map(drop).expect_err(from);
            format!("{e:?}")
        };
        let hint = refused("Postgres/orders@newest").await;
        assert!(hint.contains(&format!("from: Postgres/{}@newest", was.id)), "{hint}");
        let label = format!("Postgres/{}", was.id);
        assert!(refused(&label).await.contains("names a deleted database"));
        assert!(refused(&format!("{label}@1970-01-01T00:01:00Z")).await.contains("before the oldest backup"));

        // Nothing is read before somebody signs, and two may have it at once.
        let from = format!("{label}@newest");
        let both = files(&(new("back", &from) + &new("more", &from)));
        c.apply(&both, "t").await.unwrap();
        sleep_ms(60_000).await;
        let named = |l: &str| v().named(&was.namespace, l);
        let (back, more) = (named("Postgres/back").unwrap(), named("Postgres/more").unwrap());
        assert!(crate::origin::given(&v(), &back).is_empty() && named("StatefulService/back-pg").is_none());
        let ops: Vec<OpRow> = waits().into_iter().filter(|o| o.step == crate::past::STEP).collect();
        assert_eq!(ops.len(), 2, "{ops:?}");
        assert!(ops[0].loses.join(" ").contains("/Postgres/orders ("), "{:?}", ops[0].loses);
        let mine = ops.iter().find(|o| o.object == back.id).unwrap();
        c.approve(&mine.id).await.unwrap();
        sleep_ms(60_000).await;
        assert_eq!(crate::origin::given(&v(), &back).len(), 1);
        assert!(crate::origin::given(&v(), &more).is_empty(), "nobody has signed for that one");
        let source =
            named(&format!("Secret/back-pg-source-{}-1", back.id.short())).expect("it leads to the key");
        assert_eq!(crate::courier::reference(&source).unwrap(), row.folders[0].key);
        let ways = crate::network::picture(&v(), &[], "home", 0).ways_out;
        let out: Vec<_> = ways.iter().map(|w| (v().object(&w.from).unwrap().label(), w.port)).collect();
        assert_eq!(out, [("StatefulService/back-pg".to_owned(), 7443)]);

        // While somebody reads with it, not even a signature takes the key.
        for op in waits().iter().filter(|o| o.object == key.id) {
            c.approve(&op.id).await.unwrap();
        }
        sleep_ms(120_000).await;
        assert!(v().object(&key.id).is_some() && v().rows::<PastRow>("").len() == 1);

        // The new ones go again. The key of the old one is still there, and goes with a signature of its own.
        c.apply(&files(""), "t").await.unwrap();
        for _ in 0..6 {
            for op in waits() {
                c.approve(&op.id).await.unwrap();
            }
            sleep_ms(60_000).await;
        }
        assert!(v().object(&key.id).is_none() && v().rows::<PastRow>("").is_empty());
        let log = v().audit();
        let last = log.iter().find(|a| a.what.contains("never be brought back")).expect("what is left of it");
        let detail = format!("{:?}", last.detail);
        assert!(detail.contains(was.id.as_str()) && detail.contains("/Postgres/orders"), "{detail}");
        assert!(refused(&from).await.contains("there is no such database here"));
    });
}

/// The namespace was made again under its old name while the key still waits. The name opens nothing: an owner of the
/// installation says that it is the same one, and only then the ID may stand in `from`, with a signature as always.
#[test]
fn a_database_of_an_earlier_namespace_is_given_by_an_owner() {
    paused(async {
        let mut m = Machine::new(64);
        m.engines = vec![("postgres", Arc::new(Backed))];
        let c = m.run();
        let v = || c.db.view();
        let login = "kind: Secret\nname: key\nspec:\n  source: {generate: {keys: {key: {password: 32}, secret: \
                     {password: 32}}}}\n  access: [{to: StatefulService/orders-pg}, {to: Job/orders-pg-test}, \
                     {to: StatefulService/back-pg}]\n";
        let old = "---\nkind: Postgres\nname: orders\nspec:\n  class: production\n  backup:\n    to: {endpoint: \
                   backup.example.com, port: 7443, bucket: b, login: Secret/key, reader: Secret/key}\n";
        let files = |id: Option<&Id>, more: &str| {
            let mut all = one("Config");
            all.insert("t/x.yaml".into(), "kind: Config\nname: x\nspec: {empty: true}\n".into());
            if let Some(id) = id {
                all.insert("t/team/namespace.yaml".into(), format!("name: team\nid: {id}\n").into());
                all.insert("t/team/all.yaml".into(), format!("{login}{more}").into());
            }
            all
        };
        let sign = async |but: &str| {
            for op in v().rows::<OpRow>("").iter().filter(|o| o.kind == OpKind::Permit { at: None }) {
                if but.is_empty() || !op.label.contains(but) {
                    c.approve(&op.id).await.unwrap();
                }
            }
            sleep_ms(60_000).await;
        };
        let ids = [Id::fresh(), Id::fresh()];
        c.apply(&files(Some(&ids[0]), old), "t").await.unwrap();
        sleep_ms(60_000).await;
        let was = v().named(&ids[0], "Postgres/orders").unwrap();
        c.apply(&files(None, ""), "t").await.unwrap();
        for _ in 0..4 {
            sleep_ms(60_000).await;
            sign("-pg-backup-").await;
        }
        assert!(v().object(&was.id).is_none() && v().rows::<PastRow>("").len() == 1);
        c.apply(&files(Some(&ids[1]), ""), "t").await.unwrap();
        sleep_ms(60_000).await;
        let from = format!(
            "---\nkind: Postgres\nname: back\nspec: {{class: production, from: Postgres/{}@newest}}\n",
            was.id
        );
        let try_it = async || c.apply(&files(Some(&ids[1]), &from), "t").await.map(drop);
        let e = format!("{:?}", try_it().await.unwrap_err());
        assert!(e.contains("there is no such database here") && !e.contains("until at least"), "{e}");
        let adopt = async |who: &str, seen: Option<Adoption>| {
            let path = v().path(&ids[1]);
            let q = ClusterRequest::AdoptBackups {
                namespace: path,
                old: None,
                reason: "it is ours".into(),
                seen,
            };
            let (tx, _rx) = mpsc::channel(100);
            match c.api.answer(who, Request::Cluster(q), &tx).await? {
                Reply::Cluster(ClusterReply::Adoption(a)) => Ok::<_, Fault>(*a),
                x => panic!("{x:?}"),
            }
        };
        assert!(adopt("somebody (key)", None).await.is_err(), "only an owner of the installation");
        let a = adopt("root", None).await.unwrap();
        assert_eq!((&a.old, &a.new, a.backups, a.volumes.len()), (&ids[0], &ids[1], 0, 0));
        assert!(a.databases.len() == 1 && a.databases[0].contains(was.id.as_str()), "{a:?}");
        assert!(try_it().await.is_err(), "to look at it gives nothing");
        assert_eq!(adopt("root", Some(a.clone())).await.unwrap(), a);
        try_it().await.unwrap();
        sleep_ms(60_000).await;
        let back = v().named(&ids[1], "Postgres/back").unwrap();
        assert!(crate::origin::given(&v(), &back).is_empty(), "it still needs a signature");
        sign("-pg-backup-").await;
        assert_eq!(crate::origin::given(&v(), &back).len(), 1);
        assert_eq!(adopt("root", None).await.unwrap_err().code, "NotFound", "there is nothing else to give");
    });
}

/// An engine that gives the key the same name for the next database of this name gets a refusal. Otherwise the new database
/// takes the key of the deleted one, and a signature for that one destroys both.
#[test]
fn the_key_of_a_deleted_database_never_becomes_the_one_of_the_next() {
    paused(async {
        let mut m = Machine::new(65);
        m.engines = vec![("postgres", Arc::new(Backed))];
        let c = m.run();
        let v = || c.db.view();
        let files = |more: &str| {
            let mut all = one("Config");
            let login = "kind: Secret\nname: key\nspec:\n  source: {generate: {keys: {key: {password: 32}, secret: \
                         {password: 32}}}}\n  access: [{to: StatefulService/plain-pg}, {to: Job/plain-pg-test}]\n";
            all.insert("t/x.yaml".into(), format!("{login}{more}").into());
            all
        };
        let plain = "---\nkind: Postgres\nname: plain\nspec:\n  class: production\n  backup:\n    to: {endpoint: \
                     backup.example.com, port: 7443, bucket: b, login: Secret/key, reader: Secret/key}\n";
        c.apply(&files(plain), "t").await.unwrap();
        sleep_ms(60_000).await;
        let was = v().of_kind("Postgres").pop().unwrap();
        let key = v().named(&was.namespace, "Secret/plain-pg-backup").unwrap();
        c.apply(&files(""), "t").await.unwrap();
        for _ in 0..4 {
            for op in v().rows::<OpRow>("").iter().filter(|o| o.kind == OpKind::Permit { at: None }) {
                if op.object != key.id {
                    c.approve(&op.id).await.unwrap();
                }
            }
            sleep_ms(60_000).await;
        }
        assert!(v().object(&was.id).is_none() && v().rows::<PastRow>("").len() == 1);
        c.apply(&files(plain), "t").await.unwrap();
        sleep_ms(120_000).await;
        let new = v().named(&was.namespace, "Postgres/plain").unwrap();
        assert_ne!(new.id, was.id);
        let now = v().object(&key.id).unwrap();
        assert!(v().owners(&now).is_empty() && now.state == State::Retiring, "{now:?}");
        assert_eq!(new.condition("Ready").unwrap().reason, "NameTaken", "{:?}", new.conditions);
        assert_eq!(v().rows::<PastRow>("")[0].folders[0].key.secret, key.id);
    });
}

/// Our image of PostgreSQL exists for amd64 only. The plan says it before anything is made, and leaves alone what is there.
#[test]
fn a_new_database_needs_a_machine_that_can_run_it() {
    paused(async {
        let mut m = Machine::new(66);
        m.engines = vec![("postgres", Arc::new(Backed))];
        let hello = node::FakeNode::numbered(&m, 1, None).0.hello().clone();
        let c = m.run();
        let files = |names: &[&str]| {
            let mut all = one("Config");
            let one = |n: &&str| format!("---\nkind: Postgres\nname: {n}\nspec: {{class: production}}\n");
            let yaml: String = names.iter().map(one).collect();
            all.insert(
                "t/x.yaml".into(),
                format!("kind: Config\nname: x\nspec: {{empty: true}}\n{yaml}").into(),
            );
            all
        };
        let joins = async |n: u32, platform: &str| {
            let (node, address) =
                (Id::from_parts(7, n.into()), std::net::Ipv4Addr::from(0x6440_0101 + (n << 8)));
            let (name, platform) = (format!("n{n}"), platform.to_owned());
            let hello = kermanich_proto::node::Hello {
                node,
                address,
                name,
                platform,
                tunnel_key: format!("{n:0>43}="),
                ..hello.clone()
            };
            let mut tx = c.db.tx("test");
            crate::nodes::admit(&c.db.view(), &mut tx, &hello, None).unwrap();
            tx.put(crate::db::NodeRow { rev: 0, hello, booted: 0 });
            c.db.commit(tx).await.unwrap();
        };
        let refused = async |names: &[&str]| match c.apply(&files(names), "t").await {
            Ok(_) => String::new(),
            Err(e) => format!("{e:?}"),
        };
        assert_eq!(refused(&["orders"]).await, "", "no machine has joined yet, so nobody knows");
        joins(1, "linux/arm64").await;
        joins(2, "").await;
        let why = refused(&["orders", "more"]).await;
        assert!(
            why.contains("processor amd64") && why.contains("n1 has arm64, n2 has one that is not known"),
            "{why}"
        );
        let here = |n: &str| c.db.view().of_kind("Postgres").iter().any(|o| o.name == n);
        assert!(here("orders") && !here("more"), "nothing was made");
        assert_eq!(refused(&["orders"]).await, "", "one that is there is left alone");
        joins(3, "linux/amd64").await;
        assert_eq!(refused(&["orders", "more"]).await, "");
    });
}

/// The control plane came back in a state from between "key made" and "first backup", and the database is deleted before
/// anybody has looked at its place. "No backup is known" is no knowledge: the key waits for a signature, and says so.
#[test]
fn a_key_whose_backups_nobody_has_noted_is_kept_as_well() {
    paused(async {
        let mut m = Machine::new(67);
        m.engines = vec![("postgres", Arc::new(Backed))];
        let c = m.run();
        let v = || c.db.view();
        let files = |more: &str| {
            let mut all = one("Config");
            let login = "kind: Secret\nname: key\nspec:\n  source: {generate: {keys: {key: {password: 32}, secret: \
                         {password: 32}}}}\n  access: [{to: StatefulService/early-pg}, {to: Job/early-pg-test}, \
                         {to: StatefulService/back-pg}]\n";
            all.insert("t/x.yaml".into(), format!("{login}{more}").into());
            all
        };
        let early = |bucket: &str| {
            format!(
                "---\nkind: Postgres\nname: early\nspec:\n  class: production\n  backup:\n    to: {{endpoint: \
                 backup.example.com, port: 7443, bucket: {bucket}, login: Secret/key, reader: Secret/key}}\n"
            )
        };
        let waits = || -> Vec<OpRow> {
            let mut all = v().rows::<OpRow>("");
            all.retain(|o| o.kind == OpKind::Permit { at: None });
            all
        };
        c.apply(&files(&early("b")), "t").await.unwrap();
        sleep_ms(60_000).await;
        let was = v().of_kind("Postgres").pop().unwrap();
        let key = format!("Secret/early-pg-backup-{}", was.id.short());
        let key = v().named(&was.namespace, &key).unwrap();
        // Another place. What lies in the first one is encrypted with the same key.
        c.apply(&files(&early("other")), "t").await.unwrap();
        sleep_ms(60_000).await;
        c.apply(&files(""), "t").await.unwrap();
        for _ in 0..4 {
            for op in waits().iter().filter(|o| o.object != key.id) {
                c.approve(&op.id).await.unwrap();
            }
            sleep_ms(60_000).await;
        }
        assert!(v().object(&was.id).is_none(), "it is gone");
        assert!(v().object(&key.id).is_some(), "its key is not");
        let row = v().rows::<PastRow>("").pop().expect("it can be brought back");
        assert!(row.folders[0].unknown && row.folders[0].key.secret == key.id);
        let notes = crate::backup::notes(&v(), 0).join(" ");
        assert!(notes.contains("moments that nobody has noted"), "{notes}");
        let words = waits().pop().expect("the key waits for a person").loses.join(" ");
        for w in
            ["nobody has noted the moments, and there may be none", "every place", "nobody can ever bring"]
        {
            assert!(words.contains(w), "{w}: {words}");
        }
        // Any moment may be asked for. Whether it is there, the restore finds out in the folder itself.
        for at in ["newest", "2020-01-01T00:00:00Z"] {
            let from = format!(
                "---\nkind: Postgres\nname: back\nspec: {{class: production, from: Postgres/{}@{at}}}\n",
                was.id
            );
            c.apply(&files(&from), "t").await.unwrap();
        }
        let past = crate::past::object(&row, &was);
        let folders = past.engine_state.get("backups").and_then(Value::as_list).unwrap().to_vec();
        assert_eq!(folders[0].get("first"), Some(&Value::Int(0)));
    });
}

/// What the core cannot read in the list of folders is no folder that does not exist. The deleted database stays until
/// somebody understands it: without its record nobody could bring it back.
#[test]
fn a_database_whose_folders_cannot_be_read_does_not_vanish() {
    paused(async {
        let mut m = Machine::new(68);
        m.engines = vec![("postgres", Arc::new(Backed))];
        let c = m.run();
        let v = || c.db.view();
        let files = |more: &str| {
            let mut all = one("Config");
            let login = "kind: Secret\nname: key\nspec:\n  source: {generate: {keys: {key: {password: 32}, secret: \
                         {password: 32}}}}\n  access: [{to: StatefulService/unread-pg}, {to: Job/unread-pg-test}]\n";
            all.insert("t/x.yaml".into(), format!("{login}{more}").into());
            all
        };
        let unread = "---\nkind: Postgres\nname: unread\nspec:\n  class: production\n  backup:\n    to: {endpoint: \
                      backup.example.com, port: 7443, bucket: b, login: Secret/key, reader: Secret/key}\n";
        c.apply(&files(unread), "t").await.unwrap();
        sleep_ms(60_000).await;
        let was = v().of_kind("Postgres").pop().unwrap();
        c.apply(&files(""), "t").await.unwrap();
        let sign_all_but_the_key = async || {
            for _ in 0..4 {
                let mut all = v().rows::<OpRow>("");
                all.retain(|o| o.kind == OpKind::Permit { at: None } && !o.label.contains("-pg-backup"));
                for op in all {
                    c.approve(&op.id).await.unwrap();
                }
                sleep_ms(60_000).await;
            }
        };
        sign_all_but_the_key().await;
        let still = v().object(&was.id).expect("it stays");
        let ready = still.condition("Ready").unwrap();
        assert_eq!(ready.reason, "NotUnderstood");
        assert!(ready.text.contains("entry 1 in the list of the folders"), "{}", ready.text);
        assert!(v().rows::<PastRow>("").is_empty());

        OTHER_RELEASE.store(false, Relaxed);
        sleep_ms(20 * 60_000).await;
        sign_all_but_the_key().await;
        assert!(v().object(&was.id).is_none(), "now it goes");
        assert_eq!(v().rows::<PastRow>("").pop().expect("it can be brought back").id, was.id);
    });
}
