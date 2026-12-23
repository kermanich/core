//! Machines on a battery, and their end in order.
use super::{
    cluster::{World4, program},
    *,
};
use crate::{nodes::MachineRow, world::sleep_ms};
use kermanich_proto::{
    care::*,
    cluster::{ClusterReply, ClusterRequest},
};

const S: u64 = 1_000;
const WEB: &str = "  copies: 3\n";

/// From now on this is what machine `i` hears from its UPS.
fn says(w: &World4, i: usize, ups: &str, is: PowerIs, silent: Option<&str>) {
    let mut s = w.nodes[i].0.state.lock().unwrap();
    let old = s.care.take().unwrap_or_default();
    let down = old.power.as_ref().and_then(|p| p.down);
    let power = Power {
        ups: ups.into(),
        is,
        since: 0,
        charge: Some(50),
        runtime: Some(600),
        silent: silent.map(str::to_owned),
        member: i == 0,
        down,
    };
    s.care = Some(Care { power: Some(power), ..old });
}
fn machine(w: &World4, i: usize) -> MachineRow {
    w.core().db.view().row(w.nodes[i].0.id.as_str()).unwrap()
}
fn downs(w: &World4, i: usize) -> Vec<(DownStep, u64)> {
    w.nodes[i].0.see(|s| s.downs.clone())
}
async fn alerts(w: &World4) -> Vec<(String, bool)> {
    match w.core().ask(Request::Cluster(ClusterRequest::Alerts)).await.unwrap() {
        Reply::Cluster(ClusterReply::Alerts(a)) => {
            a.alerts.into_iter().filter(|a| a.ended == 0).map(|a| (a.name, a.urgent)).collect()
        }
        x => panic!("{x:?}"),
    }
}

#[test]
fn on_battery_nothing_new_begins() {
    paused(async {
        let w = World4::new(1, 3).await;
        (0..3).for_each(|i| says(&w, i, "rack1", PowerIs::Mains, None));
        w.apply(&program("Service", "web", "web", "  copies: 1\n")).await;
        w.ready(60, "Service/web").await;
        says(&w, 1, "rack1", PowerIs::Battery, None);
        says(&w, 2, "rack1", PowerIs::Battery, None);
        w.until(15, "seen", || (1..3).all(|i| machine(&w, i).battery.is_some())).await;
        w.apply(&program("Service", "web", "web", "  copies: 4\n")).await;
        w.ready(60, "Service/web").await;
        let on = w.on("Service/web");
        assert!(on.iter().filter(|i| **i == 0).count() >= 3, "{on:?}");
        sleep_ms(60 * S).await;
        assert!(alerts(&w).await.contains(&("ups:rack1/battery".into(), true)));

        // Silence changes nothing, for as long as it lasts, and is told.
        (1..3).for_each(|i| says(&w, i, "rack1", PowerIs::Battery, Some("no answer")));
        sleep_ms(3_600 * S).await;
        assert!((1..3).all(|i| machine(&w, i).battery.is_some()));
        assert!((0..3).all(|i| downs(&w, i).is_empty()));
        assert!(alerts(&w).await.contains(&("ups:rack1/silent".into(), true)));
        (1..3).for_each(|i| says(&w, i, "rack1", PowerIs::Mains, None));
        w.until(15, "mains", || (0..3).all(|i| machine(&w, i).battery.is_none())).await;
        sleep_ms(600 * S).await;
        assert_eq!(alerts(&w).await, []);

        // One that nobody can ask on mains is no emergency, and nothing follows but a word.
        says(&w, 1, "rack1", PowerIs::Mains, Some("no answer"));
        sleep_ms(600 * S).await;
        assert_eq!(alerts(&w).await, [("ups:rack1/silent".to_owned(), false)]);
        assert!(machine(&w, 1).battery.is_none() && downs(&w, 1).is_empty());
        w.fine();
    });
}

#[test]
fn all_machines_of_a_ups_go_down_together() {
    paused(async {
        let mut w = World4::new(2, 4).await;
        (0..3).for_each(|i| says(&w, i, "rack1", PowerIs::Mains, None));
        says(&w, 3, "rack2", PowerIs::Battery, None);
        w.apply(&program("Service", "web", "web", WEB)).await;
        w.ready(60, "Service/web").await;
        // One of them never gets ready with its programs.
        w.nodes[2].0.state.lock().unwrap().cannot = vec!["end"];
        // The first one says it a moment before the others.
        says(&w, 1, "rack1", PowerIs::Low, None);
        sleep_ms(4 * S).await;
        says(&w, 0, "rack1", PowerIs::Low, None);
        says(&w, 2, "rack1", PowerIs::Low, None);
        sleep_ms(400 * S).await;
        let all: Vec<_> = (0..3).map(|i| downs(&w, i)).collect();
        let at =
            |i: usize, s: DownStep| all[i].iter().find(|d| d.0 == s).unwrap_or_else(|| panic!("{all:?}")).1;
        use DownStep::*;
        for (one, next) in [(Programs, Data), (Data, Off)] {
            let last = (0..3).map(|i| at(i, one)).max().unwrap();
            let first = (0..3).map(|i| at(i, next)).min().unwrap();
            assert!(last < first, "{all:?}");
            assert!(first - last < 90 * S, "one that hangs holds up nobody for long: {all:?}");
        }
        // The member goes last.
        assert!(at(1, Off) < at(0, Off) && at(2, Off) < at(0, Off), "{all:?}");
        assert!(all.iter().all(|d| d.len() == 3), "each step once, and none back: {all:?}");
        assert_eq!(downs(&w, 3), [], "another UPS");

        // They are up again. Nothing remains, and a later one begins from the start.
        (0..3).for_each(|i| w.power_off(i));
        sleep_ms(20 * S).await;
        for i in 0..3 {
            let mut s = w.nodes[i].0.state.lock().unwrap();
            (s.downs, s.care) = (vec![], None);
            s.cannot.clear();
            drop(s);
            // `upsd` comes up later than one of them.
            let (is, silent) =
                if i == 1 { (PowerIs::Unknown, Some("no answer")) } else { (PowerIs::Mains, None) };
            says(&w, i, "rack1", is, silent);
            w.power_on(i);
        }
        sleep_ms(60 * S).await;
        assert!((0..3).all(|i| downs(&w, i).is_empty()));
        // Nobody has said that machine 1 has mains again.
        assert_eq!([0, 1, 2].map(|i| machine(&w, i).battery.is_some()), [false, true, false]);
        says(&w, 1, "rack1", PowerIs::Low, None);
        w.until(20, "again", || downs(&w, 1).first().is_some_and(|d| d.0 == Programs)).await;
        w.fine();
    });
}
