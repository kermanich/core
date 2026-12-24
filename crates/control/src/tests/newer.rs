//! A core that was restored knows lower numbers of orders than the machines of its volumes.
use super::{
    contract::object,
    shop::{SHOP, Shop, edit},
    *,
};
use crate::{
    db::{CopyRow, OpKind, OpRow, VolumeRow},
    world::sleep_ms,
};
use kermanich_model::State;
use kermanich_proto::node::{ToNode, VolumeIs, VolumeOrder, VolumeWant};

const VOLUME: &str = "Volume/uploads";

fn row(s: &Shop) -> VolumeRow {
    s.core().db.view().row(object(s.core(), VOLUME).id.as_str()).unwrap()
}
fn ready(s: &Shop) -> bool {
    object(s.core(), VOLUME).is_ready() && row(s).state == Some((row(s).order, VolumeIs::Ready))
}
fn copies(s: &Shop) -> Vec<Id> {
    s.core().db.view().rows::<CopyRow>("").into_iter().filter(|c| !c.is_over()).map(|c| c.id).collect()
}
/// Three sizes, so that the machine is three orders ahead of the first row. And that row.
async fn ahead(seed: u64) -> (Shop, VolumeRow) {
    let mut s = Shop::new(seed);
    s.commit().await.unwrap();
    s.settles(300).await;
    let first = row(&s);
    for (from, to) in [(1, 2), (2, 3), (3, 4)] {
        edit(&mut s.files, SHOP, &format!("size: {from}Gi"), &format!("size: {to}Gi"));
        s.commit().await.unwrap();
        s.until(300, "it grows", async || ready(&s) && size(&s) == to).await;
    }
    assert_eq!(row(&s).order, first.order + 3);
    (s, first)
}
fn size(s: &Shop) -> u64 {
    match row(s).want {
        VolumeWant::Exists { bytes, .. } => bytes >> 30,
        _ => 0,
    }
}
/// The row as it was, and a core that begins with it.
async fn back(s: &mut Shop, old: VolumeRow) {
    let db = s.core().db.clone();
    let mut tx = db.tx("test");
    tx.put(VolumeRow { rev: row(s).rev, ..old });
    db.commit(tx).await.unwrap();
    s.start(i64::MAX, false);
}

#[test]
fn a_new_size_comes_after_a_restore() {
    paused(async {
        let (mut s, first) = ahead(61).await;
        let (machine, before) = (row(&s).order, copies(&s));
        back(&mut s, first).await;
        s.commit().await.unwrap();
        s.until(300, "it goes on", async || ready(&s) && size(&s) == 4).await;
        let order = row(&s).order;
        assert!(order > machine, "{order}");
        sleep_ms(1_200_000).await;
        assert_eq!((row(&s).order, copies(&s)), (order, before), "it does not count up for ever");
        s.fine();
    });
}
const SPARE: &str = "Volume/spare";
fn spare(s: &Shop) -> VolumeRow {
    s.core().db.view().row(object(s.core(), SPARE).id.as_str()).unwrap()
}
/// `SPARE` is in the trash with order 5. And its row before that.
async fn in_the_trash(seed: u64) -> (Shop, VolumeRow) {
    const FILE: &str = "packages/shop/spare.yaml";
    let mut s = Shop::new(seed);
    for size in 1..5 {
        let text = format!("kind: Volume\nname: spare\nspec: {{size: {size}Gi, keepAfterDelete: 1h}}\n");
        s.files.insert(FILE.into(), text.into());
        s.commit().await.unwrap();
        s.settles(300).await;
    }
    let before = spare(&s);
    assert_eq!((before.order, before.state), (4, Some((4, VolumeIs::Ready))));
    // The files do not name it any more.
    s.files.remove(FILE);
    s.commit().await.unwrap();
    s.until(900, "it is to go", async || {
        let all = s.core().db.view().rows::<OpRow>("");
        let open = |o: &&OpRow| matches!(o.kind, OpKind::Permit { at: None }) && o.ended == 0;
        for o in all.iter().filter(open) {
            let _ = s.core().approve(o.id.as_str()).await;
        }
        s.state(SPARE) == Some(State::Retiring)
    })
    .await;
    s.until(300, "it is in the trash", async || spare(&s).state == Some((5, VolumeIs::Trashed))).await;
    (s, before)
}
/// So high that the next order of the core is lower too.
const LATER: u64 = 8;
/// The machine gets an order of which this core has never heard. Then a core begins with what it knows.
fn since_then(s: &mut Shop, volume: &Id, want: VolumeWant) {
    let o = VolumeOrder { volume: volume.clone(), revision: LATER, want, closed_for: None };
    let now = s.core().db.world.now();
    s.node.state.lock().unwrap().hear(ToNode::Volume(o), now, &s.core().links.clone());
    s.start(i64::MAX, false);
}
/// The backup is from when the disk was in the trash. Since then somebody has signed for its end.
#[test]
fn a_disk_that_was_destroyed_since_the_backup_is_gone() {
    paused(async {
        let (mut s, before) = in_the_trash(64).await;
        since_then(&mut s, &before.volume, VolumeWant::Destroyed);
        s.until(300, "it is gone", async || s.state(SPARE).is_none()).await;
        assert!(
            !s.core().db.view().rows::<OpRow>("").iter().any(|o| o.step == "destroy"),
            "nobody signs twice"
        );
        s.fine();
    });
}
/// The backup is from when the disk was in the trash, and it was taken back since then.
#[test]
fn nothing_is_deleted_by_an_order_from_before_a_restore() {
    paused(async {
        let (mut s, machine) = in_the_trash(62).await;
        since_then(&mut s, &machine.volume, machine.want.clone());
        // Longer than a disk is kept.
        for _ in 0..12 {
            sleep_ms(600_000).await;
            assert!(spare(&s).order == 5 && matches!(spare(&s).want, VolumeWant::Trashed));
            let is = s.node.see(|n| n.volumes[&machine.volume]);
            assert_eq!(is, (LATER, VolumeIs::Ready), "the machine still has it");
            assert!(!s.core().db.view().rows::<OpRow>("").iter().any(|o| o.step == "destroy"));
        }
        let c = object(s.core(), SPARE).condition("Ready").cloned().unwrap();
        assert_eq!(c.reason, "OrderPassedOver", "{c:?}");
        assert!(c.fix.contains("kermanich undelete Volume/spare") && !c.fix.contains("by itself"), "{c:?}");
        // The way that it names.
        s.core().ask(Request::Undelete { namespace: "/shop".into(), label: SPARE.into() }).await.unwrap();
        let kept =
            |s: &Shop| spare(s).order > LATER && spare(s).state == Some((spare(s).order, VolumeIs::Ready));
        s.until(300, "it is kept", async || kept(&s) && object(s.core(), SPARE).is_ready()).await;
        assert!(matches!(spare(&s).want, VolumeWant::Exists { bytes, .. } if bytes == 4 << 30));
    });
}
/// An agent of an earlier release is not sent what it would not understand.
#[test]
fn an_agent_that_is_too_old_is_named() {
    paused(async {
        let (s, _) = ahead(63).await;
        let v = s.core().db.view();
        let mut r = row(&s);
        assert_eq!(crate::builtin::newer::text(&v, &r), r.text);
        r.order += 1;
        r.cloud = Some(crate::db::CloudDisk { zone: "a".into(), released: false, ceph: None });
        let text = crate::builtin::newer::text(&v, &r);
        let f = crate::builtin::newer::fault(&object(s.core(), VOLUME), &text, false).unwrap();
        assert!(
            f.code == "AgentTooOld" && text.contains(" vm") && f.fix.contains("kermanich upgrade"),
            "{f:?}"
        );
        r.order -= 1;
        assert_eq!(crate::builtin::newer::text(&v, &r), r.text, "it has answered, so it knew the order");
    });
}
