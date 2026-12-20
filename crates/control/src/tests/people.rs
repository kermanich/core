//! Who may do what.
use super::*;
use crate::people::{GrantRow, KeyRow, by_key};
use kermanich_proto::{
    client::{Reply, Request},
    cluster::{ClusterRequest, Role},
    look::{Question, Told},
};

const TWO: &str = "kind: Secret\nname: s\nspec: {source: {import: {keys: [k]}}}\n";
fn files(namespace: &str, id: &str) -> Vec<(String, Vec<u8>)> {
    let head = format!("target: {id}\ninstallation: e2e\nnamespace: {namespace}\n");
    vec![("t/target.yaml".into(), head.into()), ("t/all.yaml".into(), TWO.into())]
}

/// The console asks this before it commits with its own credentials.
#[test]
fn one_place_without_the_role_is_enough_for_a_no() {
    paused(async {
        let c = Machine::new(1).run();
        let ask = async |who: &str, places: &[&str]| {
            let namespaces = places.iter().map(|p| p.to_string()).collect();
            let q = Request::Look(Question::MayDeploy { namespaces });
            let (tx, _rx) = mpsc::channel(16);
            let r = c.api.answer(who, q, &tx).await.map_err(|f| f.code);
            r.map(|r| assert!(matches!(r, Reply::Look(Told::Allowed)), "{r:?}"))
        };
        let yes = Ok(());
        let no = Err("NotAllowed".to_owned());
        // Without any role everybody goes on as before.
        assert_eq!(ask("dev (ui)", &["/shop"]).await, yes);
        let mut tx = c.db.tx("root");
        for (person, role) in [("dev", Role::Developer), ("eve", Role::Viewer)] {
            tx.put(GrantRow {
                rev: 0,
                person: person.into(),
                namespace: "/shop".into(),
                role,
                by: "root".into(),
                since: 0,
            });
        }
        c.db.commit(tx).await.unwrap();
        assert_eq!(ask("dev (ui)", &["/shop", "/shop/web"]).await, yes);
        assert_eq!(ask("dev (ui)", &["/shop", "/ops"]).await, no);
        assert_eq!(ask("dev (ui)", &["/"]).await, no);
        assert_eq!(ask("dev (ui)", &[]).await, no, "nothing known is not a yes");
        assert_eq!(ask("eve (ui)", &["/shop"]).await, no);
        assert_eq!(ask("stranger (ui)", &["/shop"]).await, no);
        assert_eq!(ask("kermanich-ui", &["/shop"]).await, no);
    });
}

#[test]
fn a_role_reaches_as_far_as_its_namespace() {
    paused(async {
        let c = Machine::new(1).run();
        let ask = async |who: &str, q: Request| {
            let (tx, _rx) = mpsc::channel(16);
            c.api.answer(who, q, &tx).await
        };
        let apply = |namespace: &str, id: &str| Request::Apply {
            files: files(namespace, id),
            target: "t".into(),
            expect: None,
        };
        let grant = |person: &str, namespace: &str, role| {
            Request::Cluster(ClusterRequest::Grant {
                person: person.into(),
                namespace: namespace.into(),
                role,
            })
        };
        let (shop, other) = ("01k9x3m7q2v8r4t6w0y1z5abcd", "01k9x3m7q2v8r4t6w0y1z5abce");
        // Nobody has a role yet, so everybody goes on as before. Only root ends that.
        ask("ann", apply("/shop", shop)).await.unwrap();
        ask("ann", apply("/shopping", other)).await.unwrap();
        assert_eq!(ask("ann", grant("ann", "/", Role::Owner)).await.unwrap_err().code, "NotAllowed");
        for (p, n, r) in [
            ("ann", "/", Role::Owner),
            ("dev", "/shop", Role::Developer),
            ("ops", "/shop", Role::Operator),
            ("eve", "/shop", Role::Viewer),
        ] {
            ask("root", grant(p, n, r)).await.unwrap();
        }
        let get = |n: &str| Request::Get { namespace: n.into(), label: "Secret/s".into() };
        let set = || Request::SetSecret {
            namespace: "/shop".into(),
            name: "s".into(),
            keys: vec![("k".into(), kermanich_proto::secrets::Hidden::new(b"x".to_vec()))],
        };
        let exec = || Request::Exec {
            namespace: "/shop".into(),
            label: "Secret/s".into(),
            container: None,
            command: vec!["sh".into()],
            input: vec![],
            copy: None,
            terminal: None,
            more: false,
        };
        let remove = || Request::Cluster(ClusterRequest::RemoveNode { name: "n1".into() });
        let confirm = || Request::Cluster(ClusterRequest::Undrain { name: "n1".into() });
        // Person, and what is open to them: look, apply, set a secret, exec, undrain, remove a node.
        let table = [
            ("stranger", [false, false, false, false, false, false]),
            ("kermanich-ui", [true, false, false, false, false, false]),
            ("eve", [true, false, false, false, false, false]),
            ("dev", [true, true, false, false, false, false]),
            ("ops", [true, true, true, false, false, false]),
            ("ann", [true, true, true, true, true, true]),
            ("ann (ui)", [true, true, true, true, true, true]),
            ("root", [true, true, true, true, true, true]),
        ];
        for (who, open) in table {
            let all = [get("/shop"), apply("/shop", shop), set(), exec(), confirm(), remove()];
            for (n, (q, open)) in all.into_iter().zip(open).enumerate() {
                let refused = ask(who, q).await.err().is_some_and(|f| f.code == "NotAllowed");
                assert_eq!(!refused, open, "{who}, request {n}");
            }
        }
        // Not what only begins with the same letters, and nothing above.
        assert_eq!(ask("ops", get("/shopping")).await.unwrap_err().code, "NotAllowed");
        assert_eq!(ask("ops", apply("/shopping", other)).await.unwrap_err().code, "NotAllowed");
        assert_eq!(ask("dev", Request::Status).await.unwrap_err().code, "NotAllowed");
        let seen = async |who: &str| match ask(who, Request::List { kind: None, namespace: None }).await {
            Ok(Reply::Objects { objects, .. }) => {
                objects.iter().map(|l| l.namespace.clone()).collect::<Vec<_>>()
            }
            x => panic!("{x:?}"),
        };
        assert_eq!(seen("eve").await, ["/shop"]);
        assert_eq!(seen("ann").await, ["/shop", "/shopping"]);
        assert!(seen("stranger").await.is_empty());
        // Nobody helps themselves, and what is taken away is gone.
        assert_eq!(ask("ops", grant("ops", "/", Role::Owner)).await.unwrap_err().code, "NotAllowed");
        let take = |p: &str, n: &str| {
            Request::Cluster(ClusterRequest::Ungrant { person: p.into(), namespace: n.into() })
        };
        ask("ann", take("dev", "/shop")).await.unwrap();
        assert_eq!(ask("dev", get("/shop")).await.unwrap_err().code, "NotAllowed");
        // The last grant would open everything again.
        for p in ["ops", "eve"] {
            ask("ann", take(p, "/shop")).await.unwrap();
        }
        assert_eq!(ask("ann", take("ann", "/")).await.unwrap_err().code, "NotAllowed");
        ask("root", take("ann", "/")).await.unwrap();
        ask("stranger", get("/shop")).await.unwrap();
    });
}

/// Files name a target by its ID, and the ID is no secret.
#[test]
fn a_target_stays_with_those_who_may_change_it() {
    paused(async {
        let c = Machine::new(1).run();
        let ask = async |who: &str, q: Request| {
            let (tx, _rx) = mpsc::channel(16);
            c.api.answer(who, q, &tx).await.map_err(|f| f.code)
        };
        let bank = "01k9x3m7q2v8r4t6w0y1z5abcd";
        let apply = |to: &str| Request::Apply { files: files(to, bank), target: "t".into(), expect: None };
        ask("root", apply("/bank")).await.unwrap();
        for (person, namespace) in [("dev", "/shop"), ("both", "/shop"), ("both", "/bank")] {
            let (person, namespace) = (person.into(), namespace.into());
            let g = ClusterRequest::Grant { person, namespace, role: Role::Developer };
            ask("root", Request::Cluster(g)).await.unwrap();
        }
        let get = |n: &str| Request::Get { namespace: n.into(), label: "Secret/s".into() };
        let plan = Request::Plan { files: files("/shop", bank), target: "t".into() };
        assert_eq!(ask("dev", plan).await.unwrap_err(), "NotAllowed");
        assert_eq!(ask("dev", apply("/shop")).await.unwrap_err(), "NotAllowed");
        ask("root", get("/bank")).await.unwrap();
        // Whoever may change both may move it.
        ask("both", apply("/shop")).await.unwrap();
        ask("dev", get("/shop")).await.unwrap();
    });
}

#[test]
fn a_key_is_a_person_from_elsewhere() {
    use kermanich_proto::tls::SecretKey;
    paused(async {
        let c = Machine::new(2).run();
        let ask = async |who: &str, q: ClusterRequest| {
            let (tx, _rx) = mpsc::channel(16);
            match c.api.answer(who, Request::Cluster(q), &tx).await {
                Ok(Reply::Cluster(r)) => Ok(r),
                Ok(r) => panic!("{r:?}"),
                Err(f) => Err(f.code),
            }
        };
        let key = SecretKey::fresh().public();
        let add = |person: &str| ClusterRequest::AddKey { person: person.into(), key };
        assert_eq!(ask("root", add("ann")).await.unwrap_err(), "NoAddress");
        c.links.nodes.set_cores(vec![kermanich_proto::node::CoreAt {
            address: "10.0.0.1:14610".parse().unwrap(),
            key: SecretKey::fresh().public(),
        }]);
        for bad in ["", "ann (key)", "a b", "../x"] {
            assert_eq!(ask("root", add(bad)).await.unwrap_err(), "BadName");
        }
        assert_eq!(by_key(&c.db.view(), &key), None);
        ask("root", add("ann")).await.unwrap();
        assert_eq!(ask("root", add("eve")).await.unwrap_err(), "KeyTaken");
        let ann = by_key(&c.db.view(), &key).unwrap();
        // No roles yet: that opens everything to people here, and nothing to anybody else.
        ask("eve", ClusterRequest::Nodes).await.unwrap();
        assert_eq!(ask(&ann, ClusterRequest::Nodes).await.unwrap_err(), "NotAllowed");
        // Whoever calls a key `root` has not made it root.
        assert_eq!(ask("root (key)", ClusterRequest::Nodes).await.unwrap_err(), "NotAllowed");
        let g = ClusterRequest::Grant { person: "ann".into(), namespace: "/".into(), role: Role::Viewer };
        ask("root", g).await.unwrap();
        ask(&ann, ClusterRequest::Nodes).await.unwrap();
        assert_eq!(ask(&ann, add("eve")).await.unwrap_err(), "NotAllowed");
        // Its use is in the log, once an hour.
        for _ in 0..3 {
            ask(&ann, ClusterRequest::Nodes).await.unwrap();
        }
        let log = || c.db.view().activity(u64::MAX, 100);
        let used = |l: Vec<_>| {
            l.iter()
                .filter(|e: &&kermanich_proto::client::AuditEntry| e.what == "signed in with a key")
                .count()
        };
        assert_eq!(used(log()), 1);
        // An hour later.
        let mut row = c.db.view().row::<KeyRow>(&key.fingerprint()).unwrap();
        row.used -= 3_600_000;
        let mut tx = c.db.tx("test");
        tx.put(row);
        c.db.commit(tx).await.unwrap();
        ask(&ann, ClusterRequest::Nodes).await.unwrap();
        assert_eq!(used(log()), 2);
        // The key for emergencies needs no role, only root makes one, and its use is an alert.
        let last = SecretKey::fresh().public();
        let add = ClusterRequest::AddKey { person: "administrator".into(), key: last };
        let g = ClusterRequest::Grant { person: "eve".into(), namespace: "/".into(), role: Role::Owner };
        ask("root", g).await.unwrap();
        assert_eq!(ask("eve", add.clone()).await.unwrap_err(), "NotAllowed");
        ask("root", add).await.unwrap();
        assert_eq!(ask("administrator", ClusterRequest::Nodes).await.unwrap_err(), "NotAllowed", "a login");
        let alerts = || crate::people::alerts(&c.db.view(), c.db.world.now());
        assert_eq!(alerts(), [""; 0]);
        let admin = by_key(&c.db.view(), &last).unwrap();
        ask(&admin, ClusterRequest::Nodes).await.unwrap();
        assert!(alerts()[0].contains("administrator key was used"), "{:?}", alerts());

        ask("root", ClusterRequest::RemoveKey { fingerprint: key.fingerprint() }).await.unwrap();
        assert_eq!(by_key(&c.db.view(), &key), None);
    });
}
