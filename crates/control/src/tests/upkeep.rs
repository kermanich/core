//! What follows from broken hardware, and above all what does not.
use super::{
    cluster::{World4, program},
    *,
};
use crate::{
    nodes::MachineRow,
    upkeep::{Crew, ME, Member, UpkeepRow},
    world::sleep_ms,
};
use kermanich_proto::{
    care::*,
    cluster::{ClusterReply, ClusterRequest, Grade, HealthView},
};

/// The members of the store, as a test wants them.
#[derive(Default)]
pub struct Crew3 {
    pub members: Mutex<Vec<Member>>,
}
impl Crew for Crew3 {
    fn members(&self) -> Vec<Member> {
        self.members.lock().unwrap().clone()
    }
    fn hand_over(&self) -> BoxFuture<'_, ()> {
        let mut all = self.members.lock().unwrap();
        if let Some(i) = all.iter().position(|m| m.leads) {
            let n = all.len();
            all[i].leads = false;
            all[(i + 1) % n].leads = true;
        }
        Box::pin(async {})
    }
}
const S: u64 = 1_000;
const M: u64 = 60 * S;

fn well() -> Hardware {
    let none = Corrected { all: 0, module: "A1".into(), most: 0 };
    let memory = Memory { corrected: Measured::Known(none), uncorrected: 0, lost: 0, checks: 0 };
    let state = DiskState { at: u64::MAX, worn: Some(3), spare: Some((100, 10)), ..DiskState::default() };
    let disk = |n: &str| Disk {
        name: n.into(),
        model: "FAST".into(),
        serial: "S1".into(),
        state: Measured::Known(state.clone()),
        known: true,
        errors: 0,
    };
    Hardware {
        at: 0,
        memory: Measured::Known(memory),
        disks: vec![disk("sda"), disk("sdb")],
        heat: Measured::Known(Heat { sensor: "cpu".into(), now: 50_000, limit: Some(100_000), slowed: 0 }),
        ports: vec![Port { name: "eth0".into(), carrier: true, known: true, bond: None }],
    }
}
/// From now on machine `i` says this about its hardware.
fn says(w: &World4, i: usize, f: impl FnOnce(&mut Hardware)) {
    let mut h = well();
    f(&mut h);
    w.nodes[i].0.state.lock().unwrap().care = Some(Care { hardware: Some(h), ..Care::default() });
}
fn fails(h: &mut Hardware) {
    let Measured::Known(s) = &mut h.disks[0].state else { panic!() };
    s.failing.push("it says that it fails".into());
}
fn corrected(h: &mut Hardware, n: u64) {
    let Measured::Known(m) = &mut h.memory else { panic!() };
    m.corrected = Measured::Known(Corrected { all: n, module: "B2".into(), most: n });
}
fn machine(w: &World4, i: usize) -> MachineRow {
    w.core().db.view().row(w.nodes[i].0.id.as_str()).unwrap()
}
fn drained(w: &World4) -> Vec<usize> {
    let now = w.m.world.now();
    (0..w.nodes.len()).filter(|i| machine(w, *i).draining(now)).collect()
}
fn upkeep(spec: &str) -> String {
    format!("---\nkind: Upkeep\nname: machines\nspec:\n{spec}")
}
async fn alerts(w: &World4) -> Vec<(String, bool)> {
    match w.core().ask(Request::Cluster(ClusterRequest::Alerts)).await.unwrap() {
        Reply::Cluster(ClusterReply::Alerts(a)) => {
            a.alerts.into_iter().filter(|a| a.ended == 0).map(|a| (a.name, a.urgent)).collect()
        }
        x => panic!("{x:?}"),
    }
}
async fn health(w: &World4) -> Vec<HealthView> {
    match w.core().ask(Request::Cluster(ClusterRequest::Health)).await.unwrap() {
        Reply::Cluster(ClusterReply::Health(h)) => h,
        x => panic!("{x:?}"),
    }
}
/// Everybody is there and votes.
fn members(w: &World4, names: &[&str]) {
    let one = |n: &&str| Member { name: (*n).into(), votes: true, leads: *n == names[0], silent_ms: 0 };
    *w.m.crew.members.lock().unwrap() = names.iter().map(one).collect();
}
const WEB: &str = "  copies: 3\n";
const HEALTH: &str =
    "  health:\n    close: [memory, disk]\n    drain: {correctedErrors: 1000, disk: failing}\n";

/// EBS says 0 of 0 about its spare room, because it has none to know of. Every machine there would be emptied.
#[test]
fn a_disk_that_knows_no_spare_room_is_not_worn() {
    paused(async {
        let w = World4::new(1, 3).await;
        let spare = |h: &mut Hardware, s| {
            let Measured::Known(d) = &mut h.disks[0].state else { panic!() };
            d.spare = s;
        };
        (0..3).for_each(|i| says(&w, i, |h| spare(h, Some((0, 0)))));
        w.apply(&upkeep("  health:\n    drain: {disk: worn}\n")).await;
        sleep_ms(30 * M).await;
        assert_eq!((alerts(&w).await, drained(&w)), (vec![], vec![]));
        // At the limit that the maker has set it counts.
        says(&w, 1, |h| spare(h, Some((10, 10))));
        sleep_ms(30 * M).await;
        assert!(alerts(&w).await.contains(&("hardware:n2/disk-sda/worn".into(), false)));
        assert_eq!(drained(&w), [1]);
        w.fine();
    });
}
#[test]
fn without_a_word_of_the_owner_there_are_only_alerts() {
    paused(async {
        let w = World4::new(1, 3).await;
        (0..3).for_each(|i| says(&w, i, |_| {}));
        w.apply(&program("Service", "web", "web", WEB)).await;
        w.ready(60, "Service/web").await;
        sleep_ms(5 * M).await;
        assert_eq!(alerts(&w).await, []);
        says(&w, 1, |h| {
            fails(h);
            corrected(h, 70);
            h.ports[0].carrier = false;
        });
        sleep_ms(5 * M).await;
        let want = [
            ("hardware:n2/disk-sda/failing", true),
            ("hardware:n2/memory/corrected", false),
            ("hardware:n2/port-eth0/down", false),
        ];
        let mut now = alerts(&w).await;
        now.sort();
        assert_eq!(now, want.map(|a| (a.0.to_owned(), a.1)));
        sleep_ms(60 * M).await;
        assert!(machine(&w, 1).closed.is_none() && drained(&w).is_empty());

        // Nobody can read the disk now, and the machine then goes silent. Neither is a repair.
        says(&w, 1, |h| h.disks[0].state = Measured::Missing("no answer".into()));
        sleep_ms(20 * M).await;
        let now = alerts(&w).await;
        assert!(now.contains(&("hardware:n2/disk-sda/failing".into(), true)), "{now:?}");
        assert!(now.contains(&("hardware:n2/disk-sda/silent".into(), false)), "{now:?}");
        assert!(!now.iter().any(|a| a.0.contains("port")), "{now:?}");
        let h = health(&w).await;
        assert!(
            h[1].faults.iter().any(|f| f.grade == Grade::Unknown && f.name == "disk-sda/unknown"),
            "{h:?}"
        );
        says(&w, 1, |_| {});
        sleep_ms(10 * M).await;
        assert_eq!(alerts(&w).await, []);
        w.fine();
    });
}

#[test]
fn a_machine_is_closed_and_emptied_as_declared() {
    paused(async {
        let w = World4::new(2, 4).await;
        (0..4).for_each(|i| says(&w, i, |_| {}));
        let agent = program("NodeService", "agent", "agent", "");
        w.apply(&(program("Service", "web", "web", WEB) + &agent + &upkeep(HEALTH))).await;
        w.ready(60, "Service/web").await;
        let i = w.on("Service/web")[0];
        // Many errors, and fewer than the owner has said.
        says(&w, i, |h| corrected(h, 999));
        sleep_ms(5 * M).await;
        assert!(machine(&w, i).closed.is_none() && drained(&w).is_empty());
        says(&w, i, |h| corrected(h, 1000));
        w.until(30, "drained", || drained(&w) == [i]).await;
        let d = machine(&w, i).drain.unwrap();
        assert_eq!(d.by, ME);
        assert!(d.reason.contains("1000 errors"), "{}", d.reason);
        assert!(machine(&w, i).closed.is_none(), "each error was corrected, so it is not serious");
        w.until(120, "empty", || !w.on("Service/web").contains(&i)).await;
        w.until(60, "its NodeService too", || !w.on("NodeService/agent").contains(&i)).await;
        w.ready(60, "Service/web").await;
        // It lasts for as long as the reason, and also when nobody can read it any more.
        sleep_ms(180 * M).await;
        says(&w, i, |h| h.memory = Measured::Missing("no driver".into()));
        sleep_ms(180 * M).await;
        assert_eq!(drained(&w), [i]);
        // A second one waits, although it is as bad.
        let j = w.on("Service/web")[0];
        says(&w, j, fails);
        w.until(30, "closed", || machine(&w, j).closed.is_some()).await;
        sleep_ms(30 * M).await;
        assert_eq!(drained(&w), [i]);

        // A person has decided, and is not overruled for the same thing.
        w.ask(ClusterRequest::Undrain { name: format!("n{}", i + 1) }).await.unwrap();
        w.ask(ClusterRequest::OpenNode { name: format!("n{}", j + 1) }).await.unwrap();
        says(&w, i, |h| corrected(h, 5000));
        sleep_ms(30 * M).await;
        assert!(machine(&w, j).closed.is_none(), "{:?}", machine(&w, j));
        assert!(!drained(&w).contains(&i));
        // Something new is another matter.
        says(&w, j, |h| {
            fails(h);
            let Measured::Known(m) = &mut h.memory else { panic!() };
            m.uncorrected = 1;
        });
        w.until(30, "closed again", || machine(&w, j).closed.is_some()).await;
        assert!(machine(&w, j).closed.unwrap().reason.contains("could not be corrected"));
        // What was accepted is forgotten once it is over.
        says(&w, i, |_| {});
        w.until(30, "forgotten", || {
            let r = w.core().db.view().row::<UpkeepRow>(w.nodes[i].0.id.as_str()).unwrap();
            r.accepted.is_empty()
        })
        .await;
        w.fine();
    });
}

#[test]
fn nothing_is_emptied_while_something_else_is_wrong() {
    paused(async {
        let mut w = World4::new(3, 4).await;
        (0..4).for_each(|i| says(&w, i, |_| {}));
        w.apply(&(program("Service", "web", "web", WEB) + &upkeep(HEALTH))).await;
        w.ready(60, "Service/web").await;
        let quiet = async |w: &World4, why: &str| {
            sleep_ms(3 * M).await;
            assert_eq!(drained(w), [0usize; 0], "{why}");
        };
        // Two at once: the first in the list goes, the other one waits. So one is lost first.
        w.power_off(3);
        w.until(60, "lost", || w.state(3) == crate::nodes::NodeState::Lost).await;
        says(&w, 0, fails);
        quiet(&w, "a machine is lost").await;
        assert!(machine(&w, 0).closed.is_some(), "it gets nothing new all the same");
        w.power_on(3);
        w.until(60, "back", || w.state(3) == crate::nodes::NodeState::Ready).await;
        w.until(120, "then it is emptied", || drained(&w) == [0]).await;
        says(&w, 0, |_| {});
        w.ask(ClusterRequest::Undrain { name: "n1".into() }).await.unwrap();
        w.ask(ClusterRequest::OpenNode { name: "n1".into() }).await.unwrap();
        quiet(&w, "it is repaired").await;

        // Somebody works on another one.
        let work = ClusterRequest::Drain { name: "n2".into(), reason: "a fan".into(), for_ms: 600 * M };
        w.ask(work).await.unwrap();
        says(&w, 0, fails);
        sleep_ms(10 * M).await;
        assert_eq!(drained(&w), [1]);
        w.ask(ClusterRequest::Undrain { name: "n2".into() }).await.unwrap();
        // The store would lose its majority, or a member is away already.
        members(&w, &["n1", "n2"]);
        quiet(&w, "two members").await;
        members(&w, &["n1", "n2", "n3"]);
        w.m.crew.members.lock().unwrap()[2].silent_ms = 40 * S;
        quiet(&w, "a member is silent").await;
        members(&w, &["n1", "n2", "n3"]);
        // A program is not ready.
        w.apply(
            &(program("Service", "web", "web", WEB)
                + &program("Service", "bad", "broken", "")
                + &upkeep(HEALTH)),
        )
        .await;
        sleep_ms(M).await;
        quiet(&w, "a program is not ready").await;
        w.fine();
    });
}

#[test]
fn one_upkeep_for_the_whole_installation() {
    paused(async {
        let w = World4::new(4, 1).await;
        let two = upkeep(HEALTH) + &upkeep(HEALTH).replace("name: machines", "name: more");
        let f = w.core().apply(&super::cluster::files(&two), "targets/dev").await.map(|_| ()).unwrap_err();
        assert!(format!("{f:?}").contains("second Upkeep"), "{f:?}");
        w.apply(&upkeep(HEALTH)).await;
        w.ready(30, "Upkeep/machines").await;
    });
}
