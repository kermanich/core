//! Limits of namespaces: in the plan, and again where copies are placed.
use super::{
    cluster::{World4, program},
    *,
};
use crate::{
    db::CopyRow,
    limits::{LimitRow, above},
    nodes::NodeState,
    world::sleep_ms,
};
use kermanich_proto::{
    change::ClaimKind,
    cluster::{ClusterReply, ClusterRequest, Counted, LimitView, Role},
};

fn copies(n: u32) -> String {
    format!("  copies: {n}\n")
}
async fn limit(
    c: &Core,
    namespace: &str,
    change: &[(Counted, Option<u64>)],
) -> Result<Vec<LimitView>, Fault> {
    let change = change.iter().copied().collect();
    let q = ClusterRequest::SetLimit { namespace: namespace.into(), change };
    let (tx, _rx) = mpsc::channel(16);
    match c.api.answer("root", Request::Cluster(q), &tx).await? {
        Reply::Cluster(ClusterReply::Limits(l)) => Ok(l),
        x => panic!("{x:?}"),
    }
}
fn at(namespace: &str, id: &str, objects: &str) -> Tree {
    let head = format!("target: {id}\ninstallation: e2e\nnamespace: {namespace}\n");
    Tree::from([("t/target.yaml".into(), head.into()), ("t/all.yaml".into(), objects.into())])
}
fn why(e: Refusal) -> String {
    match e {
        Refusal::Other(f) => {
            assert_eq!(f.code, "OverLimit", "{f:?}");
            f.text
        }
        e => panic!("{}", Fault::from(e).text),
    }
}
const OTHER: &str = "01k9x3m7q2v8r4t6w0y1z5abce";

#[test]
fn who_decides_about_a_limit() {
    assert_eq!(["/", "/a", "/a/b", "/a/b/c"].map(above), ["/", "/", "/a", "/a/b"]);
    paused(async {
        let c = Machine::new(1).run();
        let ask = async |who: &str, q: ClusterRequest| {
            let (tx, _rx) = mpsc::channel(16);
            c.api.answer(who, Request::Cluster(q), &tx).await.map_err(|f| f.code)
        };
        let grant = |person: &str, namespace: &str, role| ClusterRequest::Grant {
            person: person.into(),
            namespace: namespace.into(),
            role,
        };
        ask("root", grant("ann", "/", Role::Owner)).await.unwrap();
        ask("root", grant("bob", "/shop", Role::Owner)).await.unwrap();
        ask("root", grant("eve", "/shop/web", Role::Owner)).await.unwrap();
        let set = |namespace: &str| ClusterRequest::SetLimit {
            namespace: namespace.into(),
            change: BTreeMap::from([(Counted::Copies, Some(5))]),
        };
        let list = |namespace: &str| ClusterRequest::Limits { namespace: namespace.into() };
        for (who, namespace, open) in [
            ("ann", "/shop", true),
            ("ann", "/", true),
            ("bob", "/shop", false),
            ("bob", "/shop/web", true),
            ("eve", "/shop/web", false),
            ("eve", "/shop/web/x", true),
            ("eve", "/ops/x", false),
        ] {
            let r = ask(who, set(namespace)).await.map(drop);
            assert_eq!(r, if open { Ok(()) } else { Err("NotAllowed".into()) }, "{who} {namespace}");
        }
        assert!(ask("eve", list("/shop/web")).await.is_ok());
        assert_eq!(ask("eve", list("/shop")).await.unwrap_err(), "NotAllowed");
        // Only what is named changes, and the last part takes the limit with it.
        let l = limit(&c, "/shop", &[(Counted::Cpu, Some(1500))]).await.unwrap();
        let of = |l: &[LimitView], n: &str| l.iter().find(|l| l.namespace == n).map(|l| l.most.clone());
        assert_eq!(of(&l, "/shop").unwrap(), BTreeMap::from([(Counted::Cpu, 1500), (Counted::Copies, 5)]));
        let l = limit(&c, "/shop", &[(Counted::Cpu, None), (Counted::Copies, None)]).await.unwrap();
        assert_eq!((of(&l, "/shop"), of(&l, "/shop/web").is_some()), (None, true));
        assert_eq!(limit(&c, "/shop", &[(Counted::Cpu, None)]).await.unwrap_err().code, "NotFound");
        assert_eq!(limit(&c, "shop", &[(Counted::Cpu, Some(1))]).await.unwrap_err().code, "BadName");
        assert_eq!(limit(&c, "/shop", &[]).await.unwrap_err().code, "BadRequest");
    });
}
#[test]
fn limits_wait_for_the_upgrade() {
    paused(async {
        let mut m = Machine::new(1);
        m.store = MemoryStore::default();
        let f = limit(&m.run(), "/x", &[(Counted::Copies, Some(1))]).await.unwrap_err();
        assert_eq!(f.code, "UpgradeNotFinished");
        assert!(m.run().db.view().rows::<LimitRow>("").is_empty());
    });
}

#[test]
fn the_plan_says_how_much_is_too_much() {
    paused(async {
        let w = World4::new(41, 3).await;
        limit(w.core(), "/x", &[(Counted::Cpu, Some(500)), (Counted::Disk, Some(3 << 30))]).await.unwrap();
        let web = |n| program("Service", "web", "web", &copies(n));
        let plan = async |id: &str, namespace: &str, y: &str| {
            w.core().apply(&at(namespace, id, y), "t").await.map_err(why)
        };
        let e = plan(TARGET, "/x", &web(7)).await.unwrap_err();
        assert!(
            e.contains("/x may have 500m CPU") && e.contains("asks for 700m CPU: 200m CPU too much"),
            "{e}"
        );
        plan(TARGET, "/x", &web(3)).await.unwrap();
        w.ready(120, "Service/web").await;
        // A namespace below counts, whoever plans it, and one beside does not.
        let e = plan(OTHER, "/x/low", &web(3)).await.unwrap_err();
        assert!(e.contains("asks for 600m CPU: 100m CPU too much"), "{e}");
        plan("01k9x3m7q2v8r4t6w0y1z5abcf", "/xy", &web(3)).await.unwrap();
        plan(OTHER, "/x/low", &web(2)).await.unwrap();
        // Disks of numbered copies, and what one copy on each machine takes.
        let disks = "  copies: 4\n  volumes: {data: {size: 1Gi, mount: /data}}\n";
        let e = plan(TARGET, "/x", &program("StatefulService", "db", "db", disks)).await.unwrap_err();
        assert!(e.contains("asks for 4096 MiB of disk: 1024 MiB of disk too much"), "{e}");
        assert!(e.contains("100m CPU too much"), "{e}");
        let e =
            plan(TARGET, "/x", &(web(1) + &program("NodeService", "agent", "agent", ""))).await.unwrap_err();
        assert!(e.contains("asks for 600m CPU"), "{e}");

        w.until(120, "all of them", || w.on("Service/web").len() == 3 + 3 + 2).await;
        // Lower than what runs: nothing stops, less is allowed, and more is not.
        limit(w.core(), "/x", &[(Counted::Cpu, Some(300))]).await.unwrap();
        sleep_ms(600_000).await;
        assert_eq!(w.on("Service/web").len(), 3 + 3 + 2);
        let p = plan(TARGET, "/x", &web(2)).await.unwrap();
        assert!(p.notes.iter().any(|n| n.contains("since its limit was lowered")), "{:?}", p.notes);
        let e = plan(TARGET, "/x", &web(3)).await.unwrap_err();
        assert!(e.contains("200m CPU too much"), "{e}");
        // Whoever scales by itself is told how far it gets.
        limit(w.core(), "/x", &[(Counted::Cpu, Some(500))]).await.unwrap();
        let scaled = program("Service", "web", "web", "  scale: {min: 1, max: 9}\n");
        let p = plan(TARGET, "/x", &scaled).await.unwrap();
        assert!(p.notes.iter().any(|n| n.contains("leaves room for 3")), "{:?}", p.notes);
        w.fine();
    });
}

/// Copies that are not over, on every look.
fn most_at_once(w: &World4) -> (Arc<Mutex<usize>>, JoinSet<()>) {
    let (db, most, mut t) = (w.core().db.clone(), Arc::new(Mutex::new(0)), JoinSet::new());
    let m = most.clone();
    t.spawn(async move {
        loop {
            sleep_ms(20).await;
            let n = db
                .view()
                .rows::<CopyRow>("")
                .iter()
                .filter(|c| !c.is_over() && c.reason != "NodeLost")
                .count();
            let mut m = m.lock().unwrap();
            *m = n.max(*m);
        }
    });
    (most, t)
}
#[test]
fn nothing_gets_past_a_limit_where_copies_are_placed() {
    paused(async {
        let mut w = World4::new(42, 3).await;
        let web = |tag: &str, more: &str| {
            program("Service", "web", tag, &(copies(3) + "  rollout: {watch: 10s}\n" + more))
        };
        w.apply(&web("v1", "  maxDown: 1\n")).await;
        w.ready(120, "Service/web").await;
        limit(w.core(), "/", &[(Counted::Copies, Some(4))]).await.unwrap();
        // A claim is refused when it is made.
        let claim = |value| Request::Claim {
            namespace: "/x".into(),
            label: "Service/web".into(),
            kind: ClaimKind::Scale,
            value,
            for_ms: 3_600_000,
            reason: "test".into(),
        };
        let f = w.core().ask(claim(5)).await.unwrap_err();
        assert!(f.code == "OverLimit" && f.text.contains("room for 1 more"), "{f:?}");
        limit(w.core(), "/", &[(Counted::Copies, Some(3))]).await.unwrap();
        let (most, _t) = most_at_once(&w);
        let first = w.core().db.view().copies(&w.object("Service/web").id)[0].version.clone();
        // A new version at the very limit: an old copy goes first, as `maxDown` allows.
        w.apply(&web("v2", "  maxDown: 1\n")).await;
        w.until(900, "the new version", || {
            let v = w.core().db.view();
            let c = v.copies(&w.object("Service/web").id);
            c.len() == 3 && c.iter().all(|c| c.serves() && c.version != first)
        })
        .await;
        assert_eq!(*most.lock().unwrap(), 3);
        // Without `maxDown` it waits, and says what helps.
        w.apply(&web("v3", "")).await;
        w.until(300, "the reason", || w.why("Service/web").contains("/ may have 3 copies")).await;
        assert_eq!(w.on("Service/web").len(), 3);
        limit(w.core(), "/", &[(Counted::Copies, Some(4))]).await.unwrap();
        w.until(900, "it goes on", || w.object("Service/web").is_ready() && w.on("Service/web").len() == 3)
            .await;

        // A lost machine: the copy there may still run, and it does not stand in the way.
        limit(w.core(), "/", &[(Counted::Copies, Some(3))]).await.unwrap();
        w.power_off(1);
        w.until(60, "lost", || w.state(1) == NodeState::Lost).await;
        w.until(60, "replaced", || w.on("Service/web").len() == 3).await;
        w.power_on(1);
        w.until(60, "back", || w.state(1) == NodeState::Ready).await;
        // Nor does one on a machine that is emptied.
        let drain = ClusterRequest::Drain { name: "n1".into(), reason: "x".into(), for_ms: 3_600_000 };
        w.ask(drain).await.unwrap();
        w.until(300, "empty", || !w.on("Service/web").contains(&0) && w.on("Service/web").len() == 3).await;
        w.fine();
    });
}
/// Several places at once want the last room.
#[test]
fn many_starts_at_once_share_one_limit() {
    paused(async {
        for seed in 43..46 {
            let w = World4::new(seed, 3).await;
            let (most, _t) = most_at_once(&w);
            let all: String = (0..8)
                .map(|i| program("Service", &format!("s{i}"), "web", "  scale: {min: 1, max: 9}\n"))
                .collect();
            limit(w.core(), "/x", &[(Counted::Copies, Some(8))]).await.unwrap();
            w.core().apply(&at("/x", TARGET, &all), "t").await.unwrap();
            // Set below what the files need, before the copies start.
            limit(w.core(), "/x", &[(Counted::Copies, Some(5))]).await.unwrap();
            let used = || w.core().db.view().rows::<CopyRow>("").iter().filter(|c| !c.is_over()).count();
            w.until(120, "five", || used() >= 5).await;
            sleep_ms(300_000).await;
            assert!(*most.lock().unwrap() <= 8 && used() == *most.lock().unwrap(), "{used:?}", used = used());
            let l = limit(w.core(), "/x", &[(Counted::Copies, Some(8))]).await.unwrap();
            assert_eq!(l[0].taken[&Counted::Copies] as usize, used());
            assert_eq!(l[0].taken[&Counted::Cpu] as usize, used() * 100);
            w.until(300, "all of them", || used() == 8).await;
            w.fine();
        }
    });
}
#[test]
fn disks_count_until_they_are_destroyed() {
    paused(async {
        let w = World4::new(47, 1).await;
        let disk =
            |name: &str, size: &str| format!("---\nkind: Volume\nname: {name}\nspec: {{size: {size}}}\n");
        limit(w.core(), "/x", &[(Counted::Disk, Some(3 << 30))]).await.unwrap();
        w.apply(&(disk("a", "1Gi") + &disk("b", "1Gi"))).await;
        w.ready(60, "Volume/a").await;
        w.ready(60, "Volume/b").await;
        limit(w.core(), "/x", &[(Counted::Disk, Some(2 << 30))]).await.unwrap();
        let grow = w.core().apply(&at("/x", TARGET, &(disk("a", "2Gi") + &disk("b", "1Gi"))), "t").await;
        assert!(why(grow.unwrap_err()).contains("1024 MiB of disk too much"));
        // `b` goes into the trash. It still lies there, so `a` cannot have its room yet.
        w.apply(&disk("a", "1Gi")).await;
        w.apply(&disk("a", "2Gi")).await;
        w.until(300, "refused", || w.why("Volume/a").contains("1024 MiB of disk too much")).await;
    });
}
