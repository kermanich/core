//! Pages that no public authority has signed: one root for the installation, and keys only where callers arrive.
use super::{cluster::*, *};
use crate::{
    builtin::own::{AuthorityRow, PageRow, covers, current},
    courier::placements,
};
use kermanich_proto::{
    client::{Reply, Request},
    cluster::{AuthorityView, ClusterReply, ClusterRequest},
    node::EdgeCertificate,
};

const HOUR: u64 = 3_600_000;
const DAY: u64 = 24 * HOUR;
fn route(hosts: &str) -> String {
    format!("---\nkind: Route\nname: web\nspec: {{hosts: [{hosts}], to: Service/web}}\n")
}
fn web() -> String {
    program("Service", "web", "web", "  copies: 1\n")
}
fn page(w: &World4) -> PageRow {
    there_is_a_root(w);
    w.core().db.view().row(w.object("Route/web").id.as_str()).expect("a row")
}
/// Says why a test fails on a store of programs from before (`compat/refused.txt`).
fn there_is_a_root(w: &World4) {
    crate::words::ready(&w.core().db.view(), 3, "one root for all machines").unwrap();
}
async fn signed(w: &World4) {
    there_is_a_root(w);
    let row = || w.core().db.view().row::<PageRow>(w.object("Route/web").id.as_str());
    w.until(60, "a certificate", || row().is_some_and(|r| r.good.is_some())).await;
}
/// What this machine was told to serve the route with.
fn told(w: &World4, i: usize) -> Vec<EdgeCertificate> {
    w.nodes[i].0.see(|s| {
        let hosts = &s.edge.as_ref().expect("routes").hosts;
        assert_eq!(hosts.len(), 1, "every machine has the route itself");
        hosts[0].certificates.clone()
    })
}
/// Machines whose courier gives them the key.
fn may(w: &World4) -> Vec<usize> {
    let what = page(w).good.expect("a certificate").version;
    let route = w.object("Route/web").id;
    let p = placements(&w.core().db.view());
    let has =
        |n: &Id| p.copies.iter().any(|c| c.copy == route && c.node == *n && c.secrets[0].version == what);
    (0..w.nodes.len()).filter(|i| has(&w.nodes[*i].0.id)).collect()
}
async fn authorities(w: &World4, q: ClusterRequest) -> Result<Vec<AuthorityView>, Fault> {
    match w.core().ask(Request::Cluster(q)).await? {
        Reply::Cluster(ClusterReply::Authorities(a)) => Ok(a),
        x => panic!("{x:?}"),
    }
}
fn stored(w: &World4) -> Vec<u64> {
    let route = w.object("Route/web").id;
    w.m.courier.there.lock().unwrap().iter().filter(|v| v.secret == route).map(|v| v.version).collect()
}

#[test]
fn one_root_signs_the_pages_of_all_machines() {
    paused(async {
        let mut w = World4::new(1, 3).await;
        assert_eq!(authorities(&w, ClusterRequest::Authorities).await.unwrap(), [], "a look makes nothing");
        w.apply(&(web() + &route("a.example.com, b.example.com"))).await;
        w.ready(60, "Route/web").await;
        signed(&w).await;
        w.ready(60, "Route/web").await;
        let all = authorities(&w, ClusterRequest::Authorities).await.unwrap();
        assert_eq!((all.len(), all[0].signs, all[0].root.as_str()), (1, true, "root 1\n"));
        for i in 0..3 {
            let c = told(&w, i);
            assert_eq!((c.len(), c[0].hosts.len()), (1, 2));
            assert_eq!(c[0].chain, "a.example.com b.example.com by 1");
            assert_eq!(w.nodes[i].0.see(|s| s.edge.as_ref().unwrap().roots.clone()), "root 1\n");
        }
        assert_eq!(may(&w), [0, 1, 2]);
        let status = w.object("Route/web").status;
        let own = status.get("certificate.own").and_then(Value::as_text).unwrap_or_default().to_owned();
        assert!(own.contains("kermanich authority"), "{status:?}");

        // One more host: a new certificate, and the key of the one before goes after a day.
        w.apply(&(web() + &route("a.example.com, b.example.com, c.example.com"))).await;
        w.until(60, "another certificate", || page(&w).good.unwrap().version == 2).await;
        w.until(60, "it is told", || told(&w, 0)[0].hosts.len() == 3).await;
        assert_eq!(stored(&w), [1, 2]);
        w.pass(DAY + 3_600_000).await;
        assert_eq!(stored(&w), [2]);

        // Renewed in time, and nothing else happens in between.
        // The core is away for most of the time. That changes nothing.
        w.stop();
        w.pass(54 * DAY).await;
        w.start();
        w.pass(DAY).await;
        assert_eq!(page(&w).top, 2);
        w.stop();
        w.pass(5 * DAY).await;
        w.start();
        w.pass(DAY).await;
        assert_eq!(page(&w).good.unwrap().version, 3);

        // With the route its keys go. The root stays.
        w.apply(&web()).await;
        let asks = |o: &crate::db::OpRow| o.step.starts_with("forget");
        let ops = || w.core().db.view().rows::<crate::db::OpRow>("");
        w.until(60, "half of all objects: a person signs", || ops().iter().any(asks)).await;
        w.core().approve(&ops().into_iter().find(asks).unwrap().id).await.unwrap();
        let gone = || w.m.courier.there.lock().unwrap().iter().all(|v| v.namespace == Id::from_parts(0, 0));
        w.until(120, "the keys are deleted", gone).await;
        assert!(w.core().db.view().rows::<PageRow>("").is_empty());
        assert!(current(&w.core().db.view()).is_some());
        w.fine();
    });
}
/// People trust the pages of an older installation by the roots of its machines. Nothing changes until they say so.
#[test]
fn after_an_upgrade_the_first_root_waits_for_a_person() {
    paused(async {
        let mut w = World4::new(12, 2).await;
        w.apply(&(web() + &route("a.example.com"))).await;
        w.ready(60, "Route/web").await;
        signed(&w).await;
        // As the release before leaves it: a route, and nothing that says who signs.
        w.stop();
        let v = w.m.store.snapshot();
        let of = |t| v.scan(t, "", None, 100).into_iter().map(move |(k, _)| kermanich_store::Key::new(t, k));
        let mark = kermanich_store::Key::new("meta", "first_root_signs");
        let gone = of("authorities").chain(of("pages")).chain([mark]);
        let writes = gone.map(kermanich_store::Write::Delete).collect();
        w.m.store.commit(kermanich_store::Batch { writes, ..Default::default() }).await.unwrap();
        w.start();

        let all = async || authorities(&w, ClusterRequest::Authorities).await.unwrap();
        w.until(60, "a root is there", || !w.core().db.view().rows::<AuthorityRow>("").is_empty()).await;
        w.until(60, "the pages are as before", || told(&w, 0).is_empty() && told(&w, 1).is_empty()).await;
        assert_eq!(all().await.iter().map(|a| a.signs).collect::<Vec<_>>(), [false]);
        let says = || {
            let s = w.object("Route/web").status;
            s.get("certificate.own").and_then(Value::as_text).unwrap_or_default().to_owned()
        };
        w.until(60, "the route says it", || says().contains("waits for you")).await;
        w.ready(60, "Route/web").await;

        // Days and another start change nothing, and people can have the root meanwhile.
        w.pass(3 * DAY).await;
        w.stop();
        w.start();
        w.pass(DAY).await;
        assert!(told(&w, 0).is_empty() && current(&w.core().db.view()).is_none());
        assert_eq!(w.nodes[0].0.see(|s| s.edge.as_ref().unwrap().roots.clone()), "root 1\n");

        // One that a person makes meanwhile waits too.
        let two = authorities(&w, ClusterRequest::NewAuthority { only: vec!["example.com".into()] }).await;
        assert!(two.unwrap().iter().all(|a| !a.signs));
        authorities(&w, ClusterRequest::UseAuthority { number: 1 }).await.unwrap();
        w.until(700, "it signs", || !told(&w, 0).is_empty() && !told(&w, 1).is_empty()).await;
        assert_eq!(told(&w, 1)[0].chain, "a.example.com by 1");
        w.fine();
    });
}
/// Programs from before can come back until then, and they know neither the root nor what it has signed.
#[test]
fn before_the_end_of_an_upgrade_there_is_no_root() {
    paused(async {
        let mut m = Machine::new(13);
        m.store = MemoryStore::of_format(2);
        let w = World4::of(m, 2).await;
        w.apply(&(web() + &route("a.example.com"))).await;
        w.ready(60, "Route/web").await;
        let says = || {
            let s = w.object("Route/web").status;
            s.get("certificate.own").and_then(Value::as_text).unwrap_or_default().to_owned()
        };
        w.until(60, "the route says it", || says().contains("kermanich upgrade finish")).await;
        w.pass(DAY).await;
        for q in [
            ClusterRequest::Authorities,
            ClusterRequest::NewAuthority { only: vec![] },
            ClusterRequest::UseAuthority { number: 1 },
        ] {
            let f = authorities(&w, q).await.unwrap_err();
            assert!(f.code == "UpgradeNotFinished" && f.fix.contains("upgrade finish"), "{f:?}");
        }
        let v = w.core().db.view();
        assert!(v.rows::<AuthorityRow>("").is_empty() && v.rows::<PageRow>("").is_empty());
        assert!(told(&w, 0).is_empty());
        // It was not even tried.
        assert_eq!(
            w.core().db.late().iter().filter(|l| l.contains("authorities") || l.contains("pages")).count(),
            0
        );

        w.m.store.raise_format(kermanich_proto::version::FORMAT).await.unwrap();
        w.core().db.upgrade().await.unwrap();
        w.until(600, "a root is there", || !w.core().db.view().rows::<AuthorityRow>("").is_empty()).await;
        w.until(60, "and waits", || says().contains("waits for you")).await;
        assert!(told(&w, 0).is_empty() && current(&w.core().db.view()).is_none());
        authorities(&w, ClusterRequest::UseAuthority { number: 1 }).await.unwrap();
        w.until(700, "it signs", || !told(&w, 0).is_empty() && !told(&w, 1).is_empty()).await;
        w.fine();
    });
}
#[test]
fn only_machines_at_the_edge_get_the_keys() {
    paused(async {
        let w = World4::new(2, 3).await;
        let label = |name: &str, on: bool| {
            let set = BTreeMap::from([("edge".to_owned(), "yes".to_owned())]);
            let (set, remove) = if on { (set, vec![]) } else { (BTreeMap::new(), vec!["edge".to_owned()]) };
            ClusterRequest::Label { name: name.into(), set, remove }
        };
        w.ask(label("n2", true)).await.unwrap();
        let entry = "---\nkind: Entry\nname: public\nspec: {nodes: {labels: {edge: \"yes\"}}}\n";
        let all = web() + &route("a.example.com") + entry;
        w.apply(&all).await;
        signed(&w).await;
        w.until(60, "it is told", || !told(&w, 1).is_empty()).await;
        w.ready(60, "Route/web").await;
        assert_eq!(may(&w), [1]);
        assert!(told(&w, 0).is_empty() && told(&w, 2).is_empty());

        // Another machine takes over.
        w.ask(label("n3", true)).await.unwrap();
        w.ask(label("n2", false)).await.unwrap();
        w.until(60, "the new one has it", || !told(&w, 2).is_empty()).await;
        w.until(60, "the old one has it no more", || told(&w, 1).is_empty()).await;
        assert_eq!(may(&w), [2]);
        w.ready(60, "Route/web").await;
        w.fine();
    });
}
#[test]
fn a_route_does_not_wait_for_somebody_who_can_sign() {
    paused(async {
        let w = World4::new(3, 2).await;
        w.m.courier.shut.store(true, Relaxed);
        w.apply(&(web() + &route("a.example.com"))).await;
        w.ready(60, "Route/web").await;
        w.pass(DAY).await;
        w.ready(5, "Route/web").await;
        let r = page(&w);
        let times = r.failed.as_ref().unwrap().times;
        assert!(r.good.is_none() && (6..20).contains(&times), "{times} tries in a day");
        let status = w.object("Route/web").status;
        assert!(format!("{status:?}").contains("OpenBao is sealed"), "{status:?}");
        assert!(told(&w, 0).is_empty(), "each machine signs its own");
        w.m.courier.shut.store(false, Relaxed);
        w.until(5 * 3600, "a certificate", || page(&w).good.is_some()).await;
        assert!(page(&w).failed.is_none());
        w.fine();
    });
}
#[test]
fn people_install_a_new_root_before_it_signs() {
    paused(async {
        let w = World4::new(4, 2).await;
        w.apply(&(web() + &route("a.example.com, a.example.net"))).await;
        signed(&w).await;
        let new = |only: &[&str]| ClusterRequest::NewAuthority {
            only: only.iter().map(|n| n.to_string()).collect(),
        };
        assert_eq!(authorities(&w, new(&["example.com; rm"])).await.unwrap_err().code, "BadName");
        let all = authorities(&w, new(&["Example.com."])).await.unwrap();
        assert_eq!((all.len(), all[1].signs, all[1].only.join(" ").as_str()), (2, false, "example.com"));
        w.pass(DAY).await;
        assert_eq!(page(&w).top, 1, "nothing changes by itself");
        let roots = |i: usize| w.nodes[i].0.see(|s| s.edge.as_ref().unwrap().roots.clone());
        assert_eq!(roots(0), "root 1\nroot 2\n");

        let use_it = |number| ClusterRequest::UseAuthority { number };
        assert_eq!(authorities(&w, use_it(7)).await.unwrap_err().code, "NotFound");
        let all = authorities(&w, use_it(2)).await.unwrap();
        assert_eq!(all.iter().map(|a| a.signs).collect::<Vec<_>>(), [false, true]);
        w.until(660, "the new one has signed", || page(&w).good.unwrap().root == 2).await;
        w.until(60, "it is told", || told(&w, 0)[0].hosts == ["a.example.com"]).await;
        assert_eq!(roots(0), "root 2\nroot 1\n");
        let status = format!("{:?}", w.object("Route/web").status);
        assert!(
            status.contains("a.example.net: the root of this installation does not count there"),
            "{status}"
        );
        w.fine();
    });
}
#[test]
fn below_which_names_a_root_counts() {
    let only = ["example.com".to_owned()];
    for (host, yes) in [
        ("example.com", true),
        ("a.b.Example.com", true),
        ("*.example.com", true),
        ("badexample.com", false),
        ("example.com.net", false),
    ] {
        assert_eq!(covers(&only, host), yes, "{host}");
    }
    assert!(covers(&[], "anything"));
}
#[test]
fn routes_that_share_a_host_have_one_certificate() {
    paused(async {
        let w = World4::new(6, 1).await;
        let second = "---\nkind: Route\nname: api\nspec: {hosts: [shop.example.com], \
                      rules: [{match: {path: /api/}, to: Service/web}]}\n";
        w.apply(&(web() + &route("Shop.example.com, www.example.com") + second)).await;
        w.ready(120, "Route/web").await;
        w.ready(120, "Route/api").await;
        let hosts = || w.nodes[0].0.see(|s| s.edge.as_ref().map(|e| e.hosts.clone()).unwrap_or_default());
        let whole = || {
            hosts().len() == 2 && hosts().iter().all(|h| h.certificates.iter().any(|c| c.hosts == h.hosts))
        };
        there_is_a_root(&w);
        w.until(120, "a certificate for each host", whole).await;
        for h in hosts() {
            assert_eq!(h.certificates.len(), 1, "one for a name: {h:?}");
            assert_eq!(h.rules.len(), if h.hosts == ["shop.example.com"] { 2 } else { 1 });
        }
        w.fine();
    });
}
async fn alerts(w: &World4) -> Vec<(String, String, bool)> {
    match w.core().ask(Request::Cluster(ClusterRequest::Alerts)).await.unwrap() {
        Reply::Cluster(ClusterReply::Alerts(a)) => {
            let on = a.alerts.into_iter().filter(|x| x.ended == 0 && x.name.starts_with("certificate:"));
            on.map(|x| (x.name, x.text, x.urgent)).collect()
        }
        x => panic!("{x:?}"),
    }
}
/// The new root does not count for the route, so nobody renews its page: it goes at once and not when it is over.
#[test]
fn a_page_whose_names_are_outside_of_the_new_root_goes() {
    paused(async {
        let w = World4::new(7, 2).await;
        w.apply(&(web() + &route("a.example.net"))).await;
        signed(&w).await;
        w.until(60, "it is told", || !told(&w, 0).is_empty() && !told(&w, 1).is_empty()).await;
        let says = |what: &str| format!("{:?}", w.object("Route/web").status).contains(what);
        let only = |n: &str| ClusterRequest::NewAuthority { only: vec![n.into()] };
        authorities(&w, only("example.com")).await.unwrap();
        authorities(&w, ClusterRequest::UseAuthority { number: 2 }).await.unwrap();
        w.until(660, "each machine signs its own", || told(&w, 0).is_empty() && told(&w, 1).is_empty()).await;
        w.until(660, "the route says it", || says("so each machine signs its own")).await;
        assert!(!says("signed by this installation until"));
        assert!(may(&w).is_empty(), "nobody needs the key");
        w.pass(DAY).await;
        assert_eq!(page(&w).top, 1);
        assert_eq!(alerts(&w).await, [], "a person wanted it so");

        // And back.
        authorities(&w, ClusterRequest::UseAuthority { number: 1 }).await.unwrap();
        w.until(660, "signed again", || told(&w, 0).iter().any(|c| c.chain == "a.example.net by 1")).await;
        assert_eq!(page(&w).good.unwrap().version, 2);
        w.fine();
    });
}
/// Nobody can sign for months. People hear of it, and machines never show a page that is over.
#[test]
fn a_page_that_is_not_renewed_is_an_alert_and_goes_before_its_end() {
    paused(async {
        let mut w = World4::new(8, 2).await;
        w.apply(&(web() + &route("a.example.com"))).await;
        signed(&w).await;
        w.ready(60, "Route/web").await;
        let until = page(&w).good.unwrap().until;
        let ends = format!("ends at {} and is not renewed", crate::builtin::cron::rfc3339(until));
        let left = |w: &World4| (until.saturating_sub(w.m.world.now())) / DAY;
        w.m.courier.shut.store(true, Relaxed);
        w.stop();
        w.pass(59 * DAY).await;
        w.start();
        w.pass(DAY).await;
        assert_eq!(alerts(&w).await, [], "{} days left", left(&w));
        w.pass(3 * DAY).await;
        let a = alerts(&w).await;
        assert_eq!(a.len(), 1, "{} days left", left(&w));
        assert!(a[0].0.ends_with("Route/web") && !a[0].2, "{a:?}");
        assert!(a[0].1.contains(&ends) && a[0].1.contains("OpenBao is sealed"), "{a:?}");
        let status = format!("{:?}", w.object("Route/web").status);
        assert!(status.contains("the one from before stays until"), "{status}");

        w.stop();
        w.pass((left(&w) - 2) * DAY).await;
        w.start();
        w.pass(DAY / 4).await;
        assert!(alerts(&w).await[0].2 && !told(&w, 0).is_empty());
        while w.m.world.now() < until + DAY {
            w.pass(HOUR / 4).await;
            assert!(told(&w, 0).is_empty() || w.m.world.now() < until, "it is over and still served");
        }
        assert!(told(&w, 0).is_empty());
        assert!(alerts(&w).await[0].2);
        let v = w.core().db.view();
        let over = crate::builtin::own::overdue(&v, w.m.world.now());
        assert!(over[0].1.contains("Each machine signs its own now"), "{over:?}");
        let status = format!("{:?}", w.object("Route/web").status);
        assert!(status.contains("cannot sign, so each machine signs its own"), "{status}");

        w.m.courier.shut.store(false, Relaxed);
        w.until(5 * 3600, "a certificate", || !told(&w, 0).is_empty()).await;
        w.pass(DAY).await;
        assert_eq!(alerts(&w).await, []);
        w.fine();
    });
}
