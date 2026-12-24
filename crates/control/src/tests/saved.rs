//! When there is something new for a backup of the control plane.
use super::{
    cluster::{World4, program},
    *,
};
use crate::{backup::last, world::sleep_ms};
use kermanich_model::Object;
use kermanich_proto::{
    cluster::{BackupView, ClusterRequest},
    secrets::VersionRef,
};

const MINUTE: u64 = 60_000;
const DAY: u64 = 24 * 60 * MINUTE;
const DISK: &str = "---\nkind: Volume\nname: files\nspec: {size: 1Gi}\n";

/// `member alone` and a restore ask for these too: nobody can make the key of a root again.
#[test]
fn the_keys_of_certificates_are_asked_for() {
    paused(async {
        let w = World4::new(60, 2).await;
        // Says why this fails on a store of programs from before (`compat/refused.txt`).
        crate::words::ready(&w.core().db.view(), 3, "one root for all machines").unwrap();
        let route = "---\nkind: Route\nname: web\nspec: {hosts: [a.example.net], to: Service/web}\n";
        w.apply(&(program("Service", "web", "web", "  copies: 1\n") + route)).await;
        let page = || {
            let r = w.core().db.view().row::<crate::builtin::own::PageRow>(w.object("Route/web").id.as_str());
            r.is_some_and(|r| r.good.is_some())
        };
        w.until(60, "a certificate", page).await;
        let there = w.m.courier.there.lock().unwrap().clone();
        let all = crate::backup::every_secret(&w.core().db.view());
        let not: Vec<_> = there.iter().filter(|t| !all.iter().any(|a| a.1 == **t)).collect();
        assert!(not.is_empty(), "nobody asks for {not:?}");
        for words in ["the key of root 1 for certificates", "the key of the certificate of Route/web"] {
            let of: Vec<_> = all.iter().filter(|a| a.0.ends_with(words)).collect();
            assert!(of.len() == 1 && there.contains(&of[0].1), "{words}: {all:?}");
        }
    });
}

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

/// An upgrade that began without a good backup leaves a line that says who wanted that, and why.
#[test]
fn an_upgrade_without_a_backup_is_in_the_audit_log() {
    paused(async {
        let w = World4::new(63, 1).await;
        let (tx, _rx) = mpsc::channel(100);
        let ask = async |who: &str, reason: &str| {
            let q = ClusterRequest::WithoutBackup { reason: reason.into() };
            w.core().api.answer(who, Request::Cluster(q), &tx).await
        };
        assert_eq!(ask("root", " ").await.unwrap_err().code, "NoReason");
        ask("root", "the bucket is gone").await.unwrap();
        let all = w.core().db.view().audit();
        let l: Vec<_> = all.iter().filter(|a| a.what.contains("without a good backup")).collect();
        assert!(
            l.len() == 1 && l[0].who == "root" && format!("{:?}", l[0].detail).contains("bucket is gone"),
            "{l:?}"
        );
    });
}

/// So does a member that goes on alone, with its name and what is missing. Only root on that machine may say it.
#[test]
fn a_member_that_goes_on_alone_is_in_the_audit_log() {
    paused(async {
        let w = World4::new(64, 1).await;
        let (tx, _rx) = mpsc::channel(100);
        let ask = async |who: &str| {
            let missing = vec!["/shop Secret/db version 2".to_owned()];
            let q =
                ClusterRequest::WentAlone { member: "m2".into(), missing, reason: "the disks burned".into() };
            w.core().api.answer(who, Request::Cluster(q), &tx).await
        };
        assert_eq!(ask("ann").await.unwrap_err().code, "NotAllowed");
        ask("root").await.unwrap();
        let all = w.core().db.view().audit();
        let l: Vec<_> = all.iter().filter(|a| a.what == "a member goes on alone").collect();
        let detail = format!("{:?}", l[0].detail);
        assert!(l.len() == 1 && l[0].who == "root", "{l:?}");
        assert!(["m2", "db version 2", "disks burned"].iter().all(|w| detail.contains(w)), "{detail}");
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
/// As in a test environment, and in a database that begins with the backups of a deleted one. `member alone` and a
/// restore ask OpenBao for each of these, and what was never there is not missing.
#[test]
fn a_secret_that_leads_to_another_one_is_looked_for_where_it_is() {
    paused(async {
        let w = World4::new(59, 1).await;
        let own = "kind: Secret\nname: own\nspec: {source: {generate: {keys: {word: {password: 20}}}}}\n";
        w.apply(own).await;
        w.ready(120, "Secret/own").await;
        let db = &w.core().db;
        let own = w.object("Secret/own");
        let real = VersionRef { namespace: own.namespace.clone(), secret: own.id.clone(), version: 1 };
        let mut o = Object { id: Id::fresh(), name: "leads".into(), ..own };
        crate::courier::refer(&mut o, &real);
        let mut tx = db.tx("test");
        tx.save(None, &o);
        db.commit(tx).await.unwrap();
        let all = crate::backup::every_secret(&db.view());
        let of = |name: &str| all.iter().find(|x| x.0.contains(name)).map(|x| x.1.clone());
        assert_eq!((of("Secret/own"), of("Secret/leads")), (Some(real.clone()), Some(real)), "{all:?}");
    });
}
