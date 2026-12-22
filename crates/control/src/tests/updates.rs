//! Updates of the system: one machine after the other, and a stop when one does not come back.
use super::{
    cluster::{World4, program},
    *,
};
use crate::{nodes::MachineRow, upkeep::Member, world::sleep_ms};
use kermanich_proto::{
    care::*,
    cluster::{ClusterReply, ClusterRequest, DueView, UpdatesView},
};

const S: u64 = 1_000;
const WEB: &str = "  copies: 2\n";
const CARE: &str = "---\nkind: Upkeep\nname: machines\nspec:\n  updates:\n    watch: 2m\n";

fn package(name: &str) -> Package {
    Package { name: name.into(), from: "1".into(), to: "2".into() }
}
/// This is due on machine `i`.
fn due(w: &World4, i: usize, names: &[&str]) {
    let due = Measured::Known(names.iter().map(|n| package(n)).collect());
    let at = w.m.world.now();
    let u = Updates { at, due, others: 0, reboot: vec![], alone: false, after: String::new() };
    w.nodes[i].0.state.lock().unwrap().care = Some(Care { updates: Some(u), ..Care::default() });
}
fn members(w: &World4, names: &[&str]) {
    let one = |n: &&str| Member { name: (*n).into(), votes: true, leads: *n == names[0], silent_ms: 0 };
    *w.m.crew.members.lock().unwrap() = names.iter().map(one).collect();
}
fn leader(w: &World4) -> String {
    let all = w.m.crew.members.lock().unwrap();
    all.iter().find(|m| m.leads).map(|m| m.name.clone()).unwrap_or_default()
}
async fn ask(w: &World4, q: ClusterRequest) -> UpdatesView {
    match w.core().ask(Request::Cluster(q)).await.unwrap() {
        Reply::Cluster(ClusterReply::Updates(u)) => *u,
        x => panic!("{x:?}"),
    }
}
async fn plan(w: &World4) -> UpdatesView {
    ask(w, ClusterRequest::Updates).await
}
fn of<'a>(u: &'a UpdatesView, name: &str) -> &'a DueView {
    u.machines.iter().find(|m| m.name == name).unwrap()
}
fn machine(w: &World4, i: usize) -> MachineRow {
    w.core().db.view().row(w.nodes[i].0.id.as_str()).unwrap()
}
fn installs(w: &World4, i: usize) -> bool {
    w.nodes[i].0.see(|s| s.orders.iter().any(|o| matches!(o, CareOrder::Install { .. })))
}
/// Plays the machines for a time. One that is told to starts again, unless it is in `broken`. Gives back which ones
/// did, in their order, and who led at that moment.
async fn play(w: &mut World4, seconds: u64, broken: &[usize]) -> Vec<(usize, String)> {
    let mut out = vec![];
    for _ in 0..seconds {
        sleep_ms(S).await;
        let off = |w: &World4, i: usize| machine(w, i).draining(w.m.world.now());
        let busy: Vec<usize> = (0..w.nodes.len()).filter(|i| off(w, *i)).collect();
        assert!(busy.len() < 2, "two at once: {busy:?}");
        let Some(i) = (0..w.nodes.len()).find(|i| w.nodes[*i].0.see(|s| s.told_to_reboot)) else { continue };
        out.push((i, leader(w)));
        assert!(!w.on("Service/web").contains(&i), "it still runs something");
        w.power_off(i);
        {
            let mut s = w.nodes[i].0.state.lock().unwrap();
            s.told_to_reboot = false;
            s.care.as_mut().unwrap().updates.as_mut().unwrap().reboot.clear();
        }
        if !broken.contains(&i) {
            sleep_ms(20 * S).await;
            w.power_on(i);
        }
    }
    out
}

#[test]
fn one_after_the_other_and_the_leader_last() {
    paused(async {
        let mut w = World4::new(1, 4).await;
        members(&w, &["n1", "n2", "n3"]);
        (0..4).for_each(|i| due(&w, i, &["libc6", "linux-image"]));
        due(&w, 1, &["sudo"]);
        w.apply(&(program("Service", "web", "web", WEB) + CARE)).await;
        w.ready(60, "Service/web").await;
        // Nobody has started it, and there is no window.
        assert_eq!(play(&mut w, 1800, &[]).await, []);
        let p = plan(&w).await;
        let names: Vec<&str> = p.machines.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["n4", "n2", "n3", "n1"]);
        assert!(p.machines.iter().all(|m| m.state == "due" && m.why.is_empty()), "{p:?}");
        assert!((0..4).all(|i| !installs(&w, i)));

        ask(&w, ClusterRequest::StartUpdates).await;
        let who = play(&mut w, 45 * 60, &[]).await;
        // n2 needs no reboot. The one that leads gives that away before it goes.
        assert_eq!(who.iter().map(|x| x.0).collect::<Vec<_>>(), [3, 2, 0]);
        assert_eq!(who.iter().map(|x| x.1.as_str()).collect::<Vec<_>>(), ["n1", "n1", "n2"]);
        let p = plan(&w).await;
        assert!(p.machines.iter().all(|m| m.state == "up to date"), "{p:?}");
        assert!(!p.started && p.stopped.is_none(), "{p:?}");
        assert!((0..4).all(|i| installs(&w, i) && machine(&w, i).drain.is_none()));
        w.fine();
    });
}

#[test]
fn one_that_does_not_come_back_stops_all() {
    paused(async {
        let mut w = World4::new(2, 4).await;
        (0..4).for_each(|i| due(&w, i, &["linux-image"]));
        w.apply(&(program("Service", "web", "web", WEB) + CARE)).await;
        w.ready(60, "Service/web").await;
        ask(&w, ClusterRequest::StartUpdates).await;
        let who = play(&mut w, 60 * 60, &[0]).await;
        assert_eq!(who.iter().map(|x| x.0).collect::<Vec<_>>(), [0]);
        let p = plan(&w).await;
        assert!(p.stopped.as_ref().unwrap().1.contains("n1: it did not come back"), "{p:?}");
        assert!((1..4).all(|i| !installs(&w, i)));
        let Reply::Cluster(ClusterReply::Alerts(a)) =
            w.core().ask(Request::Cluster(ClusterRequest::Alerts)).await.unwrap()
        else {
            panic!()
        };
        assert!(a.alerts.iter().any(|a| a.name == "updates:stopped" && a.urgent), "{a:?}");
        // It is back, and still nothing goes on by itself.
        w.power_on(0);
        assert_eq!(play(&mut w, 60 * 60, &[]).await, []);
        w.ask(ClusterRequest::Undrain { name: "n1".into() }).await.unwrap();
        ask(&w, ClusterRequest::StartUpdates).await;
        let who = play(&mut w, 45 * 60, &[]).await;
        assert_eq!(who.iter().map(|x| x.0).collect::<Vec<_>>(), [1, 2, 3]);
        w.fine();
    });
}

#[test]
fn what_is_passed_over_and_what_never_begins() {
    paused(async {
        let mut w = World4::new(3, 3).await;
        (0..3).for_each(|i| due(&w, i, &["sudo"]));
        w.nodes[0].0.state.lock().unwrap().cannot = vec!["fetch"];
        let except = CARE.to_owned() + "    except: [n2]\n";
        w.apply(&(program("Service", "web", "web", WEB) + &except)).await;
        w.ready(60, "Service/web").await;
        ask(&w, ClusterRequest::StartUpdates).await;
        play(&mut w, 20 * 60, &[]).await;
        let p = plan(&w).await;
        assert!(of(&p, "n1").skipped.as_ref().unwrap().1.contains("cannot be fetched"), "{p:?}");
        assert_eq!((of(&p, "n1").state.as_str(), of(&p, "n3").state.as_str()), ("due", "up to date"));
        assert!(!installs(&w, 1) && machine(&w, 0).drain.is_none());
        assert!(p.stopped.is_none());

        // An installation that fails is another matter: half of it may be there.
        due(&w, 2, &["libc6"]);
        w.nodes[2].0.state.lock().unwrap().cannot = vec!["install"];
        ask(&w, ClusterRequest::StartUpdates).await;
        play(&mut w, 10 * 60, &[]).await;
        let p = plan(&w).await;
        assert!(p.stopped.as_ref().unwrap().1.contains("were not installed"), "{p:?}");

        // Two members: the store could not write without one of them.
        members(&w, &["n1", "n2"]);
        w.nodes.iter().for_each(|n| n.0.state.lock().unwrap().cannot.clear());
        (0..3).for_each(|i| due(&w, i, &["libc6"]));
        ask(&w, ClusterRequest::StartUpdates).await;
        play(&mut w, 30 * 60, &[]).await;
        let p = plan(&w).await;
        assert_eq!((of(&p, "n1").state.as_str(), of(&p, "n3").state.as_str()), ("due", "up to date"));
        assert!(of(&p, "n1").why.iter().any(|w| w.contains("no majority")), "{p:?}");

        // Whoever can say nothing is not up to date, and nothing happens to it.
        let mut s = w.nodes[2].0.state.lock().unwrap();
        s.care.as_mut().unwrap().updates.as_mut().unwrap().due =
            Measured::Missing("no server answers".into());
        drop(s);
        play(&mut w, 10 * 60, &[]).await;
        assert_eq!(of(&plan(&w).await, "n3").state, "unknown: no server answers");
        let stop = ClusterRequest::StopUpdates { reason: "a holiday".into() };
        assert!(ask(&w, stop).await.stopped.unwrap().1.contains("a holiday"));
        w.fine();
    });
}

#[test]
fn a_window_of_time() {
    let at = |t: &str| t.parse::<jiff::Timestamp>().unwrap().as_millisecond() as u64;
    let window = |days: &str, from: &str, until: &str| {
        let text = format!(
            "window: {{days: [{days}], from: \"{from}\", until: \"{until}\", zone: Europe/Berlin}}\n"
        );
        let v = kermanich_file::parse("a", text.as_bytes()).unwrap();
        crate::upkeep::updates::settings(&v[0].value).map(|s| s.window.unwrap())
    };
    let w = window("sat, sun", "02:00", "05:00").unwrap();
    // The 26th of December 2026 is a Saturday, and Berlin is one hour ahead.
    assert!(w.open(at("2026-12-26T01:30:00Z")) && w.open(at("2026-12-27T03:59:00Z")));
    assert!(!w.open(at("2026-12-26T00:59:00Z")) && !w.open(at("2026-12-26T04:00:00Z")));
    assert!(!w.open(at("2026-12-25T01:30:00Z")));
    // Over midnight it belongs to the day on which it began.
    let w = window("sat", "23:00", "03:00").unwrap();
    assert!(w.open(at("2026-12-26T22:30:00Z")) && w.open(at("2026-12-27T01:30:00Z")));
    assert!(!w.open(at("2026-12-26T01:30:00Z")) && !w.open(at("2026-12-27T22:30:00Z")));
    assert!(window("", "02:00", "02:00").is_err() && window("", "2:00", "05:00").is_err());
    assert!(window("", "02:00", "25:00").is_err());
}
