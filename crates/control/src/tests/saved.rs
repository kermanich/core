//! When there is something new for a backup of the control plane.
use super::{
    cluster::{World4, program},
    *,
};
use crate::{backup::last, world::sleep_ms};
use kermanich_proto::cluster::{BackupView, ClusterRequest};

const MINUTE: u64 = 60_000;
const DAY: u64 = 24 * 60 * MINUTE;
const DISK: &str = "---\nkind: Volume\nname: files\nspec: {size: 1Gi}\n";

/// It holds what was there at `revision`, and is noted now.
async fn noted(w: &World4, revision: u64) {
    let time = w.m.world.now();
    let b = BackupView { name: "b".into(), member: "n1".into(), time, revision, ..BackupView::default() };
    let (tx, _rx) = mpsc::channel(100);
    let q = Request::Cluster(ClusterRequest::BackedUp(b));
    w.core().api.answer("root", q, &tx).await.unwrap();
}

/// The backup takes a moment, and what was written in it is not in there.
#[test]
fn a_change_during_a_backup_is_in_the_next_one() {
    paused(async {
        let w = World4::new(54, 1).await;
        let v = || w.core().db.view();
        noted(&w, v().revision()).await;
        assert!(!last(&v()).1, "the note itself is no change");
        let before = v().revision();
        w.apply(DISK).await;
        w.ready(120, "Volume/files").await;
        noted(&w, before).await;
        assert!(last(&v()).1, "the volume is in no backup");
        noted(&w, v().revision()).await;
        assert!(!last(&v()).1);
    });
}

/// The timer of the member that leads, for two days, with backups that take their time. No controller answers a backup
/// with a write of its own, or there would be a new one every 15 minutes for ever.
#[test]
fn an_installation_where_nothing_happens_makes_no_backups() {
    paused(async {
        let w = World4::new(55, 3).await;
        let uses = "  copies: 1\n  oneVersionOnly: true\n  uses: [{ref: Volume/files, at: /data}]\n";
        let db = program(
            "StatefulService",
            "db",
            "db",
            "  copies: 3\n  volumes: {data: {size: 1Gi, mount: /data}}\n",
        );
        w.apply(
            &(program("Service", "web", "web", "  copies: 3\n")
                + &program("Service", "one", "one", uses)
                + &db
                + DISK),
        )
        .await;
        for l in ["Service/web", "Service/one", "StatefulService/db"] {
            w.ready(300, l).await;
        }
        let mut made = vec![];
        for n in 0..190u64 {
            let v = w.core().db.view();
            let (b, changed) = last(&v);
            // Once a day in any case, as the member does it.
            if changed || b.is_some_and(|b| w.m.world.now() - b.time >= DAY) {
                sleep_ms(20_000).await;
                noted(&w, v.revision()).await;
                made.push(n);
            }
            sleep_ms(15 * MINUTE).await;
        }
        let pauses: Vec<u64> = made.windows(2).map(|p| p[1] - p[0]).collect();
        assert!(made[0] == 0 && pauses == [96], "one a day and no more: {made:?}");
        w.fine();
    });
}
