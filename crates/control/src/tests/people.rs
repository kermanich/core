//! Who may do what.
use super::*;
use crate::{
    db::OpRow,
    people::{GrantRow, KeyRow, by_key},
    signin::PersonRow,
    world::sleep_ms,
};
use kermanich_proto::{
    client::{Reply, Request},
    cluster::{ClusterReply, ClusterRequest, Role, Share, ShareOf},
    look::{Question, Told},
    signin::{PeopleView, PersonChange},
    tls::PublicKey,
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
        let connect = || Request::Connect {
            namespace: "/shop".into(),
            label: "Secret/s".into(),
            port: None,
            copy: None,
            look: true,
        };
        let remove = || Request::Cluster(ClusterRequest::RemoveNode { name: "n1".into() });
        let confirm = || Request::Cluster(ClusterRequest::Undrain { name: "n1".into() });
        // Person, and what is open to them: look, apply, set a secret, connect, exec, undrain, remove a node.
        let table = [
            ("stranger", [false, false, false, false, false, false, false]),
            ("kermanich-ui", [true, false, false, false, false, false, false]),
            ("eve", [true, false, false, false, false, false, false]),
            ("dev", [true, true, false, false, false, false, false]),
            ("ops", [true, true, true, true, false, false, false]),
            ("ann", [true, true, true, true, true, true, true]),
            ("ann (ui)", [true, true, true, true, true, true, true]),
            ("root", [true, true, true, true, true, true, true]),
        ];
        for (who, open) in table {
            let all = [get("/shop"), apply("/shop", shop), set(), connect(), exec(), confirm(), remove()];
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
        assert_eq!(by_key(&c.db.view(), &key, c.db.world.now()), None);
        ask("root", add("ann")).await.unwrap();
        assert_eq!(ask("root", add("eve")).await.unwrap_err(), "KeyTaken");
        let ann = by_key(&c.db.view(), &key, c.db.world.now()).unwrap();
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
        let admin = by_key(&c.db.view(), &last, c.db.world.now()).unwrap();
        ask(&admin, ClusterRequest::Nodes).await.unwrap();
        assert!(alerts()[0].contains("administrator key was used"), "{:?}", alerts());

        ask("root", ClusterRequest::RemoveKey { fingerprint: key.fingerprint() }).await.unwrap();
        assert_eq!(by_key(&c.db.view(), &key, c.db.world.now()), None);
    });
}

/// Two teams, each with its own namespace. Neither decides about the other.
#[test]
fn one_team_does_not_reach_into_another() {
    use crate::network::allows;
    use kermanich_proto::network::{Allow, End};
    paused(async {
        let c = Machine::new(1).run();
        // An installation from before networks began closed: here a team can be open beside a closed one.
        c.open_network().await;
        let ask = async |who: &str, q: Request| {
            let (tx, _rx) = mpsc::channel(16);
            c.api.answer(who, q, &tx).await
        };
        let (a, b) = ("01k9x3m7q2v8r4t6w0y1z5abcd", "01k9x3m7q2v8r4t6w0y1z5abce");
        let send = async |namespace: &str, id: &str, more: &str| {
            let head = format!("target: {id}\ninstallation: e2e\nnamespace: {namespace}\n");
            let image = "a".repeat(64);
            let service = format!(
                "---\nkind: Service\nname: web\nspec:\n  pod:\n    containers:\n      main: {{image: \"r.example/w@sha256:{image}\", resources: {{cpu: 100m, memory: 100Mi}}}}\n"
            );
            let objects = service + more;
            let files = vec![("t/target.yaml".to_owned(), head), ("t/all.yaml".to_owned(), objects)];
            ask(
                "root",
                Request::Apply {
                    files: files.into_iter().map(|(k, v)| (k, v.into())).collect(),
                    target: "t".into(),
                    expect: None,
                },
            )
            .await
        };
        let policy = |to: &str| {
            format!(
                "---\nkind: NetworkPolicy\nname: p\nspec:\n  allow:\n    - {{from: any, to: {to}, why: x}}\n"
            )
        };
        send("/b", b, "").await.unwrap();
        // Closing one's own namespace leaves the other as it was.
        send("/a", a, &policy("Service/web")).await.unwrap();
        let v = c.db.view();
        let web = |n: &str| v.of_kind("Service").into_iter().find(|o| v.path(&o.namespace) == n).unwrap().id;
        let (wa, wb) = (End::Workload(web("/a")), End::Workload(web("/b")));
        let to = |l: &[Allow], from: &End, to: &End| l.iter().any(|x| x.from == *from && x.to == *to);
        let l = allows(&v, 1);
        assert!(to(&l, &End::Outside, &wb) && to(&l, &End::AnyWorkload, &wb) && to(&l, &wb, &End::Outside));
        assert!(!to(&l, &End::Outside, &wa) && !to(&l, &wa, &End::Outside) && to(&l, &End::AnyWorkload, &wa));
        // Now /b closes as well, and /a tries to open it.
        send("/b", b, &policy("Service/none")).await.unwrap();
        let e = send("/a", a, &policy("{namespace: /b}")).await.unwrap_err();
        assert!(e.text.contains("is not below /a"), "{}", e.text);
        send("/a", a, &policy("any")).await.unwrap();
        let l = allows(&c.db.view(), 1);
        assert!(to(&l, &End::AnyWorkload, &wa) && !l.iter().any(|x| x.to == wb && x.from != wb));

        let domain =
            |n: &str| format!("---\nkind: Domain\nname: d\nspec: {{dnsName: {n}, to: Service/web}}\n");
        let no = send("/a", a, &domain("web.b.e2e.internal")).await.unwrap_err();
        assert!(no.text.contains("belongs to the services"), "{}", no.text);
        // Nobody has a role or a share yet, so there are no teams.
        send("/a", a, &domain("pay.corp.example")).await.unwrap();
        let share = |namespace: &str, name: &str| Share {
            of: ShareOf::Zone,
            name: name.into(),
            namespace: namespace.into(),
            manage: false,
        };
        let give = |s: Share| Request::Cluster(ClusterRequest::Share(s));
        // It takes a name in use away from /a, so it asks first.
        let zone = share("/b", "corp.example");
        assert_eq!(ask("root", give(zone.clone())).await.unwrap_err().code, "WouldStop");
        let in_use = kermanich_proto::cluster::InUse::Lose;
        let q = ClusterRequest::ShareFirst { share: zone, in_use };
        ask("root", Request::Cluster(q)).await.unwrap();
        for n in ["pay.corp.example", "corp.example", "x.corp.example."] {
            assert!(send("/a", a, &domain(n)).await.unwrap_err().text.contains("is in no zone of /a"), "{n}");
        }
        assert!(send("/b", b, &domain("evilcorp.example")).await.is_err(), "a zone ends at a dot");
        send("/b", b, &domain("pay.corp.example")).await.unwrap();
        let shares = crate::outside::Shares::of(&c.db.view());
        assert!(!shares.account("/b", "123", false) && shares.account("/", "123", true));
        ask("root", Request::Cluster(ClusterRequest::Unshare(share("/b", "corp.example")))).await.unwrap();
        // Only an owner of / gives anything.
        let (person, namespace, role) = ("dev".into(), "/a".into(), Role::Owner);
        let dev = ClusterRequest::GrantFirst { person, namespace, role, in_use };
        ask("root", Request::Cluster(dev)).await.unwrap();
        assert_eq!(ask("dev", give(share("/a", "corp.example"))).await.unwrap_err().code, "NotAllowed");
        let mut s = share("/a", "123");
        s.of = ShareOf::Account;
        ask("root", give(s)).await.unwrap();
        let shares = crate::outside::Shares::of(&c.db.view());
        assert!(shares.account("/a/x", "123", false) && !shares.account("/a", "123", true));
        assert!(!shares.account("/ab", "123", false));
    });
}

// ---- somebody is shut out ----

struct Gate(Core);
impl Gate {
    fn new(seed: u64) -> Gate {
        let c = Machine::new(seed).run();
        c.links.nodes.set_cores(vec![kermanich_proto::node::CoreAt {
            address: "10.0.0.1:14610".parse().unwrap(),
            key: kermanich_proto::tls::SecretKey::fresh().public(),
        }]);
        Gate(c)
    }
    async fn ask(&self, who: &str, q: Request) -> Result<Reply, Fault> {
        let (tx, _rx) = mpsc::channel(16);
        self.0.api.answer(who, q, &tx).await
    }
    async fn cluster(&self, who: &str, q: ClusterRequest) -> Result<ClusterReply, Fault> {
        match self.ask(who, Request::Cluster(q)).await? {
            Reply::Cluster(r) => Ok(r),
            r => panic!("{r:?}"),
        }
    }
    async fn grant(&self, person: &str, role: Role) {
        let q = ClusterRequest::Grant { person: person.into(), namespace: "/".into(), role };
        self.cluster("root", q).await.unwrap();
    }
    async fn key(&self, person: &str) -> PublicKey {
        let key = kermanich_proto::tls::SecretKey::fresh().public();
        self.cluster("root", ClusterRequest::AddKey { person: person.into(), key }).await.unwrap();
        key
    }
    async fn change(&self, who: &str, name: &str, change: PersonChange) -> Result<PeopleView, Fault> {
        match self.cluster(who, ClusterRequest::ChangePerson { name: name.into(), change }).await? {
            ClusterReply::People(p) => Ok(*p),
            r => panic!("{r:?}"),
        }
    }
    fn who(&self, key: &PublicKey) -> Option<String> {
        by_key(&self.0.db.view(), key, self.0.db.world.now())
    }
}

/// Somebody with a key and a role who never came through a provider.
#[test]
fn whoever_is_blocked_has_no_key_and_no_role() {
    paused(async {
        let g = Gate::new(3);
        let key = g.key("ann").await;
        g.grant("ann", Role::Owner).await;
        let ann = g.who(&key).unwrap();
        g.cluster(&ann, ClusterRequest::Nodes).await.unwrap();
        // A page that is open already.
        let (api, (tx, _rx)) = (g.0.api.clone(), mpsc::channel(16));
        let who = ann.clone();
        let page = tokio::spawn(async move { api.talk(&who, Request::Watch, &tx, mpsc::channel(1).1).await });
        sleep_ms(60_000).await;
        assert!(!page.is_finished());

        let said = g.change("root", "ann", PersonChange::Block).await.unwrap().stopped.unwrap();
        assert_eq!(said.keys, [key.fingerprint()]);
        assert_eq!((said.sessions, said.computers, said.approver), (0, 0, false));
        assert_eq!(g.who(&key), None, "at the door the key is one that nobody knows");
        sleep_ms(6_000).await;
        assert!(page.is_finished(), "it stays open");
        assert_eq!(page.await.unwrap().unwrap_err().code, "Blocked");
        // What another member passes on that has not heard of it, and every other way with this name.
        for who in ["ann (key)", "ann", "ann (ui)", "ann (sso)"] {
            let f = g.cluster(who, ClusterRequest::Nodes).await.unwrap_err();
            assert_eq!(f.code, "Blocked", "{who}");
            // This one needs no role at all.
            let q = Request::Explain { path: "Service".into() };
            assert_eq!(g.ask(who, q).await.unwrap_err().code, "Blocked", "{who}");
        }
        let v = g.0.db.view();
        assert!(!crate::people::who_may(&v, Role::Viewer, "/").contains(&"ann".to_owned()));
        let ClusterReply::Keys(all) = g.cluster("root", ClusterRequest::Keys).await.unwrap() else {
            panic!()
        };
        assert!(all.iter().all(|k| k.blocked) && all.len() == 1, "{all:?}");
        let add = ClusterRequest::AddKey {
            person: "ann".into(),
            key: kermanich_proto::tls::SecretKey::fresh().public(),
        };
        assert_eq!(g.cluster("root", add).await.unwrap_err().code, "Blocked");
        // A job of a CI rule that is called the same has its own rights.
        assert!(!crate::people::is_blocked(&v, "ann (ci)") && !crate::people::is_blocked(&v, "ann 12 (ci)"));
        // Somebody whose name only begins the same is somebody else.
        g.grant("anna", Role::Viewer).await;
        g.cluster("anna", ClusterRequest::Nodes).await.unwrap();

        // It can be undone, and leaves nothing behind.
        let p = g.change("root", "ann", PersonChange::Unblock).await.unwrap();
        assert!(p.people.is_empty() && p.stopped.is_none(), "{p:?}");
        assert_eq!(g.who(&key), Some(ann.clone()));
        g.cluster(&ann, ClusterRequest::Nodes).await.unwrap();
    });
}

/// The release before this one blocked people and left their keys. Nobody has to block them again.
#[test]
fn a_person_blocked_before_the_upgrade_has_no_key_after_it() {
    paused(async {
        let g = Gate::new(4);
        let key = g.key("ann").await;
        g.grant("ann", Role::Owner).await;
        assert!(g.who(&key).is_some());
        let mut tx = g.0.db.tx("test");
        tx.put(PersonRow {
            rev: 0,
            name: "ann".into(),
            issuer: "https://id.example.com".into(),
            subject: "42".into(),
            label: String::new(),
            groups: vec![],
            blocked: true,
            by: "root".into(),
            since: 0,
            last: 0,
        });
        g.0.db.commit(tx).await.unwrap();
        assert_eq!(g.who(&key), None);
        assert_eq!(g.cluster("ann (key)", ClusterRequest::Nodes).await.unwrap_err().code, "Blocked");
    });
}

#[test]
fn nobody_shuts_everybody_out() {
    paused(async {
        let g = Gate::new(5);
        let (ann, last) = (g.key("ann").await, g.key("administrator").await);
        g.grant("ann", Role::Owner).await;
        g.grant("bob", Role::Owner).await;
        let (ann, last) = (g.who(&ann).unwrap(), g.who(&last).unwrap());
        for change in [PersonChange::Block, PersonChange::Remove] {
            for name in ["root", "administrator"] {
                let f = g.change("root", name, change.clone()).await.unwrap_err();
                assert_eq!(f.code, "NotAllowed", "{name}");
            }
            for who in [ann.as_str(), "ann", "ann (ui)", "ann (sso)"] {
                let f = g.change(who, "ann", change.clone()).await.unwrap_err();
                assert!(f.text.contains("yourself"), "{who}: {f:?}");
            }
            assert_eq!(g.change("root", "eve", change).await.unwrap_err().code, "NotFound");
        }
        // Not a person.
        assert_eq!(g.change("root", "group:ops", PersonChange::Block).await.unwrap_err().code, "BadName");
        g.change("bob", "ann", PersonChange::Block).await.unwrap();
        assert_eq!(g.change(&ann, "ann", PersonChange::Unblock).await.unwrap_err().code, "Blocked");
        // Every owner is shut out. Root on a member and the administrator key still get in and undo it.
        g.change("root", "bob", PersonChange::Block).await.unwrap();
        assert_eq!(g.cluster("bob", ClusterRequest::Nodes).await.unwrap_err().code, "Blocked");
        g.cluster("root", ClusterRequest::Nodes).await.unwrap();
        g.change(&last, "bob", PersonChange::Unblock).await.unwrap();
        g.cluster("bob", ClusterRequest::Nodes).await.unwrap();
    });
}

/// A later person of this name gets nothing of the one before.
#[test]
fn the_keys_of_a_name_go_with_it() {
    paused(async {
        let g = Gate::new(6);
        let (one, two, other) = (g.key("ann").await, g.key("ann").await, g.key("bob").await);
        g.grant("ann", Role::Viewer).await;
        g.change("root", "ann", PersonChange::Block).await.unwrap();
        assert_eq!(g.change("root", "ann", PersonChange::Remove).await.unwrap_err().code, "InUse");
        let q = ClusterRequest::Ungrant { person: "ann".into(), namespace: "/".into() };
        g.cluster("root", q).await.unwrap();
        let said = g.change("root", "ann", PersonChange::Remove).await.unwrap().stopped.unwrap();
        let both = BTreeSet::from([one.fingerprint(), two.fingerprint()]);
        assert_eq!(said.keys.into_iter().collect::<BTreeSet<_>>(), both);
        g.grant("ann", Role::Owner).await;
        assert_eq!((g.who(&one), g.who(&two)), (None, None), "the keys of the one before");
        assert!(g.who(&other).is_some());
        assert_eq!(g.change("root", "nobody", PersonChange::Remove).await.unwrap_err().code, "NotFound");
    });
}

/// The key of an approver is another thing: it lets nobody in, and signatures of the others take it away.
#[test]
fn a_blocked_approver_still_signs_and_the_answer_says_so() {
    paused(async {
        let w = cluster::World4::new(7, 1).await;
        let rest = "kind: Config\nname: rest\nspec: {values: {A: b}}\n";
        w.apply(&format!("{rest}---\nkind: Volume\nname: files\nspec: {{size: 1Gi}}\n")).await;
        w.ready(120, "Volume/files").await;
        w.apply(rest).await;
        let asks = || {
            let all = w.core().db.view().rows::<OpRow>("");
            all.into_iter().find(|o| o.kind == crate::db::OpKind::Permit { at: None })
        };
        w.until(300, "it asks", || asks().is_some()).await;
        // Makes `ann` an approver, and does nothing else.
        w.core().approve("nothing").await.unwrap_err();
        let root = async |q: ClusterRequest| {
            let (tx, _rx) = mpsc::channel(16);
            match w.core().api.answer("root", Request::Cluster(q), &tx).await? {
                Reply::Cluster(r) => Ok(r),
                r => panic!("{r:?}"),
            }
        };
        let block = || ClusterRequest::ChangePerson { name: "ann".into(), change: PersonChange::Block };
        // Only an approver: there is nobody to shut out, and the answer says where to look.
        let f: Fault = root(block()).await.unwrap_err();
        assert!(f.code == "NotFound" && f.fix.contains("approver remove ann"), "{f:?}");
        for (person, role) in [("ann", Role::Owner), ("test", Role::Viewer)] {
            let g = ClusterRequest::Grant { person: person.into(), namespace: "/".into(), role };
            root(g).await.unwrap();
        }
        let ClusterReply::People(p) = root(block()).await.unwrap() else { panic!() };
        assert!(p.stopped.unwrap().approver);
        // Signed with that key, and brought by `test`, who may only look.
        w.core().approve(&asks().unwrap().id).await.unwrap();
        assert!(asks().is_none());
    });
}

/// `Domain`s of two namespaces and an account in use, and then the first role or share.
#[test]
fn the_first_role_says_what_it_would_stop_and_keeps_it() {
    use crate::cloud::AccountRow;
    use kermanich_proto::cloud::{OnDrift, Place};
    use kermanich_proto::cluster::InUse;
    let share = |of: ShareOf, name: &str, namespace: &str, manage| Share {
        of,
        name: name.into(),
        namespace: namespace.into(),
        manage,
    };
    paused(async move {
        for way in 0..4 {
            let w = cluster::World4::new(640 + way, 1).await;
            let c = w.core();
            let ask = |q: ClusterRequest| {
                let (tx, _rx) = mpsc::channel(4);
                let api = c.api.clone();
                async move { api.answer("root", Request::Cluster(q), &tx).await }
            };
            // Names below each other need one share, and `/` needs none.
            for (path, id, names) in [
                ("/shop", "01k9x3m7q2v8r4t6w0y1z5abcd", vec!["pay.corp.example", "x.pay.corp.example"]),
                ("/lab", "01k9x3m7q2v8r4t6w0y1z5abce", vec!["lab.corp.example"]),
            ] {
                let mut text = String::new();
                for (n, name) in names.iter().enumerate() {
                    text += &format!(
                        "---\nkind: Domain\nname: d{n}\nspec: {{dnsName: {name}, to: Service/web}}\n"
                    );
                }
                let folder = format!("targets{path}");
                let mut f = Tree::new();
                f.insert(
                    format!("{folder}/target.yaml"),
                    format!("target: {id}\ninstallation: e2e\nnamespace: {path}\n").into(),
                );
                f.insert(format!("{folder}/a.yaml"), text.into());
                c.apply(&f, &folder).await.unwrap();
            }
            let target: Id = Id::parse("01k9x3m7q2v8r4t6w0y1z5abce").unwrap();
            let mut tx = c.db.tx("test");
            tx.put(AccountRow {
                rev: 0,
                target,
                place: Place {
                    cloud: "aws".into(),
                    account: "123456789012".into(),
                    region: "eu-north-1".into(),
                },
                manage: true,
                on_drift: OnDrift::Report,
            });
            c.db.commit(tx).await.unwrap();
            let before = c.db.view().revision();
            let grant = || ("ann".to_owned(), "/".to_owned(), Role::Owner);
            let (person, namespace, role) = grant();
            // Refused, with the names of all three, and nothing is written, not even a line of the log.
            let f = ask(ClusterRequest::Grant { person, namespace, role }).await.unwrap_err();
            assert_eq!(f.code, "WouldStop", "{f:?}");
            for l in [
                "/shop: the name pay.corp.example (Domain/d0, Domain/d1)",
                "/lab: the name lab.corp.example (Domain/d0)",
                "/lab: changes in the account 123456789012 (targets/lab)",
            ] {
                assert!(f.text.lines().any(|x| x == l), "{l}: {}", f.text);
            }
            assert!(f.fix.starts_with("kermanich role grant ann owner --keep\n"), "{}", f.fix);
            assert!(f.fix.contains("kermanich share zone lab.corp.example /lab --yes\n"), "{}", f.fix);
            assert!(f.fix.ends_with("kermanich role grant ann owner --yes"), "{}", f.fix);
            assert_eq!(c.db.view().revision(), before);
            let may = || {
                let s = crate::outside::Shares::of(&c.db.view());
                (s.zone("/shop", "x.pay.corp.example"), s.account("/lab", "123456789012", true))
            };
            let zone = share(ShareOf::Zone, "pay.corp.example", "/shop", false);
            match way {
                0 => {
                    let (person, namespace, role) = grant();
                    let q = ClusterRequest::GrantFirst { person, namespace, role, in_use: InUse::Share };
                    ask(q).await.unwrap();
                    assert_eq!(may(), (true, true));
                    assert_eq!(c.db.view().rows::<crate::outside::ShareRow>("").len(), 3);
                }
                1 => {
                    let (person, namespace, role) = grant();
                    let q = ClusterRequest::GrantFirst { person, namespace, role, in_use: InUse::Lose };
                    ask(q).await.unwrap();
                    assert_eq!(may(), (false, false));
                }
                // The commands of the answer, in its order: only the first one has `--yes`.
                2 => {
                    let mut l = f.fix.lines().filter(|l| l.starts_with("  kermanich share ")).map(str::trim);
                    let first = l.next().unwrap();
                    assert!(
                        first.ends_with(" --yes") && l.clone().all(|l| !l.ends_with("--yes")),
                        "{}",
                        f.fix
                    );
                    let of = |l: &str| {
                        let p: Vec<&str> = l.split(' ').collect();
                        let of = if p[2] == "zone" { ShareOf::Zone } else { ShareOf::Account };
                        share(of, p[3], p[4], p.contains(&"--manage"))
                    };
                    let q = ClusterRequest::ShareFirst { share: of(first), in_use: InUse::Lose };
                    ask(q).await.unwrap();
                    for s in l {
                        ask(ClusterRequest::Share(of(s))).await.unwrap();
                    }
                    let (person, namespace, role) = grant();
                    ask(ClusterRequest::Grant { person, namespace, role }).await.unwrap();
                    assert_eq!(may(), (true, true));
                }
                // A first share for one of them names only the others. With less than what is used, the answer is more.
                _ => {
                    let f = ask(ClusterRequest::Share(zone)).await.unwrap_err();
                    assert!(!f.text.contains("/shop") && f.text.contains("/lab"), "{}", f.text);
                    let look = share(ShareOf::Account, "123456789012", "/lab", false);
                    let f = ask(ClusterRequest::Share(look.clone())).await.unwrap_err();
                    assert!(f.text.contains("changes in the account"), "{}", f.text);
                    ask(ClusterRequest::ShareFirst { share: look, in_use: InUse::Share }).await.unwrap();
                    assert_eq!(may(), (true, true));
                    // From now on nobody is asked, also with a share that nobody uses.
                    ask(ClusterRequest::Share(share(ShareOf::Zone, "b.example", "/b", false))).await.unwrap();
                }
            }
        }
    });
}

/// `Domain`s of `/shop` and `/lab`, and an account that `/lab` only looks at.
pub async fn in_use(c: &Core) {
    use crate::cloud::AccountRow;
    for (path, id, names) in [
        ("/shop", "01k9x3m7q2v8r4t6w0y1z5abcd", vec!["pay.corp.example"]),
        ("/lab", "01k9x3m7q2v8r4t6w0y1z5abce", vec!["lab.corp.example"]),
    ] {
        let one = |(n, name): (usize, &&str)| {
            format!("---\nkind: Domain\nname: d{n}\nspec: {{dnsName: {name}, to: Service/web}}\n")
        };
        let text: String = names.iter().enumerate().map(one).collect();
        let folder = format!("targets{path}");
        let f = Tree::from([
            (
                format!("{folder}/target.yaml"),
                format!("target: {id}\ninstallation: e2e\nnamespace: {path}\n").into(),
            ),
            (format!("{folder}/a.yaml"), text.into()),
        ]);
        c.apply(&f, &folder).await.unwrap();
    }
    let (v, mut tx) = (c.db.view(), c.db.tx("test"));
    // Only a public name can stand for all below it, and that needs more around it than counts here.
    let spec = Value::map([
        ("dnsName", "*.web.corp.example".into()),
        ("to", "Service/web".into()),
        ("visibility", "public".into()),
    ]);
    let shop = v.namespace_at("/shop").unwrap().id;
    tx.save(None, &crate::db::new_object(c.db.world.id(), "Domain", shop, "all", spec, c.db.world.now()));
    tx.put(AccountRow {
        rev: 0,
        target: Id::parse("01k9x3m7q2v8r4t6w0y1z5abce").unwrap(),
        place: kermanich_proto::cloud::Place {
            cloud: "aws".into(),
            account: "123456789012".into(),
            region: "eu-north-1".into(),
        },
        manage: false,
        on_drift: kermanich_proto::cloud::OnDrift::Report,
    });
    c.db.commit(tx).await.unwrap();
}
pub async fn as_root(c: &Core, q: ClusterRequest) -> Result<Reply, Fault> {
    let (tx, _rx) = mpsc::channel(4);
    c.api.answer("root", Request::Cluster(q), &tx).await
}
pub fn keep(person: &str) -> ClusterRequest {
    let in_use = kermanich_proto::cluster::InUse::Share;
    ClusterRequest::GrantFirst { person: person.into(), namespace: "/".into(), role: Role::Owner, in_use }
}
fn of(of: ShareOf, name: &str, namespace: &str) -> Share {
    Share { of, name: name.into(), namespace: namespace.into(), manage: false }
}

/// The core dies before and after each write. The next one, here or on another member, finds the role with all shares
/// or nothing of both.
#[test]
fn a_role_and_the_shares_of_keep_are_one_write() {
    paused(async {
        let (mut all, mut none) = (0, 0);
        for n in 1..10 {
            for after in [false, true] {
                let m = Machine::new(77);
                let c = m.run();
                in_use(&c).await;
                drop(c);
                let dead = m.start(n, after);
                let ask = as_root(&dead, keep("ann"));
                let said = tokio::time::timeout(std::time::Duration::from_secs(5), ask).await;
                drop(dead);
                let c = m.run();
                let v = c.db.view();
                let roles = v.rows::<GrantRow>("").len();
                let shares = v.rows::<crate::outside::ShareRow>("").len();
                assert!(
                    [(0, 0), (1, 4)].contains(&(roles, shares)),
                    "{n} {after}: {roles} roles, {shares} shares"
                );
                // Who heard a yes has both.
                assert!(roles == 1 || !matches!(said, Ok(Ok(_))), "{n} {after}");
                if roles == 1 { all += 1 } else { none += 1 }
            }
        }
        assert!(all > 0 && none > 0, "{all} {none}");
    });
}
/// A share covers what lies below it, and there is no smaller one. Beyond that, nobody gets more than they use.
#[test]
fn keep_gives_no_namespace_more_than_it_uses() {
    paused(async {
        let c = Machine::new(78).run();
        in_use(&c).await;
        as_root(&c, keep("ann")).await.unwrap();
        let shares = crate::outside::Shares::of(&c.db.view());
        let used =
            [("/shop", "pay.corp.example"), ("/shop", "web.corp.example"), ("/lab", "lab.corp.example")];
        for path in ["/shop", "/lab", "/shopping", "/other"] {
            for name in [
                "pay.corp.example",
                "a.web.corp.example",
                "web.corp.example",
                "lab.corp.example",
                "corp.example",
                "new.corp.example",
                "epay.corp.example",
                "example",
            ] {
                let its =
                    used.iter().any(|(p, n)| *p == path && (name == *n || name.ends_with(&format!(".{n}"))));
                assert_eq!(shares.zone(path, name), its, "{path} {name}");
            }
            assert_eq!(shares.account(path, "123456789012", false), path == "/lab", "{path}");
            assert!(!shares.account(path, "123456789012", true), "it only looked before: {path}");
            assert!(!shares.account(path, "999999999999", false));
        }
    });
}
#[test]
fn a_share_that_something_needs_does_not_go_without_a_word() {
    paused(async {
        let c = Machine::new(79).run();
        in_use(&c).await;
        as_root(&c, keep("ann")).await.unwrap();
        let pay = || of(ShareOf::Zone, "pay.corp.example", "/shop");
        let before = c.db.view().revision();
        let f = as_root(&c, ClusterRequest::Unshare(pay())).await.unwrap_err();
        assert_eq!(f.code, "WouldStop", "{f:?}");
        assert!(f.text.ends_with("\n/shop: the name pay.corp.example (Domain/d0)"), "{}", f.text);
        assert_eq!(f.fix, "to let them stop: kermanich share zone pay.corp.example /shop --remove --yes");
        assert_eq!(c.db.view().revision(), before, "nothing was written");
        // With a wider one, nothing needs the small one any more, and it goes without a question.
        as_root(&c, ClusterRequest::Share(of(ShareOf::Zone, "corp.example", "/shop"))).await.unwrap();
        as_root(&c, ClusterRequest::Unshare(pay())).await.unwrap();
        as_root(&c, ClusterRequest::Unshare(of(ShareOf::Zone, "web.corp.example", "/shop"))).await.unwrap();
        // The wide one is needed now. Smaller ones are offered.
        let wide = || of(ShareOf::Zone, "corp.example", "/shop");
        let f = as_root(&c, ClusterRequest::Unshare(wide())).await.unwrap_err();
        assert!(f.fix.contains("\n  kermanich share zone pay.corp.example /shop\n"), "{}", f.fix);
        as_root(&c, ClusterRequest::UnshareInUse(wide())).await.unwrap();
        assert!(!crate::outside::Shares::of(&c.db.view()).zone("/shop", "pay.corp.example"));
        // The same for one that allows less than the one in its place.
        let mut tx = c.db.tx("test");
        let mut a = c.db.view().rows::<crate::cloud::AccountRow>("").remove(0);
        a.manage = true;
        tx.put(a);
        c.db.commit(tx).await.unwrap();
        let look = of(ShareOf::Account, "123456789012", "/lab");
        let all = Share { manage: true, ..look.clone() };
        as_root(&c, ClusterRequest::Share(all.clone())).await.unwrap();
        let f = as_root(&c, ClusterRequest::Share(look.clone())).await.unwrap_err();
        assert!(f.code == "WouldStop" && f.text.contains("allows less"), "{f:?}");
        assert_eq!(f.fix, "to let them stop: kermanich share account 123456789012 /lab --yes");
        let in_use = kermanich_proto::cluster::InUse::Lose;
        as_root(&c, ClusterRequest::ShareFirst { share: look, in_use }).await.unwrap();
        assert!(!crate::outside::Shares::of(&c.db.view()).account("/lab", "123456789012", true));
        // What has stopped already is no reason to ask again.
        as_root(&c, ClusterRequest::Share(of(ShareOf::Zone, "b.example", "/shop"))).await.unwrap();
        as_root(&c, ClusterRequest::Unshare(of(ShareOf::Zone, "b.example", "/shop"))).await.unwrap();
    });
}
/// A share belongs to a namespace. So whoever goes, and in whatever order, every name and account goes on.
#[test]
fn no_role_and_no_person_that_goes_stops_anything_in_use() {
    paused(async {
        for shares_too in [false, true] {
            let c = Machine::new(80).run();
            in_use(&c).await;
            as_root(&c, keep("ann")).await.unwrap();
            let grant = ClusterRequest::Grant {
                person: "bob".into(),
                namespace: "/shop".into(),
                role: Role::Developer,
            };
            as_root(&c, grant).await.unwrap();
            let goes_on = |when: &str| {
                let s = crate::outside::Shares::of(&c.db.view());
                assert!(s.zone("/shop", "pay.corp.example") && s.zone("/lab", "lab.corp.example"), "{when}");
                assert!(s.account("/lab", "123456789012", false), "{when}");
            };
            goes_on("with all roles");
            for (person, namespace) in [("ann", "/"), ("bob", "/shop")] {
                let q = ClusterRequest::Ungrant { person: person.into(), namespace: namespace.into() };
                as_root(&c, q).await.unwrap();
                goes_on(person);
            }
            // Nobody has a role any more, and the shares still limit. The last of them ends that for everybody, so only
            // those before it are missed.
            if shares_too {
                let mut left = c.db.view().rows::<crate::outside::ShareRow>("");
                while let Some(s) = left.pop() {
                    let r = as_root(&c, ClusterRequest::Unshare(s.share.clone())).await;
                    assert_eq!(r.is_ok(), left.is_empty(), "{:?}", s.share);
                    if r.is_err() {
                        as_root(&c, ClusterRequest::UnshareInUse(s.share)).await.unwrap();
                    }
                }
                goes_on("without any limit");
            }
        }
    });
}
