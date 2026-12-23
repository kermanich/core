//! Addresses that move between machines, as the core sees them: who may have them, and who says so.
use super::{cluster::*, node::FakeNode, *};
use crate::world::sleep_ms;
use kermanich_proto::{
    cluster::ClusterRequest,
    node::{Moving, MovingHere},
};

const ROUTE: &str = "---\nkind: Route\nname: web\nspec: {hosts: [web.example.com], to: Service/web}\n";
fn entry(spec: &str) -> String {
    format!("---\nkind: Entry\nname: public\nspec: {{{spec}}}\n")
}
fn with(addresses: &str) -> String {
    entry(&format!("addresses: [{addresses}], announce: {{l2: {{}}}}"))
}
const ROUTER: &str = "{address: 10.0.0.254, asn: 64601}";
fn routed(peers: &str, addresses: &str) -> String {
    entry(&format!("addresses: [{addresses}], announce: {{bgp: {{asn: 64512, peers: [{peers}]}}}}"))
}
fn here(a: &str, holds: bool, why: &str) -> MovingHere {
    MovingHere { address: a.parse().unwrap(), holds, why: why.into(), stranger: None, but: String::new() }
}
fn told(w: &World4, i: usize) -> Moving {
    w.nodes[i].0.see(|s| s.moving.clone()).expect("a list")
}
fn say(w: &World4, i: usize, l: Vec<MovingHere>) {
    w.nodes[i].0.state.lock().unwrap().has = l;
}

#[test]
fn what_cannot_work_is_refused() {
    paused(async {
        let w = World4::new(1, 2).await;
        for (text, says) in [
            (entry("addresses: [10.0.0.80]"), "nobody finds the addresses"),
            (entry("announce: {l2: {}}"), "nothing to announce"),
            (entry("nodes: {labels: {edge: \"yes\"}}"), "only for `addresses`"),
            (with("10.0.0.80/24"), "is no address"),
            (with("10.0.0.80, 10.0.0.80"), "is there twice"),
            (with("10.0.0.2"), "is the address of the machine n1 itself"),
            (with("127.0.0.1"), "cannot be an address for callers"),
            (with("100.64.0.9"), "cannot be an address for callers"),
            (with("\"fe80::1\""), "cannot be an address for callers"),
            (entry("addresses: [10.0.0.80, 10.0.0.81], announce: {l2: {firstNumber: 255}}"), "beyond 255"),
            (entry("addresses: [10.0.0.80], announce: {bgp: {}}"), "asn"),
            (routed("", "10.0.0.80"), "without a router"),
            (routed("{address: 10.0.0.254, asn: 23456}", "10.0.0.80"), "is reserved"),
            (routed("{address: router, asn: 64601}", "10.0.0.80"), "is no address such as"),
            (routed("{address: \"fe80::1\", asn: 64601}", "10.0.0.80"), "is link-local"),
            (routed("{address: 10.0.0.2, asn: 64601}", "10.0.0.80"), "is the machine n1 itself"),
            (routed("{address: 10.0.0.80, asn: 64601}", "10.0.0.80"), "is one of the addresses themselves"),
            (routed(&[ROUTER, ROUTER].join(", "), "10.0.0.80"), "is there twice"),
            (routed(ROUTER, "10.0.0.80, \"2001:db8::80\""), "no router with an IPv6 address"),
            (
                entry(&format!(
                    "addresses: [10.0.0.80], announce: {{l2: {{}}, bgp: {{asn: 64512, peers: [{ROUTER}]}}}}"
                )),
                "Either the machines share the addresses out, or all have them",
            ),
        ] {
            let e = w.core().apply(&files(&text), "targets/dev").await.map(drop).unwrap_err();
            assert!(format!("{e:?}").contains(says), "{says}: {e:?}");
        }
    });
}
/// Releases before took `entry` of a `Route` and never read it. Such an object stays as it is and goes on
/// serving after an upgrade. Only files that still say it are refused.
#[test]
fn a_field_that_is_refused_now_harms_no_stored_object() {
    paused(async {
        let mut w = World4::new(6, 2).await;
        let all = program("Service", "web", "web", "") + ROUTE + &with("10.0.0.80");
        w.apply(&all).await;
        w.ready(60, "Route/web").await;
        let serves = |w: &World4| {
            let edge = crate::traffic::edge(&w.core().db.view());
            edge.hosts.iter().any(|h| h.hosts.contains(&"web.example.com".to_owned()))
        };
        assert!(serves(&w));
        let old = w.object("Route/web");
        let mut with_entry = old.clone();
        let Value::Map(spec) = &mut with_entry.spec else { panic!("a map") };
        spec.insert("entry".into(), "Entry/public".into());
        let mut tx = w.core().db.tx("the release before");
        tx.save(Some(&old), &with_entry);
        w.core().db.commit(tx).await.unwrap();

        // Everything starts anew, as after an upgrade.
        w.start();
        sleep_ms(120_000).await;
        w.ready(60, "Route/web").await;
        assert!(w.object("Route/web").spec.get("entry").is_some(), "nobody has touched it");
        assert!(serves(&w));

        let still = all.replace("to: Service/web}", "to: Service/web, entry: Entry/public}");
        assert_ne!(still, all);
        let e = w.core().apply(&files(&still), "targets/dev").await.map(drop).unwrap_err();
        assert!(format!("{e:?}").contains("is not supported yet"), "{e:?}");
        sleep_ms(60_000).await;
        assert!(serves(&w), "a refusal takes nothing away");

        w.apply(&all).await;
        w.until(60, "it is gone", || w.object("Route/web").spec.get("entry").is_none()).await;
        w.ready(60, "Route/web").await;
        assert!(serves(&w));
    });
}
#[test]
fn every_machine_gets_the_same_list() {
    paused(async {
        let mut w = World4::new(2, 3).await;
        // An agent of the release before knows no such message, and nobody counts on it.
        let (mut old, life) = FakeNode::numbered(&w.m, 4, Some(w.net.clone()));
        old.hello.features.retain(|f| f != kermanich_proto::node::MOVES);
        w.nodes.push((old, life, Default::default()));
        w.connect(3);
        sleep_ms(3_000).await;
        assert!(
            told(&w, 0).addresses.is_empty() && told(&w, 0).on_purpose_empty,
            "it hears that there is none"
        );

        let more = "10.0.0.80, 10.0.0.81, \"2001:db8::80\"";
        w.apply(&(program("Service", "web", "web", "") + ROUTE + &with(more))).await;
        w.until(20, "the list", || told(&w, 0).addresses.len() == 3).await;
        let m = told(&w, 0);
        for i in 1..3 {
            assert_eq!(Moving { revision: m.revision, ..told(&w, i) }, m);
        }
        assert_eq!(w.nodes[3].0.see(|s| s.moving.clone()), None);
        assert_eq!(m.addresses.iter().map(|a| a.number).collect::<Vec<_>>(), [200, 201, 202]);
        assert_eq!(m.machines.iter().map(|m| &m.name[..]).collect::<Vec<_>>(), ["n1", "n2", "n3"]);
        assert!(m.machines.iter().all(|m| !m.out && m.networks.len() == 1) && !m.preempt);

        // A drain reaches everybody, and ends by itself.
        let drain = ClusterRequest::Drain { name: "n2".into(), reason: "new disk".into(), for_ms: 600_000 };
        w.ask(drain).await.unwrap();
        let out = |w: &World4, i: usize| told(w, i).machines.iter().map(|m| m.out).collect::<Vec<_>>();
        w.until(20, "the drain", || (0..3).all(|i| out(&w, i) == [false, true, false])).await;
        w.until(700, "its end", || (0..3).all(|i| out(&w, i) == [false; 3])).await;

        // One that only is silent may still serve callers. The others hear whether it does.
        w.power_off(0);
        sleep_ms(300_000).await;
        assert_eq!((out(&w, 1), told(&w, 1).machines.len()), (vec![false; 3], 3));
        w.power_on(0);

        // Only some machines.
        let some =
            "addresses: [10.0.0.80], announce: {l2: {preempt: true}}, nodes: {labels: {edge: \"yes\"}}";
        w.apply(&(program("Service", "web", "web", "") + ROUTE + &entry(some))).await;
        w.until(20, "nobody fits", || told(&w, 1).machines.is_empty() && told(&w, 1).preempt).await;
        assert_eq!(told(&w, 1).addresses.len(), 1, "nobody fits, which is not the same as no address");
        let set = BTreeMap::from([("edge".to_owned(), "yes".to_owned())]);
        w.ask(ClusterRequest::Label { name: "n3".into(), set, remove: vec![] }).await.unwrap();
        w.until(20, "one fits", || told(&w, 1).machines.iter().any(|m| m.name == "n3")).await;

        w.apply(&(program("Service", "web", "web", "") + ROUTE + &entry("httpPort: 80"))).await;
        w.until(20, "no address", || told(&w, 1).addresses.is_empty()).await;
        assert!(told(&w, 1).on_purpose_empty);
    });
}
#[test]
fn status_says_where_an_address_is() {
    paused(async {
        let mut w = World4::new(3, 3).await;
        let objects = program("Service", "web", "web", "") + &with("10.0.0.80");
        w.apply(&objects).await;
        // Nobody can call yet, so this holds nothing up.
        w.ready(60, "Entry/public").await;
        assert!(w.object("Entry/public").status.digest() != Value::Null.digest());
        w.apply(&(objects + ROUTE)).await;
        for i in 0..3 {
            say(&w, i, vec![here("10.0.0.80", false, "the proxy does not answer")]);
        }
        w.until(60, "it says why", || w.why("Entry/public").contains("n1: the proxy does not answer")).await;
        let alerts = || {
            let v = w.core().db.view();
            let all = v.rows::<crate::alerts::AlertRow>("");
            all.into_iter().map(|a| a.name).filter(|n| n.starts_with("address:")).collect::<Vec<_>>()
        };
        w.until(200, "somebody hears of it", || alerts() == ["address:10.0.0.80"]).await;

        say(&w, 1, vec![here("10.0.0.80", true, "")]);
        w.ready(60, "Entry/public").await;
        let on = |w: &World4| {
            let s = w.object("Entry/public").status;
            let l = s.get("addresses").and_then(Value::as_map).cloned().unwrap_or_default();
            l["10.0.0.80"].as_text().unwrap().to_owned()
        };
        assert_eq!(on(&w), "n2");
        w.until(700, "it is over", || alerts().is_empty()).await;

        // The one that has it cannot be heard, and the others say only that they do not have it.
        say(&w, 0, vec![here("10.0.0.80", false, "")]);
        say(&w, 2, vec![here("10.0.0.80", false, "")]);
        w.nodes[1].2 = Default::default();
        sleep_ms(120_000).await;
        assert_eq!(on(&w), "n2", "nobody knows better");
        // Another one takes over.
        say(&w, 2, vec![here("10.0.0.80", true, "")]);
        w.until(60, "it has moved", || on(&w) == "n3").await;
        // The first comes back and has it too: they do not hear each other.
        w.connect(1);
        let warns = || {
            let s = w.object("Entry/public").status;
            s.get("warning").and_then(Value::as_text).unwrap_or_default().to_owned()
        };
        w.until(60, "both have it", || warns().contains("n2 and n3 have the address")).await;
    });
}
fn alerts(w: &World4) -> Vec<String> {
    let all = w.core().db.view().rows::<crate::alerts::AlertRow>("");
    all.into_iter().filter(|a| a.ended == 0).map(|a| a.name).filter(|n| n.starts_with("address:")).collect()
}
/// Found on real machines: a test that made something fail every half minute got the alert that the address is
/// nowhere, and kept it, although the address was never away for more than four seconds.
#[test]
fn short_gaps_in_a_row_are_no_long_one() {
    paused(async {
        let w = World4::new(5, 2).await;
        w.apply(&(program("Service", "web", "web", "") + ROUTE + &with("10.0.0.80"))).await;
        let has = |yes: bool| {
            say(&w, 0, vec![here("10.0.0.80", yes, if yes { "" } else { "the proxy does not answer" })]);
            say(&w, 1, vec![here("10.0.0.80", false, "")]);
        };
        has(true);
        sleep_ms(120_000).await;
        for i in 0..20 {
            has(false);
            sleep_ms(12_000).await;
            has(true);
            sleep_ms(30_000).await;
            assert_eq!(alerts(&w), Vec::<String>::new(), "gap {i}");
        }
        // One that is away for more than half of the time is told all the same.
        for _ in 0..10 {
            has(false);
            sleep_ms(40_000).await;
            has(true);
            sleep_ms(20_000).await;
        }
        assert_eq!(alerts(&w), ["address:10.0.0.80"]);
    });
}
#[test]
fn whose_messages_do_not_go_out_is_named() {
    paused(async {
        let w = World4::new(6, 2).await;
        w.apply(&(program("Service", "web", "web", "") + ROUTE + &with("10.0.0.80"))).await;
        let mute = MovingHere { but: "eth0: Operation not permitted".into(), ..here("10.0.0.80", true, "") };
        say(&w, 0, vec![mute.clone()]);
        say(&w, 1, vec![here("10.0.0.80", false, "")]);
        w.until(150, "somebody hears of it", || alerts(&w) == ["address:10.0.0.80/mute"]).await;
        let status = w.object("Entry/public").status;
        let warning = status.get("warning").and_then(Value::as_text).unwrap_or_default().to_owned();
        assert!(warning.contains("n1: eth0: Operation not permitted"), "{warning}");
        assert_eq!(told(&w, 1).machines[0].macs, [[2, 0, 0, 0, 0, 1]], "so that nobody calls it a stranger");
        // The other one has it too now: that is another trouble.
        say(&w, 1, vec![here("10.0.0.80", true, "")]);
        w.until(150, "two have it", || alerts(&w).contains(&"address:10.0.0.80/twice".into())).await;
        say(&w, 0, vec![here("10.0.0.80", false, "")]);
        w.until(700, "it is over", || alerts(&w).is_empty()).await;
    });
}
/// With BGP every machine has every address, so several are no trouble, and none is.
#[test]
fn routers_hear_of_every_machine() {
    paused(async {
        let mut w = World4::new(7, 3).await;
        // An agent that would settle it with VRRP must not hear of the addresses.
        let (mut old, life) = FakeNode::numbered(&w.m, 4, Some(w.net.clone()));
        old.hello.features.retain(|f| f != kermanich_proto::node::SPEAKS_BGP);
        w.nodes.push((old, life, Default::default()));
        w.connect(3);
        w.apply(&(program("Service", "web", "web", "") + ROUTE + &with("10.0.0.80"))).await;
        w.until(20, "VRRP on all", || (0..4).all(|i| told(&w, i).machines.len() == 4)).await;
        w.apply(&(program("Service", "web", "web", "") + ROUTE + &routed(ROUTER, "10.0.0.80"))).await;
        w.until(20, "the routers", || (0..3).all(|i| told(&w, i).bgp.is_some())).await;
        let m = told(&w, 0);
        let b = m.bgp.clone().unwrap();
        assert_eq!((b.asn, b.routers.len(), b.routers[0].asn, b.bfd), (64_512, 1, 64_601, true));
        assert_eq!(m.machines.iter().map(|m| &m.name[..]).collect::<Vec<_>>(), ["n1", "n2", "n3"]);
        w.until(20, "the old one gives up", || told(&w, 3).addresses.is_empty()).await;
        assert!(told(&w, 3).on_purpose_empty && told(&w, 3).bgp.is_none());

        for i in 0..3 {
            say(&w, i, vec![here("10.0.0.80", true, "")]);
        }
        sleep_ms(200_000).await;
        assert_eq!(alerts(&w), Vec::<String>::new(), "three have it, as they should");
        let text = |w: &World4| format!("{:?}", w.object("Entry/public").status);
        w.until(20, "all are named", || text(&w).contains("n1, n2, n3")).await;

        // One has lost its router. Callers do not notice, and somebody is told.
        let mut one = here("10.0.0.80", true, "");
        one.but = "no session with the router 10.0.0.253".into();
        say(&w, 0, vec![one]);
        say(&w, 1, vec![here("10.0.0.80", false, "it broke")]);
        w.until(150, "an alert", || alerts(&w) == ["address:10.0.0.80/router"]).await;
        assert!(text(&w).contains("n1: no session with the router 10.0.0.253"), "{}", text(&w));
        assert!(text(&w).contains("n2 announces nothing: it broke"), "{}", text(&w));

        // Nobody announces it.
        for i in 0..3 {
            say(&w, i, vec![here("10.0.0.80", false, "GoBGP is not installed")]);
        }
        w.until(150, "it is nowhere", || alerts(&w).contains(&"address:10.0.0.80".into())).await;
    });
}
