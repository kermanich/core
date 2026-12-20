//! Who may do what.
use super::*;
use kermanich_proto::{
    client::Request,
    cluster::{ClusterRequest, Role},
};

const TWO: &str = "kind: Secret\nname: s\nspec: {source: {import: {keys: [k]}}}\n";
fn files(namespace: &str, id: &str) -> Vec<(String, Vec<u8>)> {
    let head = format!("target: {id}\ninstallation: e2e\nnamespace: {namespace}\n");
    vec![("t/target.yaml".into(), head.into()), ("t/all.yaml".into(), TWO.into())]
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
