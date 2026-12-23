//! Who may attach a `Route` to the `Entry`, and who has a host. `spec4.md`, section 22.
use super::{cluster::*, *};
use crate::{
    db::{OpKind, OpRow},
    routes, traffic,
    world::sleep_ms,
};
use kermanich_model::{Answer, Value};

fn entry(allow: &str) -> String {
    format!("---\nkind: Entry\nname: public\nspec: {{{allow}}}\n")
}
fn route(name: &str, host: &str, rules: &str) -> String {
    format!("---\nkind: Route\nname: {name}\nspec: {{hosts: [{host}], {rules}}}\n")
}
const WEB: &str = "to: Service/web";
/// The files of one team: a target of its own with a namespace of its own.
fn team(i: usize, namespace: &str, objects: &str) -> (Tree, String) {
    let folder = format!("targets/t{i}");
    let head = format!("target: 01k9x3m7q2v8r4t6w0y1z5ab0{i}\ninstallation: e2e\nnamespace: {namespace}\n");
    let files = [
        (format!("{folder}/target.yaml"), head.into_bytes()),
        (format!("{folder}/all.yaml"), objects.as_bytes().to_vec()),
    ];
    (Tree::from(files), folder)
}
fn web() -> String {
    program("Service", "web", "web:1", "")
}
async fn applies(w: &World4, t: &(Tree, String)) -> Plan {
    // The age of a route counts, and here time passes only when somebody waits.
    sleep_ms(1000).await;
    match w.core().apply(&t.0, &t.1).await {
        Ok(p) => p,
        Err(e) => panic!("{e:?}"),
    }
}
async fn refuses(w: &World4, t: &(Tree, String), says: &str) {
    let r = w.core().apply(&t.0, &t.1).await.map(drop);
    let Err(e) = r else { panic!("nobody refused it: {says}") };
    assert!(format!("{e:?}").contains(says), "{says}: {e:?}");
}
/// Hosts that the core sends to the proxies.
/// What waits for a person.
fn asked(w: &World4) -> Vec<OpRow> {
    let ops = w.core().db.view().rows::<OpRow>("").into_iter();
    ops.filter(|o| o.kind == OpKind::Permit { at: None }).collect()
}
/// Signs that, and says what it was.
async fn signs(w: &World4) -> Vec<String> {
    sleep_ms(2_000).await;
    let mut out = vec![];
    for op in asked(w) {
        w.core().approve(&op.id).await.unwrap();
        out.push(format!("{} {}", op.label, op.step));
    }
    sleep_ms(2_000).await;
    out
}
/// Signs a delete, and waits until it is done.
async fn permits(w: &World4, label: &str) {
    assert!(signs(w).await.iter().any(|s| s.starts_with(label)));
    w.until(120, "it goes", || !w.core().db.view().all_objects().iter().any(|o| o.label() == label)).await;
}
fn served(w: &World4) -> Vec<String> {
    let mut all: Vec<String> =
        traffic::edge(&w.core().db.view()).hosts.into_iter().flat_map(|h| h.hosts).collect();
    all.sort();
    all
}
fn says(w: &World4, namespace: &str, label: &str) -> (bool, String) {
    let v = w.core().db.view();
    let ns = v.namespace_at(namespace).unwrap().id;
    let o = v.named(&ns, label).unwrap();
    let Some(c) = o.condition("Ready").cloned() else { return (false, "nothing yet".into()) };
    (c.answer == Answer::Yes, c.text)
}

#[test]
fn only_those_on_the_list_attach() {
    paused(async {
        let w = World4::new(1, 1).await;
        let (shop, other) =
            (web() + &route("web", "shop.example.com", WEB), web() + &route("web", "x.example.com", WEB));
        applies(&w, &team(1, "/x", &entry("allow: [/shop]"))).await;
        applies(&w, &team(2, "/shop/eu", &shop)).await;
        // The end of a name is not the end of a namespace.
        refuses(
            &w,
            &team(3, "/shopping", &other),
            "Entry/public does not let /shopping in. Its `allow` has /shop",
        )
        .await;
        assert_eq!(served(&w), ["shop.example.com"]);
        let e = traffic::edge(&w.core().db.view());
        assert_eq!(e.allow, Some(vec!["/shop".to_owned()]));
        assert_eq!(
            e.hosts[0].rules[0].namespace.as_deref(),
            Some("/shop/eu"),
            "for the agent, which checks it too"
        );
        // An empty list is an answer. No list is another one.
        let p = applies(&w, &team(1, "/x", &entry("allow: []"))).await;
        assert!(
            p.notes.iter().any(|n| n.contains("Route/web in /shop/eu stops serving shop.example.com")),
            "{p:?}"
        );
        // Half of what that team has, so it waits for a person like a delete of that size.
        assert_eq!(served(&w), ["shop.example.com"]);
        assert_eq!(signs(&w).await, ["Entry/public allow"]);
        assert!(served(&w).is_empty());
        refuses(&w, &team(3, "/shopping", &other), "has nobody").await;
        applies(&w, &team(1, "/x", &entry(""))).await;
        applies(&w, &team(3, "/shopping", &other)).await;
        assert_eq!(served(&w), ["shop.example.com", "x.example.com"]);
        assert_eq!(traffic::edge(&w.core().db.view()).allow, None);
        for (bad, why) in
            [("shop", "`shop` is no namespace"), ("/shop/", "is no namespace"), ("//a", "is no namespace")]
        {
            refuses(&w, &team(1, "/x", &entry(&format!("allow: [{bad}]"))), why).await;
        }
        let p = applies(&w, &team(1, "/x", &entry("allow: [/, /shp]"))).await;
        assert!(
            p.notes.iter().any(|n| n.contains("names /shp, and there is no such namespace yet")),
            "{p:?}"
        );
    });
}

/// It was there before the list. Nobody is cut off before the plan with the list is applied, and that plan says who.
#[test]
fn a_list_that_comes_later() {
    paused(async {
        let w = World4::new(1, 1).await;
        let files = |host: &str, more: &str| team(2, "/old", &(web() + &route("web", host, WEB) + more));
        applies(&w, &files("old.example.com", "")).await;
        w.until(300, "it is served", || says(&w, "/old", "Route/web").0).await;
        let (list, folder) = team(1, "/x", &entry("allow: [/shop]"));
        let loaded = load(&list, &folder).unwrap();
        let Ok(p) = w.core().planner.plan(&loaded, &from(&folder)).await else { panic!() };
        let note = "Route/web in /old stops serving old.example.com: Entry/public does not let /old in. Its `allow` has /shop";
        assert!(p.notes.contains(&note.to_owned()), "{p:?}");
        sleep_ms(60_000).await;
        assert_eq!(served(&w), ["old.example.com"]);

        applies(&w, &(list, folder)).await;
        assert_eq!(served(&w), ["old.example.com"]);
        assert_eq!(signs(&w).await, ["Entry/public allow"]);
        assert!(served(&w).is_empty());
        w.until(120, "it says why", || {
            let (ready, why) = says(&w, "/old", "Route/web");
            !ready && why.contains("does not let /old in")
        })
        .await;
        // The team can go on with everything else, but not with this route.
        applies(&w, &files("old.example.com", &program("Service", "more", "web:1", ""))).await;
        refuses(&w, &files("new.example.com", ""), "does not let /old in").await;
        // Whoever is not served keeps nothing from others.
        applies(&w, &team(3, "/shop", &(web() + &route("web", "old.example.com", WEB)))).await;
        assert_eq!(served(&w), ["old.example.com"]);
        // Let in again, the older one gets its host back. The plan names who loses it.
        let p = applies(&w, &team(1, "/x", &entry("allow: [/shop, /old]"))).await;
        let note =
            "Route/web in /shop stops serving old.example.com: old.example.com belongs to Route/web in /old";
        assert!(p.notes.iter().any(|n| n.starts_with(note)), "{p:?}");
        assert_eq!(signs(&w).await, ["Entry/public allow"], "it is half of what that team has");
        assert_eq!(served(&w), ["old.example.com"]);
        w.until(120, "one of them serves, and the other one says who", || {
            let (a, b) = (says(&w, "/old", "Route/web"), says(&w, "/shop", "Route/web"));
            a.0 && !b.0 && b.1.contains("old.example.com belongs to Route/web in /old, which does not `share` it with /shop. The older one has it")
        })
        .await;
    });
}

/// Older releases stored `allow` and never read it. Neither the upgrade nor a backup from then cuts anybody off: the
/// store is as the older release wrote it, and then a new core starts with it.
#[test]
fn a_list_that_an_older_release_stored() {
    paused(async {
        let mut w = World4::new(1, 1).await;
        let team_of = |i, ns: &str, host: &str| team(i, ns, &(web() + &route("web", host, WEB)));
        let old = team_of(2, "/old", "old.example.com");
        applies(&w, &old).await;
        applies(&w, &team_of(3, "/shop", "shop.example.com")).await;
        let both = ["old.example.com", "shop.example.com"];
        let list = team(1, "/x", &entry("allow: [/shop]"));
        applies(&w, &team(1, "/x", &entry(""))).await;
        w.until(300, "both are served", || {
            says(&w, "/old", "Route/web").0 && says(&w, "/shop", "Route/web").0
        })
        .await;
        // As the older release wrote it: the list in the spec, and no trace of a plan that has put it in force.
        let db = &w.core().db;
        let v = db.view();
        let e = routes::entry(&v).unwrap();
        let mut stored = e.clone();
        crate::builtin::set(&mut stored.spec, "allow", Value::List(vec![Value::text("/shop")]));
        stored.engine_state = Value::Null;
        let mut tx = db.tx("root");
        tx.save(Some(&e), &stored);
        db.commit(tx).await.unwrap();
        w.start();
        sleep_ms(120_000).await;
        assert_eq!(served(&w), both);
        assert_eq!(traffic::edge(&w.core().db.view()).allow, None);
        assert!(says(&w, "/old", "Route/web").0);
        let note = |w: &World4| {
            let o = routes::entry(&w.core().db.view()).unwrap();
            o.status.get("allow").and_then(Value::as_text).unwrap_or_default().to_owned()
        };
        let waits = "`allow` is not in force yet. It would take 1 out: Route/web in /old. Apply Entry/public to put it in force";
        w.until(120, "the Entry says so", || note(&w) == waits).await;

        // Who is there can go on changing, also this route. New ones have to be on the list.
        applies(&w, &team_of(2, "/old", "older.example.com")).await;
        refuses(&w, &team_of(4, "/new", "new.example.com"), "does not let /new in").await;
        let both = ["older.example.com", "shop.example.com"];
        assert_eq!(served(&w), both);

        // The same file again is a change this time, and names who goes.
        let loaded = load(&list.0, &list.1).unwrap();
        let Ok(p) = w.core().planner.plan(&loaded, &from(&list.1)).await else { panic!() };
        assert_eq!(p.lines.iter().map(|l| l.path.as_str()).collect::<Vec<_>>(), ["allow"]);
        assert!(
            p.notes.iter().any(|n| n.starts_with("Route/web in /old stops serving older.example.com")),
            "{p:?}"
        );
        assert_eq!(served(&w), both, "a plan changes nothing");
        applies(&w, &list).await;
        assert_eq!(served(&w), both);
        assert_eq!(signs(&w).await, ["Entry/public allow"]);
        assert_eq!(served(&w), ["shop.example.com"]);
        w.until(120, "nothing is left to say", || note(&w).is_empty()).await;
        // It stays in force, and there is nothing more to apply.
        w.start();
        assert_eq!(served(&w), ["shop.example.com"]);
        let Ok(p) = w.core().planner.plan(&loaded, &from(&list.1)).await else { panic!() };
        assert!(p.lines.is_empty(), "{p:?}");
    });
}

/// The brake for deletes counts here too: 1 of 10 objects of a team goes, 3 of 10 wait for a signature.
#[test]
fn a_list_that_takes_many_out_waits_for_a_person() {
    paused(async {
        let mut w = World4::new(1, 1).await;
        let more = |n: usize| {
            let c = |i| format!("---\nkind: Config\nname: c{i}\nspec: {{values: {{A: b}}}}\n");
            (0..n).map(c).collect::<String>()
        };
        let few = web() + &route("web", "few.example.com", WEB) + &more(8);
        let many = ["a", "b", "c"].map(|n| route(n, &format!("{n}.example.com"), WEB)).concat();
        applies(&w, &team(2, "/few", &few)).await;
        applies(&w, &team(3, "/many", &(web() + &many + &more(6)))).await;
        let list = |l: &str| team(1, "/x", &entry(&format!("allow: [{l}]")));
        let all = ["a.example.com", "b.example.com", "c.example.com", "few.example.com"];
        applies(&w, &list("/few, /many")).await;
        assert_eq!(served(&w), all);

        applies(&w, &list("/many")).await;
        assert_eq!(served(&w), all[..3], "one of ten needs nobody");
        applies(&w, &list("/few, /many")).await;

        let p = applies(&w, &list("/few")).await;
        let [ask] = &p.waits_for[..] else { panic!("{p:?}") };
        assert!(ask.loses[0].starts_with("`allow` would take 3 of 10 objects of one target out"), "{ask:?}");
        sleep_ms(2 * 3_600_000).await;
        assert_eq!(served(&w), all, "also when nobody looks for hours");
        assert_eq!(asked(&w)[0].id, ask.id);
        let e = routes::entry(&w.core().db.view()).unwrap();
        let says = e.status.get("allow").and_then(Value::as_text).unwrap_or_default().to_owned();
        assert!(says.ends_with(&format!("kermanich approve {}", ask.id)), "{says}");
        // New ones are kept out already.
        refuses(
            &w,
            &team(4, "/new", &(web() + &route("web", "new.example.com", WEB))),
            "does not let /new in",
        )
        .await;
        // The same files once more ask nothing new, and neither does a new leader.
        let p = applies(&w, &list("/few")).await;
        assert!(p.lines.is_empty(), "{p:?}");
        w.start();
        sleep_ms(60_000).await;
        assert_eq!(asked(&w).iter().map(|o| &o.id).collect::<Vec<_>>(), [&ask.id]);
        assert_eq!(served(&w), all);

        // Somebody says no. The next plan with that list asks again, and another list ends the question.
        w.core().ask(Request::Cancel { id: ask.id.clone() }).await.unwrap();
        sleep_ms(60_000).await;
        assert!(asked(&w).is_empty());
        assert_eq!(served(&w), all);
        applies(&w, &list("/few")).await;
        sleep_ms(2_000).await;
        assert_eq!(asked(&w).len(), 1);
        applies(&w, &list("/few, /many")).await;
        sleep_ms(2_000).await;
        assert!(asked(&w).is_empty(), "{:?}", asked(&w));
        assert_eq!(served(&w), all);

        applies(&w, &list("/few")).await;
        assert_eq!(signs(&w).await, ["Entry/public allow"]);
        assert_eq!(served(&w), all[3..]);
        assert!(asked(&w).is_empty());
    });
}

/// The usual case: one host, and each part of it in a file of its own.
#[test]
fn one_host_with_several_routes() {
    paused(async {
        let w = World4::new(1, 1).await;
        let api =
            "rules: [{match: {path: /api/}, to: Service/api}, {match: {path: /health}, to: Service/api}]";
        let both = |api: &str| {
            let two = web() + &program("Service", "api", "api:1", "");
            team(
                1,
                "/shop",
                &(two
                    + &route("web", "shop.example.com, www.example.com", WEB)
                    + &route("api", "shop.example.com", api)),
            )
        };
        applies(&w, &both(api)).await;
        w.until(300, "both are served", || {
            says(&w, "/shop", "Route/web").0 && says(&w, "/shop", "Route/api").0
        })
        .await;
        let e = traffic::edge(&w.core().db.view());
        // An agent takes a host only once, so its rules come together. The agent puts the longest path first.
        let all: Vec<_> = e
            .hosts
            .iter()
            .map(|h| (h.hosts.join(" "), h.rules.iter().map(|r| r.path.as_str()).collect::<Vec<_>>()))
            .collect();
        assert_eq!(
            all,
            [
                ("shop.example.com".to_owned(), vec!["/", "/api/", "/health"]),
                ("www.example.com".to_owned(), vec!["/"])
            ]
        );
        assert_eq!(e.hosts[0].route.split(',').count(), 2);
        assert_ne!(e.hosts[0].rules[0].service, e.hosts[0].rules[1].service);
        assert_eq!(e.hosts[0].rules[0].namespace, None, "nothing new for an agent from before");
        // The same path twice is a mistake, and so are two answers to plain HTTP.
        refuses(
            &w,
            &both("rules: [{to: Service/api}]"),
            "shop.example.com/ is already served by Route/web in /shop",
        )
        .await;
        refuses(&w, &both(&format!("{api}, http: serve")), "A host has one answer").await;
        // One of them goes, and the other one stays as it was.
        applies(&w, &team(1, "/shop", &(web() + &route("web", "shop.example.com, www.example.com", WEB))))
            .await;
        // One of four objects is much, so somebody has to say yes. Until then both serve.
        assert_eq!(traffic::edge(&w.core().db.view()).hosts[0].rules.len(), 3);
        permits(&w, "Route/api").await;
        assert_eq!(traffic::edge(&w.core().db.view()).hosts[0].rules.len(), 1);
        assert_eq!(served(&w), ["shop.example.com", "www.example.com"]);
        assert_eq!(traffic::edge(&w.core().db.view()).hosts.len(), 1);
    });
}

/// The one who has the host decides who else may have a part of it.
#[test]
fn a_host_is_shared_with_another_team() {
    paused(async {
        let w = World4::new(1, 1).await;
        let mine = |more: &str| {
            team(1, "/shop", &(web() + &route("web", "shop.example.com", &format!("{WEB}{more}"))))
        };
        let pay = |path: &str| {
            let rules = format!("rules: [{{match: {{path: {path}}}, to: Service/web}}]");
            team(2, "/pay/eu", &(web() + &route("pay", "shop.example.com", &rules)))
        };
        applies(&w, &mine("")).await;
        let why = "shop.example.com belongs to Route/web in /shop, which does not `share` it with /pay/eu";
        refuses(&w, &pay("/pay/"), why).await;
        applies(&w, &mine(", share: [/pay]")).await;
        refuses(&w, &pay("/"), "shop.example.com/ is already served by Route/web in /shop").await;
        applies(&w, &pay("/pay/")).await;
        w.until(300, "it is served", || says(&w, "/pay/eu", "Route/pay").0).await;
        assert_eq!(traffic::edge(&w.core().db.view()).hosts[0].rules.len(), 2);
        refuses(
            &w,
            &team(3, "/other", &(web() + &route("web", "shop.example.com", WEB))),
            "does not `share` it with /other",
        )
        .await;
        // Taken back: the plan says who stops, and nobody is refused for it.
        let p = applies(&w, &mine("")).await;
        assert!(
            p.notes.iter().any(|n| n.starts_with("Route/pay in /pay/eu stops serving shop.example.com")),
            "{p:?}"
        );
        assert_eq!(traffic::edge(&w.core().db.view()).hosts[0].rules.len(), 1);
        w.until(120, "it says why", || says(&w, "/pay/eu", "Route/pay").1.contains("does not `share` it"))
            .await;
        // The owner goes. Whoever is left has the host.
        applies(&w, &team(1, "/shop", &web())).await;
        permits(&w, "Route/web").await;
        w.until(120, "it serves alone", || says(&w, "/pay/eu", "Route/pay").0).await;
        refuses(&w, &mine(""), "belongs to Route/pay in /pay/eu").await;
        refuses(&w, &mine(", share: [pay]"), "`pay` is no namespace").await;
    });
}

/// Two plans at the same moment, or files from before the rules. The older one serves, all others go on, and an agent
/// that still finds something wrong says it of that route only.
#[test]
fn what_got_in_all_the_same() {
    paused(async {
        let w = World4::new(1, 1).await;
        applies(&w, &team(1, "/a", &(web() + &route("web", "a.example.com", WEB)))).await;
        applies(&w, &team(2, "/b", &(web() + &route("web", "b.example.com", WEB)))).await;
        applies(&w, &team(3, "/c", &(web() + &route("web", "c.example.com", WEB)))).await;
        let change = async |ns: &str, host: &str| {
            let db = &w.core().db;
            let v = db.view();
            let old = v.named(&v.namespace_at(ns).unwrap().id, "Route/web").unwrap();
            let mut o = old.clone();
            crate::builtin::set(&mut o.spec, "hosts", Value::List(vec![host.into()]));
            let mut tx = db.tx("test");
            tx.save(Some(&old), &o);
            db.commit(tx).await.unwrap();
        };
        change("/b", "a.example.com").await;
        assert_eq!(served(&w), ["a.example.com", "c.example.com"]);
        w.until(120, "it says who has it", || {
            says(&w, "/b", "Route/web").1.contains("belongs to Route/web in /a")
        })
        .await;
        change("/b", "not a host").await;
        assert_eq!(served(&w), ["a.example.com", "c.example.com"]);
        let (good, out) = routes::attached(&w.core().db.view());
        assert_eq!((good.len(), out.len()), (2, 1));
    });
}

#[test]
fn nobody_takes_a_host_from_another() {
    paused(async {
        let w = World4::new(1, 1).await;
        let to = |i, ns: &str, host: &str, rules: &str| team(i, ns, &(web() + &route("web", host, rules)));
        applies(&w, &to(1, "/a", "a.example.com", WEB)).await;
        applies(&w, &to(2, "/b", "\"*.b.example.com\"", WEB)).await;
        let login = "rules: [{match: {path: /login}, to: Service/web}]";
        for (host, rules, why) in [
            ("a.example.com", WEB, "a.example.com belongs to Route/web in /a, which does not `share` it"),
            ("A.Example.com", WEB, "a.example.com belongs to Route/web in /a"),
            // A path is not less than a host: that is how one takes the login page of another.
            ("a.example.com", login, "a.example.com belongs to Route/web in /a"),
            (
                "x.b.example.com",
                WEB,
                "x.b.example.com is below *.b.example.com, which belongs to Route/web in /b and is not shared with /c",
            ),
            // These would make the proxies refuse the routes of everybody.
            ("shop_1.example.com", WEB, "is no host name"),
            ("c.example.com, C.example.com", WEB, "has c.example.com twice"),
            ("c.example.com", "rules: [{match: {path: x}, to: Service/web}]", "`x` is no path"),
            ("c.example.com", "rules: [{match: {path: \"/a?b\"}, to: Service/web}]", "`/a?b` is no path"),
            ("c.example.com", "rules: [{match: {path: /a//}, to: Service/web}]", "`/a//` is no path"),
            ("c.example.com", "rules: [{to: Service/web}, {to: Service/web}]", "has the path / twice"),
        ] {
            refuses(&w, &to(3, "/c", host, rules), why).await;
        }
        assert_eq!(served(&w), ["*.b.example.com", "a.example.com"]);
        // Below its own wildcard a team does as it likes.
        let two = web() + &route("web", "\"*.b.example.com\"", WEB) + &route("one", "x.b.example.com", WEB);
        applies(&w, &team(2, "/b", &two)).await;
        // Free again once the first one has given it up.
        applies(&w, &to(1, "/a", "a2.example.com", WEB)).await;
        applies(&w, &to(3, "/c", "a.example.com", WEB)).await;
        refuses(&w, &to(1, "/a", "a.example.com", WEB), "a.example.com belongs to Route/web in /c").await;
        assert_eq!(served(&w), ["*.b.example.com", "a.example.com", "a2.example.com", "x.b.example.com"]);
    });
}
