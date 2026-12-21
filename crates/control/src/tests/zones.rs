//! Copies in several zones, and what follows when one is lost.
use super::{
    cluster::{World4, known, program},
    *,
};
use crate::{
    db::VolumeRow,
    loss::{Known, judge},
    nodes::NodeState,
    world::sleep_ms,
};
use kermanich_proto::cluster::ClusterRequest;

async fn label(w: &World4, i: usize, zone: Option<&str>) {
    let (set, remove) = match zone {
        Some(z) => (BTreeMap::from([("zone".to_owned(), z.to_owned())]), vec![]),
        None => (BTreeMap::new(), vec!["zone".into()]),
    };
    w.ask(ClusterRequest::Label { name: format!("n{}", i + 1), set, remove }).await.unwrap();
}
/// One letter for each machine.
async fn world(seed: u64, zones: &str) -> World4 {
    let w = World4::new(seed, zones.len() as u8).await;
    for (i, z) in zones.chars().enumerate() {
        label(&w, i, Some(&z.to_string())).await;
    }
    w
}
/// Copies by zone and by machine, where these are the zones of the machines.
fn by_zone(w: &World4, zones: &str, of: &str) -> (Vec<usize>, Vec<usize>) {
    let (mut z, mut m) = (BTreeMap::new(), vec![0; zones.len()]);
    zones.chars().for_each(|c| _ = z.entry(c).or_insert(0));
    for i in w.on(of) {
        *z.get_mut(&zones.chars().nth(i).unwrap()).unwrap() += 1;
        m[i] += 1;
    }
    (z.into_values().collect(), m)
}

// ---- when a zone counts as lost ----

/// Silent seconds of each machine, by zone.
fn in_zones(all: &[(&str, &[u64])]) -> Vec<Known> {
    let mut out = known(&all.iter().flat_map(|z| z.1.to_vec()).collect::<Vec<_>>());
    let names = all.iter().flat_map(|z| z.1.iter().map(|_| z.0));
    let others = |z: &str| all.iter().map(|o| o.0.to_owned()).filter(|o| o != z && !o.is_empty()).collect();
    for (k, z) in out.iter_mut().zip(names) {
        (k.zone, k.unseen_by) = (z.into(), others(z));
    }
    out
}
const NOW: u64 = 10_000_000;
fn states(k: &[Known]) -> String {
    let j = judge(k, NOW);
    let word = |k: &Known| match j.iter().find(|j| j.0 == k.node).map_or(k.state, |j| j.1) {
        NodeState::Ready => 'r',
        NodeState::Silent => 's',
        NodeState::Unreachable => 'u',
        NodeState::Lost => 'L',
    };
    k.iter().map(word).collect()
}
#[test]
fn when_a_zone_is_lost() {
    let (up, down): (&[u64], &[u64]) = (&[1, 1, 1], &[40, 41, 42]);
    // One of three, in turn. Its size does not matter.
    let mut k = in_zones(&[("a", down), ("b", up), ("c", up)]);
    assert_eq!(states(&k), "Lssrrrrrr");
    (k[0].state, k[0].open) = (NodeState::Lost, true);
    assert_eq!(states(&k), "Lssrrrrrr");
    k[0].open = false;
    assert_eq!(states(&k), "LLsrrrrrr");
    assert_eq!(states(&in_zones(&[("a", &[40; 5]), ("b", &[1]), ("c", &[1, 1])])), "Lssssrrr");
    // Somebody sees one of them, it still speaks, or only one other zone was asked: it is the network.
    let mut k = in_zones(&[("a", down), ("b", up), ("c", up)]);
    k[2].seen = Some(true);
    assert_eq!(states(&k), "sssrrrrrr");
    assert_eq!(states(&in_zones(&[("a", &[40, 40, 20]), ("b", up), ("c", up)])), "sssrrrrrr");
    let mut k = in_zones(&[("a", down), ("b", up), ("c", up)]);
    k.iter_mut().for_each(|k| k.unseen_by.retain(|z| z == "b"));
    assert_eq!(states(&k), "sssrrrrrr");
    // Two zones cannot tell who is cut off, and two that are away at once are too much.
    assert_eq!(states(&in_zones(&[("a", down), ("b", up)])), "sssrrr");
    assert_eq!(
        states(&in_zones(&[("a", down), ("b", down), ("c", up), ("d", up)])),
        "Lssssssrrrrrr".replace("Lssssss", "LssLss")
    );
    assert_eq!(states(&in_zones(&[("a", down), ("b", down), ("c", up)])), "LssLssrrr");
}
#[test]
fn a_fault_in_one_zone_is_counted_there() {
    let up: &[u64] = &[1; 10];
    // Two of three in one zone are more than a third of it, in a large installation too.
    assert_eq!(states(&in_zones(&[("a", &[40, 40, 1]), ("b", up), ("c", up)]))[..3], *"ssr");
    // One machine is a fault of its own, however small its zone is, and each zone has its own turn.
    let mut k = in_zones(&[("a", &[40, 1]), ("b", &[40, 1, 1, 1, 1, 1]), ("c", &[1; 9])]);
    assert_eq!(states(&k)[..3], *"LrL");
    k.iter_mut().for_each(|k| k.zone.clear());
    assert_eq!(states(&k)[..3], *"Lrs");
    // A tenth of a zone at a time.
    let mut many = vec![1; 40];
    many[..6].fill(40);
    let k = in_zones(&[("a", &many), ("b", &[40, 1, 1, 1]), ("c", up)]);
    let s = states(&k);
    assert_eq!((&s[..6], &s[40..41]), ("LLLLss", "L"));
    // Without a label it is as before.
    let k = in_zones(&[("", &[40, 40, 1, 1, 1, 1]), ("b", up)]);
    assert_eq!(states(&k)[..2], *"Ls");
}

// ---- with simulated machines ----

#[test]
fn copies_go_to_different_zones_first() {
    paused(async {
        let zones = "aaaabc";
        let w = world(61, zones).await;
        let web = |n: u32, more: &str| program("Service", "web", "web", &format!("  copies: {n}\n{more}"));
        let on = |of: &str| by_zone(&w, zones, of);
        w.apply(&web(3, "")).await;
        w.ready(120, "Service/web").await;
        assert_eq!(on("Service/web").0, [1, 1, 1]);
        // More copies than zones: evenly, and inside of a zone on different machines.
        w.apply(&web(8, "")).await;
        w.until(120, "eight", || w.on("Service/web").len() == 8).await;
        let (z, m) = on("Service/web");
        assert!(z.iter().all(|n| (2..=3).contains(n)) && m[..4].iter().all(|n| *n <= 1), "{z:?} {m:?}");
        // Fewer: from the fullest zone.
        w.apply(&web(3, "")).await;
        w.until(120, "three", || w.on("Service/web").len() == 3).await;
        assert_eq!(on("Service/web").0, [1, 1, 1]);
        // A new version is spread as well, counted for itself.
        w.apply(
            &web(3, "  rollout: {watch: 10s}\n").replace("{tag}", "x").replace("args: [web]", "args: [web2]"),
        )
        .await;
        w.ready(1200, "Service/web").await;
        w.until(1200, "three", || w.on("Service/web").len() == 3).await;
        assert_eq!(on("Service/web").0, [1, 1, 1]);
        // Whoever only wants different machines gets the emptiest ones.
        w.apply(&program("Service", "flat", "flat", "  copies: 6\n  spread: machine\n")).await;
        w.until(120, "six", || w.on("Service/flat").len() == 6).await;
        assert_eq!(on("Service/flat").1, [1; 6]);
        w.fine();
    });
}
#[test]
fn a_lost_zone_is_replaced_and_filled_again() {
    paused(async {
        let zones = "aabbcc";
        let mut w = world(62, zones).await;
        let strict = "  copies: 3\n  requires: {survives: zone}\n";
        let db = "  copies: 3\n  spread: zone\n  volumes: {data: {size: 1Gi, mount: /data}}\n";
        w.apply(
            &(program("Service", "web", "web", "  copies: 6\n")
                + &program("Service", "api", "api", strict)
                + &program("StatefulService", "db", "db", db)),
        )
        .await;
        for l in ["Service/web", "Service/api", "StatefulService/db"] {
            w.ready(200, l).await;
            assert!(by_zone(&w, zones, l).0.iter().all(|n| *n == by_zone(&w, zones, l).0[0]), "{l}");
        }
        let disks = || {
            let all = w.core().db.view().rows::<VolumeRow>("");
            all.into_iter().map(|r| r.node).collect::<BTreeSet<_>>()
        };
        let before = disks();
        w.power_off(2);
        w.power_off(3);
        w.until(120, "both lost", || w.state(2) == NodeState::Lost && w.state(3) == NodeState::Lost).await;
        // The strict one as well: only zones that live count.
        w.until(120, "replaced", || w.on("Service/web").len() == 6 && w.on("Service/api").len() == 3).await;
        assert_eq!(by_zone(&w, zones, "Service/web").0, [3, 0, 3]);
        // What has a disk waits for it.
        sleep_ms(1_200_000).await;
        assert_eq!(by_zone(&w, zones, "StatefulService/db").0, [1, 0, 1]);
        w.power_on(2);
        w.power_on(3);
        w.until(60, "back", || w.state(2) == NodeState::Ready && w.state(3) == NodeState::Ready).await;
        w.ready(120, "StatefulService/db").await;
        w.until(3600, "even again", || {
            by_zone(&w, zones, "Service/web").0 == [2, 2, 2]
                && by_zone(&w, zones, "Service/api").0 == [1, 1, 1]
        })
        .await;
        // Then it is quiet, and no disk has moved.
        sleep_ms(120_000).await;
        let started = || w.nodes.iter().map(|n| n.0.see(|s| s.started)).sum::<usize>();
        let n = started();
        sleep_ms(3_600_000).await;
        assert_eq!((started(), w.nodes.len()), (n, 6));
        assert_eq!(before.len(), 3);
        w.fine();
    });
}
/// A broken link to a zone looks the same from here, but its neighbours see it.
#[test]
fn a_zone_that_is_only_cut_off_keeps_its_copies() {
    paused(async {
        let mut w = world(63, "aabbcc").await;
        w.apply(&program("Service", "web", "web", "  copies: 6\n")).await;
        w.ready(200, "Service/web").await;
        w.cut(2);
        w.cut(3);
        sleep_ms(1_200_000).await;
        assert_eq!((w.state(2), w.state(3)), (NodeState::Silent, NodeState::Silent));
        assert_eq!(w.on("Service/web"), [0, 1, 2, 3, 4, 5]);
    });
}
#[test]
fn what_must_survive_a_zone_does_not_give_way() {
    paused(async {
        // Zone b has one small machine.
        let zones = "aab";
        let w = world(64, zones).await;
        let web = |n: u32, survives: &str, memory: &str| {
            program(
                "Service",
                "web",
                "web",
                &format!("  copies: {n}\n  requires: {{survives: {survives}}}\n"),
            )
            .replace("100Mi", memory)
        };
        let refused = async |y: &str| match w.core().apply(&files(y), "t").await {
            Err(e) => Fault::from(e).text,
            Ok(_) => panic!("it was accepted"),
        };
        assert!(refused(&web(1, "zone", "100Mi")).await.contains("needs at least 2 copies"));
        w.core().apply(&files(&web(4, "zone", "3Gi")), "t").await.unwrap();
        w.until(120, "as many as fit evenly", || w.on("Service/web").len() >= 3).await;
        sleep_ms(300_000).await;
        // 8 GiB on each machine: two in zone b, and a third one would fit in a only.
        let n = by_zone(&w, zones, "Service/web").0;
        assert!(n == [2, 2] || n == [3, 2], "{n:?}");
        w.core().apply(&files(&web(6, "zone", "3Gi")), "t").await.unwrap();
        w.until(300, "the reason", || w.why("Service/web").contains("`survives: zone` needs it in zone b"))
            .await;
        assert_eq!(by_zone(&w, zones, "Service/web").0, [3, 2], "{}", w.why("Service/web"));
        // The same copies as a wish.
        let wish = program("Service", "web", "web", "  copies: 6\n").replace("100Mi", "3Gi");
        w.core().apply(&files(&wish), "t").await.unwrap();
        w.until(300, "all six", || w.on("Service/web").len() == 6).await;

        // Without zones there is nothing to promise.
        for i in 0..3 {
            label(&w, i, None).await;
        }
        let text = refused(&web(3, "zone", "100Mi")).await;
        assert!(text.contains("needs machines in two zones, and there are 0"), "{text}");
        // Never all on one machine.
        w.core().apply(&files(&web(2, "machine", "100Mi")), "t").await.unwrap();
        w.until(1200, "two", || w.on("Service/web").len() == 2 && w.object("Service/web").is_ready()).await;
        let on = w.on("Service/web");
        assert_ne!(on[0], on[1]);
    });
}
fn files(objects: &str) -> Tree {
    let head = format!("target: {TARGET}\ninstallation: e2e\nnamespace: /x\n");
    Tree::from([("t/target.yaml".into(), head.into()), ("t/all.yaml".into(), objects.into())])
}
