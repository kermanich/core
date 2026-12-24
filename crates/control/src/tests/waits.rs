//! **An object whose delete waits for a permit works as if nobody had ordered it.** For all kinds there are: whoever
//! adds one adds an example of it, and then it is in this test.
use super::{cluster::World4, shop::Postgres, *};
use crate::{
    db::{CopyRow, OpKind, OpRow, Work},
    gate::Verdict,
    world::sleep_ms,
};
use kermanich_model::{Object, State};
use kermanich_proto::{engine::Effect, node::MovingHere, secrets::Hidden};

const HEAD: &str = "target: 01k9x3m7q2v8r4t6w0y1z5abcd\ninstallation: e2e\nnamespace: /shop\n\
                    aws: {account: \"123456789012\", region: eu-north-1}\n";
fn tree(objects: &str) -> Tree {
    Tree::from([("t/target.yaml".into(), HEAD.into()), ("t/all.yaml".into(), objects.into())])
}
fn everything() -> Tree {
    // The small database engine of these tests knows fewer words, and the machines are in this network.
    let all = kermanich_types::explain::examples();
    let all = all.replace("key: uri}", "key: username}").replace(", access: reader", "");
    let all = all.replace("30 4 * * *", "*/10 * * * *");
    tree(&all.replace("192.0.2.80", "10.0.0.80"))
}
/// Files that name nothing at all are refused already.
const REST: &str = "kind: Config\nname: rest\nspec: {values: {A: b}}\n";
/// For tests, because only there every kind exists. What waits is the same in production.
async fn world(seed: u64) -> World4 {
    let mut m = Machine::for_tests(seed).await;
    m.engines = vec![("postgres", Arc::new(Postgres::default()))];
    World4::of(m, 3).await
}
fn all(w: &World4) -> Vec<Object> {
    w.core().db.view().all_objects()
}
fn without_revision(x: &str) -> String {
    let mut parts = x.split("revision: ");
    let first = parts.next().unwrap_or_default().to_owned();
    parts.fold(first, |all, p| all + p.trim_start_matches(|c: char| c.is_ascii_digit()))
}
/// What the machines were told and what they run, without the numbers that only count.
fn at_work(w: &World4) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    // Runs of a schedule come and go.
    let v = w.core().db.view();
    let jobs: BTreeSet<Id> = v.of_kind("Job").into_iter().map(|j| j.id).collect();
    let runs: BTreeSet<Id> =
        v.rows::<CopyRow>("").into_iter().filter(|c| jobs.contains(&c.workload)).map(|c| c.id).collect();
    for (i, (n, ..)) in w.nodes.iter().enumerate() {
        n.see(|s| {
            for (id, c) in s.copies.iter().filter(|c| !c.1.a.workload.starts_with("Job/")) {
                let what = (c.a.workload.clone(), c.ready, c.stop, c.a.containers.len());
                out.insert(format!("{i} copy {id}"), format!("{what:?}"));
            }
            out.insert(format!("{i} volumes"), format!("{:?}", s.volumes));
            // Whoever gets only the changes has another order than whoever gets the list.
            let mut names = s.services.clone().unwrap();
            names.services.sort_by_key(|s| s.id.clone());
            out.insert(format!("{i} names"), format!("{names:?}"));
            out.insert(format!("{i} edge"), format!("{:?}", s.edge));
            out.insert(format!("{i} addresses"), format!("{:?}", s.moving));
            let mut network = s.network.clone().unwrap();
            network.copies.retain(|c| !jobs.contains(&c.workload));
            network.copies.sort_by_key(|c| c.copy.clone());
            network.allows.sort_by_key(|a| format!("{a:?}"));
            network.names.sort_by_key(|n| format!("{n:?}"));
            out.insert(format!("{i} network"), format!("{network:?}"));
        });
    }
    let mut secrets = w.core().links.placements.now();
    secrets.copies.retain(|c| !runs.contains(&c.copy));
    out.insert("secrets".into(), format!("{secrets:?}"));
    for o in all(w) {
        // The time of its last run.
        let state = if o.kind == "Job" { &Value::Null } else { &o.engine_state };
        let is = (&o.state, &o.spec, state, o.is_ready());
        out.insert(format!("object {}", o.label()), format!("{is:?}"));
    }
    out.values_mut().for_each(|x| *x = without_revision(x));
    out
}
fn same(before: &BTreeMap<String, String>, now: &BTreeMap<String, String>, when: &str) {
    let rest = |k: &&String| *k != "object Config/rest";
    for k in before.keys().chain(now.keys()).filter(rest).collect::<BTreeSet<_>>() {
        assert_eq!(before.get(k), now.get(k), "{when}: {k}");
    }
}
fn asked(w: &World4) -> Vec<OpRow> {
    let all = w.core().db.view().rows::<OpRow>("");
    all.into_iter().filter(|o| matches!(o.kind, OpKind::Permit { at: None })).collect()
}

#[test]
fn an_empty_repository_stops_nothing_until_somebody_signs() {
    paused(async {
        let mut w = world(1).await;
        w.core().apply(&everything(), "t").await.unwrap();
        let kinds: BTreeSet<String> = all(&w).into_iter().map(|o| o.kind).collect();
        // Three kinds exist only in the simulated cloud.
        let known =
            |k: &&String| kinds.contains(*k) || ["Database", "Network", "Shelf"].contains(&k.as_str());
        let forgotten: Vec<_> = kermanich_types::all().keys().filter(|k| !known(k)).collect();
        assert!(forgotten.is_empty(), "no example in definitions/examples.yaml: {forgotten:?}");
        // What a person supplies: the address of a chat, and the key of a name server.
        for (name, key) in [("chat", "url"), ("dns-key", "key")] {
            let keys = vec![(key.into(), Hidden::new("https://chat.example.com/x".into()))];
            let label = format!("Secret/{name}");
            let id = all(&w).into_iter().find(|o| o.label() == label).unwrap().id;
            w.m.courier.used.lock().unwrap().insert(id, keys.clone());
            w.core()
                .ask(Request::SetSecret { namespace: "/shop".into(), name: name.into(), keys })
                .await
                .unwrap();
        }
        let has = MovingHere {
            address: "10.0.0.80".parse().unwrap(),
            holds: true,
            why: String::new(),
            stranger: None,
            but: String::new(),
        };
        w.nodes[0].0.state.lock().unwrap().has = vec![has];
        // Not on the full minute, when a run of the schedule begins.
        sleep_ms(20 * 60_000 + 10_000).await;
        for o in all(&w).iter().filter(|o| !o.is_ready()) {
            // The add-on for AWS is not here, and nobody has captured anything.
            let why = o.condition("Ready").map(|c| c.text.clone()).unwrap_or_default();
            let known =
                why.contains("may not create AWS::") || o.kind == "TestPool" && why.contains("seeded");
            assert!(known, "{}: {why}", o.label());
        }
        let before = at_work(&w);
        let runs = || w.nodes.iter().map(|n| n.0.see(|s| s.done("Job/report"))).sum::<usize>();
        let ran = runs();

        let p = w.core().apply(&tree(REST), "t").await.unwrap();
        assert!(!p.waits_for.is_empty(), "{p:?}");
        for minutes in [0, 1, 30, 60, 120] {
            sleep_ms(minutes * 60_000 + 10_000).await;
            same(&before, &at_work(&w), &format!("after {minutes} more minutes"));
        }
        assert!(runs() >= ran + 20, "the schedule goes on: {ran} and {}", runs());
        // A new leader finds the same.
        w.start();
        sleep_ms(60_000).await;
        same(&before, &at_work(&w), "with another core");
        let v = w.core().db.view();
        for o in all(&w).iter().filter(|o| o.owner.is_none() && o.name != "rest") {
            assert!(v.work(&o.id).waits.is_some(), "{} was not ordered", o.label());
        }

        // A copy that is killed comes back, with its secrets.
        let (n, old) =
            w.nodes.iter().find_map(|n| Some((&n.0, n.0.ready("Service/shop").first()?.clone()))).unwrap();
        n.state.lock().unwrap().is_killed(&old, w.m.world.now());
        let copies = || w.nodes.iter().map(|n| n.0.ready("Service/shop").len()).sum::<usize>();
        assert_eq!(copies(), 2);
        w.until(300, "the copy is replaced", || copies() == 3).await;
        sleep_ms(60_000).await;

        // Back in the files: nothing starts again, and nobody is asked any more.
        let before = at_work(&w);
        w.core().apply(&everything(), "t").await.unwrap();
        sleep_ms(120_000).await;
        same(&before, &at_work(&w), "after the files came back");
        assert!(asked(&w).is_empty(), "{:?}", asked(&w));
        let v = w.core().db.view();
        assert!(all(&w).iter().all(|o| v.work(&o.id).waits.is_none() && o.state == State::Wanted));

        // And with signatures everything goes, in an order in which nobody misses anything.
        w.core().apply(&tree(REST), "t").await.unwrap();
        // Disks lie in the trash for a week.
        let stays = |o: &&Object| o.kind != "Volume" || o.state == State::Wanted;
        let mut signed = vec![];
        for _ in 0..60 {
            for op in asked(&w) {
                signed.push(format!("{} {}", op.label, op.step));
                w.core().approve(&op.id).await.unwrap();
            }
            sleep_ms(10 * 60_000).await;
            if all(&w).iter().filter(stays).count() == 1 {
                break;
            }
        }
        println!("{signed:#?}");
        let v = w.core().db.view();
        let one = |o: &Object| format!("{} {:?} {:?}", o.label(), o.state, crate::leave::question(&v, &o.id));
        let left: Vec<_> = all(&w).iter().filter(stays).map(one).collect();
        assert_eq!(left, ["Config/rest Wanted None"]);
    });
}

const SMALL: &str = "---
kind: Service
name: web
spec:
  copies: 2
  ports: [{name: web, port: 80, to: web}]
  uses: [{ref: Config/words, at: /etc/words}]
  pod:
    containers:
      main:
        image: r.example/web@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
        ports: {web: 80}
        resources: {cpu: 100m, memory: 100Mi}
        checks: {ready: {http: /, port: web}}
---
kind: Config
name: words
spec: {values: {A: b}}
---
kind: Route
name: web
spec: {hosts: [web.example.com], to: Service/web}
---
kind: NetworkPolicy
name: out
spec: {allow: [{from: Service/web, to: outside, port: 443, why: the payment provider}]}
---
kind: Job
name: report
spec: {pod: {containers: {main: {image: \"r.example/web@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\", args: [sleep, \"1\"]}}}}
";
async fn small(seed: u64) -> (World4, BTreeMap<String, String>) {
    let w = World4::new(seed, 1).await;
    w.core().apply(&tree(SMALL), "t").await.unwrap();
    sleep_ms(120_000).await;
    assert!(all(&w).iter().all(Object::is_ready));
    let before = at_work(&w);
    (w, before)
}
fn waiting(w: &World4) -> BTreeSet<String> {
    let v = w.core().db.view();
    all(w).iter().filter(|o| v.work(&o.id).waits.is_some()).map(Object::label).collect()
}

/// The gate counts the deletes of the last hour. The release of 2026-12-22 asked it again at every look, so once the
/// hour was over, a new leader let everything go that nobody had permitted. An open question stays open for ever, and
/// what is added to it every hour in small slices waits with it.
#[test]
fn time_is_no_permit() {
    paused(async {
        let mut w = World4::new(5, 1).await;
        let files = |small: bool, from: u32, hour: u32| {
            let mut all = if small { SMALL.to_owned() } else { String::new() };
            (from..20)
                .for_each(|i| all += &format!("---\nkind: Config\nname: k{i}\nspec: {{values: {{A: b}}}}\n"));
            tree(&(all + &format!("---\nkind: Config\nname: rest\nspec: {{values: {{A: \"{hour}\"}}}}\n")))
        };
        w.core().apply(&files(true, 0, 0), "t").await.unwrap();
        sleep_ms(120_000).await;
        let before = at_work(&w);
        let mut from = 1;
        let gone = |from: u32| 5 + from as usize;
        w.core().apply(&files(false, from, 0), "t").await.unwrap();
        for hour in 1..=48 {
            sleep_ms(50 * 60_000).await;
            if hour % 5 == 0 {
                w.start();
                sleep_ms(120_000).await;
            }
            // The first ones take a little more away each time, and the later ones only change something else.
            from += u32::from(hour <= 12);
            w.core().apply(&files(false, from, hour), "t").await.unwrap();
            sleep_ms(120_000).await;
            same(&before, &at_work(&w), &format!("in hour {hour}"));
            assert_eq!((waiting(&w).len(), all(&w).len()), (gone(from), 26), "in hour {hour}");
        }
        assert!(!asked(&w).is_empty());
        assert!(all(&w).iter().all(|o| o.state == State::Wanted));
        // Permits for all of them, and only these let them go.
        for _ in 0..5 {
            for op in asked(&w) {
                w.core().approve(&op.id).await.unwrap();
            }
            sleep_ms(120_000).await;
        }
        assert_eq!(all(&w).len(), 26 - gone(from));

        // What the limit does not stop: a few in an hour, again and again, when nothing waits. Each of these commits is
        // small, nothing of it holds data, and the gate lets it go as the files say.
        sleep_ms(61 * 60_000).await;
        w.core().apply(&files(false, from + 1, 99), "t").await.unwrap();
        sleep_ms(120_000).await;
        assert_eq!((waiting(&w).len(), all(&w).len()), (0, 26 - gone(from) - 1));
    });
}

/// Whoever says no to one of them keeps also what that one needs. Other questions stay open.
#[test]
fn who_says_no_keeps_what_belongs_to_it() {
    paused(async {
        let (w, before) = small(2).await;
        w.core().apply(&tree(REST), "t").await.unwrap();
        sleep_ms(60_000).await;
        assert_eq!(waiting(&w).len(), 5);
        let op = asked(&w).into_iter().find(|o| o.label == "Route/web").unwrap();
        w.core().ask(Request::Cancel { id: op.id }).await.unwrap();
        sleep_ms(60_000).await;
        same(&before, &at_work(&w), "after the no");
        assert_eq!(waiting(&w), ["Job/report".to_owned(), "NetworkPolicy/out".into()].into());
        // Whoever signs for the others does not touch these.
        for op in asked(&w) {
            w.core().approve(&op.id).await.unwrap();
        }
        w.until(120, "the job goes", || !all(&w).iter().any(|o| o.label() == "Job/report")).await;
        sleep_ms(60_000).await;
        let now = at_work(&w);
        assert!(
            before.iter().filter(|b| b.0.contains("copy") || b.0.contains("edge")).all(|b| now[b.0] == *b.1)
        );
        assert!(all(&w).iter().all(|o| o.state == State::Wanted));
        // The files still say that it goes, so the next plan asks again.
        w.core().apply(&tree(REST), "t").await.unwrap();
        assert_eq!(waiting(&w).len(), 3);
    });
}

/// Releases before this one stored such an object as `Retiring`, and it no longer served. The upgrade alone brings it back.
#[test]
fn an_upgrade_brings_back_what_waits() {
    paused(async {
        let (mut w, before) = small(3).await;
        w.core().apply(&tree(REST), "t").await.unwrap();
        // So long that the count of deletes is forgotten.
        sleep_ms(3 * 3_600_000).await;
        // As the older release wrote it.
        let db = w.core().db.clone();
        let v = db.view();
        let mut tx = db.tx("root");
        for o in all(&w).iter().filter(|o| v.work(&o.id).waits.is_some()) {
            tx.save(Some(o), &Object { state: State::Retiring, ..o.clone() });
            let mut k = v.work(&o.id);
            let order = k.waits.take().unwrap();
            k.restart(&order.plan, false);
            k.begun = false;
            tx.put(k);
        }
        let asks = asked(&w).len();
        w.core = None;
        db.commit(tx).await.unwrap();
        assert!(crate::traffic::edge(&db.view()).hosts.is_empty(), "so it was");
        w.start();
        w.until(60, "all are wanted again", || all(&w).iter().all(|o| o.state == State::Wanted)).await;
        sleep_ms(60_000).await;
        same(&before, &at_work(&w), "after the upgrade");
        assert_eq!((waiting(&w).len(), asked(&w).len()), (5, asks), "and the questions are still there");
        // They can be answered as before.
        for _ in 0..5 {
            for op in asked(&w) {
                w.core().approve(&op.id).await.unwrap();
            }
            sleep_ms(120_000).await;
        }
        assert_eq!(all(&w).iter().map(Object::label).collect::<Vec<_>>(), ["Config/rest"]);
    });
}

/// The older release had let parts of an object go already when it asked. They are made again.
#[test]
fn an_upgrade_makes_missing_parts_again() {
    paused(async {
        let mut s = super::shop::Shop::new(4);
        s.commit().await.unwrap();
        s.settles(300).await;
        let v = s.core().db.view();
        let find = |v: &crate::db::View, l: &str| v.named(&target_id(), l);
        let parent = find(&v, "Postgres/orders").unwrap();
        let part = find(&v, "Service/pg").unwrap();
        let mut tx = s.core().db.tx("root");
        for o in [&parent, &part] {
            tx.save(Some(o), &Object { state: State::Retiring, ..o.clone() });
            let mut k = v.work(&o.id);
            k.restart("older", false);
            tx.put(k);
        }
        let order = crate::db::Leave { plan: "older".into(), surprise: false };
        crate::driver::ask(&mut tx, &v, &part, &order, "delete", &kermanich_model::Loss::Nothing, "many");
        s.core().db.commit(tx).await.unwrap();
        s.start(i64::MAX, false);
        sleep_ms(300_000).await;
        let v = s.core().db.view();
        assert!(
            ["Postgres/orders", "Service/pg"].iter().all(|l| find(&v, l).unwrap().state == State::Wanted)
        );
        assert_eq!(s.node.ready("Service/pg").len(), 1);
        let ops: Vec<OpRow> = v.rows::<OpRow>("").into_iter().filter(|o| !o.operation).collect();
        assert_eq!(
            ops.iter().map(|o| (o.label.as_str(), o.step.as_str())).collect::<Vec<_>>(),
            [("Postgres/orders", "remove")]
        );
        s.fine();
    });
}

/// A question whose reason has gone goes with it. If one is left all the same, a permit for it does nothing.
#[test]
fn a_permit_that_comes_too_late_does_nothing() {
    paused(async {
        let (w, before) = small(6).await;
        w.core().apply(&tree(REST), "t").await.unwrap();
        sleep_ms(60_000).await;
        let key = super::approver_key();
        let ops = asked(&w);
        assert!(!ops.is_empty());
        // This makes the approver.
        assert!(w.core().approve("op-unknown").await.is_err());
        // Signed while it was needed, and sent when it is not: at once, and an hour later.
        let mut sent = vec![];
        for op in &ops {
            let r = w.core().ask(Request::Approval { id: op.id.clone() }).await.unwrap();
            let kermanich_proto::client::Reply::Approval(content) = r else { panic!() };
            let signature = kermanich_sign::sign(&content, kermanich_proto::approval::NAMESPACE, &key);
            sent.push((content, signature));
        }
        w.core().apply(&tree(SMALL), "t").await.unwrap();
        assert!(asked(&w).is_empty());
        for minutes in [0, 50, 20] {
            sleep_ms(minutes * 60_000).await;
            for (content, signature) in &sent {
                let q = Request::Approve { content: content.clone(), signature: signature.clone() };
                let e = w.core().ask(q).await.unwrap_err();
                assert!(e.text.contains("so nothing was done"), "{e:?}");
            }
            same(&before, &at_work(&w), "nothing goes");
        }

        // One that is left: written at the moment at which the reason went. Its plan is the one that the object has.
        for minutes in [0, 61] {
            let v = w.core().db.view();
            let o = v.named(&target_id(), "Service/web").unwrap();
            let order = crate::db::Leave { plan: v.work(&o.id).plan, surprise: false };
            let mut tx = w.core().db.tx("root");
            crate::driver::ask(&mut tx, &v, &o, &order, "delete", &kermanich_model::Loss::Nothing, "many");
            w.core().db.commit(tx).await.unwrap();
            sleep_ms(minutes * 60_000).await;
            let Some(op) = asked(&w).pop() else {
                assert!(minutes > 0, "the next look at the object takes it away");
                continue;
            };
            let kermanich_proto::client::Reply::Done(text) = w.core().approve(&op.id).await.unwrap() else {
                panic!()
            };
            assert!(text.contains("is not needed any more"), "{text}");
            assert!(w.core().db.view().row::<OpRow>(&op.id).is_none());
            sleep_ms(120_000).await;
            same(&before, &at_work(&w), "nothing goes");
        }
    });
}

/// Somebody takes a delete back while the same object is being asked about. One of the two writes fails, so no question
/// is left over. This has to hold as well when the object said the same before.
#[test]
fn a_question_and_its_end_never_miss_each_other() {
    paused(async {
        let (mut w, _) = small(7).await;
        let (db, driver) = (w.core().db.clone(), w.core().driver.clone());
        // Nobody else looks at it meanwhile.
        w.core = None;
        let id = db.view().named(&target_id(), "Config/words").unwrap().id;
        let open = || db.view().operations(&id);
        driver.asks(db.view(), &id, "delete").await.unwrap();
        let mut tx = db.tx("root");
        open().into_iter().for_each(|op| tx.drop_row(op));
        db.commit(tx).await.unwrap();
        // Both have read this, and the object says already that it waits.
        let (one, other) = (db.view(), db.view());
        assert!(open().is_empty() && !other.object(&id).unwrap().is_ready());
        driver.asks(one, &id, "delete").await.unwrap();
        assert_eq!(open().len(), 1);
        let old = other.object(&id).unwrap();
        let mut tx = db.tx("root");
        tx.save(Some(&old), &old);
        crate::driver::drop_stale(&mut tx, &other, &id);
        assert!(db.commit(tx).await.is_err(), "it has not seen the question");
    });
}

/// A delete that is taken back while a part of the object waits for its own permit, for every kind that has parts. Each
/// part is wanted again with its parent, whatever its class does about it, and no question is left over that somebody
/// could still sign. A new kind is here as soon as its example has parts.
#[test]
fn parts_come_back_with_their_parent() {
    paused(async {
        let w = world(8).await;
        w.core().apply(&everything(), "t").await.unwrap();
        sleep_ms(20 * 60_000).await;
        let db = &w.core().db;
        let parts = |label: &str| -> Vec<Object> {
            let v = db.view();
            let parent = all(&w).into_iter().find(|o| o.label() == label).unwrap();
            v.children(&parent.id).into_iter().filter(|p| v.owners(p).len() == 1).collect()
        };
        let ids = |list: &[Object]| list.iter().map(|o| (o.label(), o.id.clone())).collect::<BTreeSet<_>>();
        let parents: Vec<Object> = all(&w).into_iter().filter(|o| !parts(&o.label()).is_empty()).collect();
        let kinds: BTreeSet<&str> = parents.iter().map(|o| o.kind.as_str()).collect();
        assert!(kinds.contains("Postgres") && kinds.contains("StatefulService"), "{kinds:?}");
        // Whatever the class would do in which order: each part in turn waits while the parent goes.
        for label in parents.iter().map(Object::label) {
            let had = parts(&label);
            for part in &had {
                order(&w, &label, None).await;
                order(&w, &part.label(), Some("delete")).await;
                assert_eq!(asked(&w).len(), 1);
                w.core().apply(&everything(), "t").await.unwrap();
                // In the same write, and not only when the class has looked.
                let now = db.view().object(&part.id).unwrap();
                assert_eq!(now.state, State::Wanted, "{} of {label}", part.label());
                assert!(asked(&w).is_empty(), "{label}: {:?}", asked(&w));
                sleep_ms(5 * 60_000).await;
                assert!(asked(&w).is_empty(), "{label}: {:?}", asked(&w));
                assert_eq!(ids(&parts(&label)), ids(&had), "{label}: the same parts as before");
                assert!(parts(&label).iter().all(|p| p.state == State::Wanted && p.is_ready()), "{label}");
            }
        }
        // As the classes really do it. A disk can outlive its program, and then it waits alone.
        let mut waited = BTreeSet::new();
        for label in parents.iter().map(Object::label) {
            let had = parts(&label);
            order(&w, &label, None).await;
            sleep_ms(20 * 60_000).await;
            let of = |op: &OpRow| had.iter().find(|p| p.id == op.object);
            let open: Vec<Object> = asked(&w).iter().filter_map(of).cloned().collect();
            waited.extend(open.iter().map(Object::label));
            w.core().apply(&everything(), "t").await.unwrap();
            sleep_ms(20 * 60_000).await;
            assert!(asked(&w).is_empty(), "{label}: {:?}", asked(&w));
            let now = ids(&parts(&label));
            assert!(ids(&open).is_subset(&now), "{label}: {open:?} {now:?}");
            assert_eq!(now.len(), had.len(), "{label}");
            assert!(parts(&label).iter().all(|p| p.state == State::Wanted && p.is_ready()), "{label}");
        }
        assert!(!waited.is_empty(), "no part ever waited, so the second half shows nothing");
    });
}
/// The same rule once a delete has begun: a later step that was asked because of the number stays asked, also when the
/// permit for it has run out.
#[test]
fn a_step_that_was_asked_stays_asked() {
    paused(async {
        let (mut w, _) = small(9).await;
        let db = w.core().db.clone();
        w.core = None;
        let o = db.view().named(&target_id(), "Config/words").unwrap();
        let look = |now: u64| {
            let v = db.view();
            let work = Work { plan: "many".into(), ..v.work(&o.id) };
            let o = Object { state: State::Retiring, ..o.clone() };
            let no = kermanich_model::Loss::Nothing;
            crate::driver::ask_gate(&v, &[], None, &o, &work, "remove", Effect::Delete, &no, now)
        };
        let now = db.world.now();
        assert!(matches!(look(now), Verdict::Go(_)), "nobody has asked");
        let order = crate::db::Leave { plan: "many".into(), surprise: false };
        let write = async |at: Option<u64>| {
            let v = db.view();
            let mut tx = db.tx("root");
            match v.operations(&o.id).pop() {
                None => crate::driver::ask(
                    &mut tx,
                    &v,
                    &o,
                    &order,
                    "remove",
                    &kermanich_model::Loss::Nothing,
                    "too many",
                ),
                Some(op) => tx.put(OpRow { kind: OpKind::Permit { at }, ..op }),
            }
            db.commit(tx).await.unwrap();
        };
        let hour = crate::gate::PERMIT_MS;
        write(None).await;
        for later in [0, 2 * hour, 100 * hour] {
            assert_eq!(look(now + later), Verdict::NeedsPerson("too many".into()));
        }
        write(Some(now)).await;
        assert!(matches!(look(now + hour - 1), Verdict::Go(_)), "permitted");
        assert_eq!(look(now + 2 * hour), Verdict::NeedsPerson("too many".into()), "it has run out");
    });
}
/// Its delete, as if somebody had permitted it. `asks`: it waits for a permit for this step.
async fn order(w: &World4, label: &str, asks: Option<&str>) {
    let db = &w.core().db;
    let v = db.view();
    let o = all(w).into_iter().find(|o| o.label() == label).unwrap();
    let mut tx = db.tx("root");
    crate::driver::order_delete(&mut tx, &v, &o, "alone", false);
    if let Some(step) = asks {
        let order = crate::db::Leave { plan: "alone".into(), surprise: false };
        crate::driver::ask(&mut tx, &v, &o, &order, step, &kermanich_model::Loss::Nothing, "a test");
    }
    db.commit(tx).await.unwrap();
}

// ---- one signature for a whole plan ----

/// The plans that wait, as `status` shows them.
fn plans(w: &World4) -> Vec<String> {
    crate::operations::plans_that_wait(&w.core().db.view()).into_keys().collect()
}
async fn sign_plan(w: &World4, plan: &str) -> Result<Reply, Fault> {
    w.core().approve(&format!("plan-{plan}")).await
}
fn hold() -> kermanich_proto::cluster::BackupView {
    kermanich_proto::cluster::BackupView { name: "b".into(), member: "n1".into(), ..Default::default() }
}

/// An object of every kind. What was signed for is not asked about again. Parts ask in their turn, and no question comes
/// twice.
#[test]
fn one_signature_lets_a_whole_plan_go() {
    paused(async {
        let w = world(31).await;
        w.core().apply(&everything(), "t").await.unwrap();
        sleep_ms(20 * 60_000).await;
        w.core().apply(&tree(REST), "t").await.unwrap();
        let plan = plans(&w).remove(0);
        let Reply::Approval(b) = ({
            w.core().approve("nothing").await.unwrap_err();
            w.core().ask(Request::Approval { id: format!("plan-{}", &plan[..8]) }).await.unwrap()
        }) else {
            panic!()
        };
        let shown = kermanich_proto::approval::Content::decode(&b).unwrap();
        let names: BTreeSet<Id> = shown.lost.iter().map(|l| l.object.clone()).collect();
        let v = w.core().db.view();
        let waits: BTreeSet<Id> =
            all(&w).into_iter().filter(|o| v.work(&o.id).waits.is_some()).map(|o| o.id).collect();
        assert_eq!(names, waits, "it names everything that goes");
        assert!(waits.len() > 15 && shown.lost.iter().all(|l| l.namespace == "/shop"), "{shown:?}");

        sign_plan(&w, &plan[..12]).await.unwrap();
        let stays = |o: &&Object| o.kind != "Volume" || o.state == State::Wanted;
        let mut rounds: Vec<Vec<String>> = vec![];
        for _ in 0..60 {
            sleep_ms(10 * 60_000).await;
            let v = w.core().db.view();
            let again = asked(&w);
            if again.is_empty() {
                continue;
            }
            // Only parts, which nobody could be asked about before, and one more signature is enough for all of them.
            let new = |op: &OpRow| {
                !waits.contains(&op.object)
                    && v.object(&op.object).is_some_and(|o| o.state == State::Retiring)
            };
            let names: Vec<String> = again.iter().map(|op| format!("{} {}", op.label, op.step)).collect();
            assert!(again.iter().all(new), "{names:?}");
            assert!(again.iter().all(|op| op.plan == plan), "{plan} {again:?}");
            assert!(!rounds.iter().flatten().any(|n| names.contains(n)), "twice: {names:?} {rounds:?}");
            assert_eq!(plans(&w), std::slice::from_ref(&plan));
            sign_plan(&w, &plan).await.unwrap();
            assert!(asked(&w).is_empty(), "{:?}", asked(&w));
            rounds.push(names);
        }
        // The service of the database, its disk, the same disk for good, and its password.
        assert!((1..=4).contains(&rounds.len()), "{rounds:?}");
        let left: Vec<_> = all(&w).iter().filter(stays).map(Object::label).collect();
        assert_eq!(left, ["Config/rest"]);
    });
}
/// Programs from before drop what is noted about it. Each delete alone can be signed all the time.
#[test]
fn before_the_end_of_an_upgrade_nobody_signs_a_whole_plan() {
    paused(async {
        let mut m = Machine::new(35);
        // It comes with format 4, and until that is there it waits for the newest.
        m.store = kermanich_store::MemoryStore::of_format(3.min(kermanich_proto::version::FORMAT - 1));
        let w = World4::of(m, 1).await;
        w.core().apply(&tree(SMALL), "t").await.unwrap();
        sleep_ms(120_000).await;
        w.core().apply(&tree(REST), "t").await.unwrap();
        let plan = plans(&w).remove(0);
        // Whoever has the content from somewhere else gets no further.
        let c = kermanich_proto::approval::Content {
            installation: w.core().db.view().identity().unwrap(),
            operation: format!("plan-{plan}"),
            plan_hash: plan.clone(),
            lost: vec![],
            not_before: w.core().db.world.now(),
            not_after: w.core().db.world.now() + 1000,
        };
        let content = c.encode();
        let signature = kermanich_sign::sign(&content, kermanich_proto::approval::NAMESPACE, &approver_key());
        let brought = w.core().ask(Request::Approve { content, signature }).await;
        for r in [sign_plan(&w, &plan).await, brought] {
            let f = r.unwrap_err();
            assert!(f.code == "UpgradeNotFinished" && f.fix.contains("upgrade finish"), "{f:?}");
        }
        let v = w.core().db.view();
        assert!(!waiting(&w).is_empty() && all(&w).iter().all(|o| v.work(&o.id).signed.is_none()));
        for op in asked(&w) {
            w.core().approve(&op.id).await.unwrap();
        }
        w.m.store.raise_format(kermanich_proto::version::FORMAT).await.unwrap();
        w.core().db.upgrade().await.unwrap();
        for plan in plans(&w) {
            sign_plan(&w, &plan).await.unwrap();
        }
    });
}
/// Five objects, of which the config and the policy have their turn last.
#[test]
fn a_signed_plan_counts_for_nothing_else() {
    paused(async {
        let (w, before) = small(32).await;
        w.core().apply(&tree(REST), "t").await.unwrap();
        let plan = plans(&w).remove(0);
        // Too short, or another one.
        for typed in ["", &plan[..7], "0123456789abcdef"] {
            assert_eq!(sign_plan(&w, typed).await.unwrap_err().code, "NotFound", "{typed}");
        }
        // What was shown has changed before the signature came: one of them stays now.
        let key = approver_key();
        let ask = Request::Approval { id: format!("plan-{plan}") };
        let Reply::Approval(content) = w.core().ask(ask.clone()).await.unwrap() else { panic!() };
        let signature = kermanich_sign::sign(&content, kermanich_proto::approval::NAMESPACE, &key);
        let job = asked(&w).into_iter().find(|o| o.label == "Job/report").unwrap();
        w.core().ask(Request::Cancel { id: job.id }).await.unwrap();
        let late = Request::Approve { content, signature };
        let f = w.core().ask(late.clone()).await.unwrap_err();
        assert!(f.text.contains("not the same any more"), "{f:?}");
        sleep_ms(120_000).await;
        same(&before, &at_work(&w), "nothing has begun");

        // Signed, and then the files name everything again: the yes is gone with the order. The same plan asks again.
        w.core().apply(&tree(REST), "t").await.unwrap();
        for plan in plans(&w) {
            sign_plan(&w, &plan).await.unwrap();
        }
        w.core().apply(&tree(SMALL), "t").await.unwrap();
        sleep_ms(300_000).await;
        let v = w.core().db.view();
        assert!(all(&w).iter().all(|o| v.work(&o.id).signed.is_none()));
        w.core().apply(&tree(REST), "t").await.unwrap();
        sleep_ms(300_000).await;
        assert!(!asked(&w).is_empty() && all(&w).iter().all(|o| o.state == State::Wanted));
        assert!(w.core().ask(late).await.is_err(), "and the old signature is worth nothing");

        // The key of somebody who may approve nothing any more.
        for plan in plans(&w) {
            sign_plan(&w, &plan).await.unwrap();
        }
        let db = w.core().db.clone();
        let mut tx = db.tx("test");
        db.view().rows::<crate::db::ApproverRow>("").into_iter().for_each(|a| tx.drop_row(a));
        let mut left = 0;
        for mut op in db.view().rows::<OpRow>("") {
            if matches!(op.kind, OpKind::Permit { at: Some(_) }) && !op.used {
                (op.kind, left) = (OpKind::Permit { at: None }, left + 1);
                tx.put(op);
            }
        }
        db.commit(tx).await.unwrap();
        sleep_ms(300_000).await;
        assert!(left > 0 && !waiting(&w).is_empty(), "nobody who counts has signed");
    });
}
/// Signed after the backup was made, and used in the old installation. The core restored from it knows of neither.
#[test]
fn a_signature_for_a_plan_does_not_count_again_after_a_restore() {
    paused(async {
        let (w, _) = small(34).await;
        w.core().apply(&tree(REST), "t").await.unwrap();
        let id = format!("plan-{}", plans(&w).remove(0));
        // Makes somebody an approver, and does nothing else.
        w.core().approve("nothing").await.unwrap_err();
        let Reply::Approval(content) = w.core().ask(Request::Approval { id }).await.unwrap() else {
            panic!()
        };
        let from = kermanich_proto::approval::Content::decode(&content).unwrap().not_before;
        let signature = kermanich_sign::sign(&content, kermanich_proto::approval::NAMESPACE, &approver_key());
        sleep_ms(1000).await;
        // The backup is from before anybody was asked. Only the orders are in it.
        let db = w.core().db.clone();
        let mut tx = db.tx("test");
        let open = |op: &OpRow| matches!(op.kind, OpKind::Permit { .. }) && !op.used;
        db.view().rows::<OpRow>("").into_iter().filter(open).for_each(|op| tx.drop_row(op));
        db.commit(tx).await.unwrap();
        let before = waiting(&w);
        crate::backup::hold(&db, &hold()).await.unwrap();
        let v = db.view();
        let waits: Vec<Work> = v.rows::<Work>("").into_iter().filter(|w| w.waits.is_some()).collect();
        assert!(!waits.is_empty() && waits.iter().all(|w| w.since > from), "{from} {waits:?}");
        let f = w.core().ask(Request::Approve { content, signature }).await.unwrap_err();
        assert!(f.text.contains("the time in it"), "{f:?}");
        assert_eq!(waiting(&w), before, "nothing has begun");
        // A new one counts.
        for plan in plans(&w) {
            sign_plan(&w, &plan).await.unwrap();
        }
    });
}
/// Its turn comes a day and more after the signature. Then it is asked, as if nobody had signed.
#[test]
fn a_signed_plan_counts_for_a_day() {
    paused(async {
        for (hours, asks) in [(20, false), (25, true)] {
            let (w, _) = small(33).await;
            // Somebody else uses the config, so it cannot go yet.
            w.core().apply(&tree(REST), "t").await.unwrap();
            let plan = plans(&w).remove(0);
            sign_plan(&w, &plan).await.unwrap();
            let (db, id) = (w.core().db.clone(), named(&w, "Config/words"));
            // As if it had waited so long: the permit of its own question has run out, and the one for the plan has not
            // after 20 hours.
            let (then, v) = (w.m.world.now() - hours * 3_600_000, db.view());
            let mut work = v.work(&id);
            let mut tx = db.tx("test");
            work.signed.as_mut().unwrap().at = then;
            tx.put(work);
            for op in v.operations(&id) {
                assert!(matches!(op.kind, OpKind::Permit { at: Some(_) }), "{op:?}");
                tx.put(OpRow { kind: OpKind::Permit { at: Some(then) }, ..op });
            }
            db.commit(tx).await.unwrap();
            sleep_ms(600_000).await;
            let asked = asked(&w).iter().any(|op| op.label == "Config/words");
            assert_eq!(asked, asks, "after {hours} hours");
            assert_eq!(all(&w).iter().any(|o| o.label() == "Config/words"), asks, "after {hours} hours");
        }
    });
}
fn named(w: &World4, label: &str) -> Id {
    all(w).into_iter().find(|o| o.label() == label).unwrap().id
}
