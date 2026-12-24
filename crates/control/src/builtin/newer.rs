//! The machine of a volume knows a later order than this core, as after a restore of the core from a backup.
//!
//! Every order for a volume has a number, and the machine passes over each one that is lower than its last. It answers
//! with that last number. So the core has to go above it, or its orders are never carried out. It does that by itself
//! only with an order that keeps the disk: one to delete it may be what was taken back since the backup.
use crate::{
    db::{View, VolumeRow},
    nodes::MachineRow,
};
use kermanich_model::Object;
use kermanich_proto::Fault;
use kermanich_proto::node::{VolumeIs, VolumeState, VolumeWant};

/// What the row says as long as its order is passed over.
const PASSED: &str = "its machine had a later order for this disk than this core knows, as after a restore of the core. It passes over";
/// No order goes to a machine whose agent would not understand it.
const UNSENT: &str = "nobody works on this disk now, because the agent does not know such orders on";

/// What is said of a volume whose last order has no answer yet. Else what its machine said.
pub fn text(v: &View, r: &VolumeRow) -> String {
    let waits = r.state.is_none_or(|(order, _)| order != r.order);
    if !waits || super::volume::order(v, r).is_some() {
        return r.text.clone();
    }
    let machine = v.row::<MachineRow>(r.node.as_str()).map_or_else(|| r.node.to_string(), |m| m.name);
    format!("{UNSENT} {machine}")
}

/// The machine answers with a higher number than that of our order.
pub fn answered(r: &mut VolumeRow, s: &VolumeState) {
    if r.want == VolumeWant::Trashed && s.state == VolumeIs::Destroyed {
        // Signed for since then, and carried out. Nothing is left that could be kept, and its key goes too.
        r.want = VolumeWant::Destroyed;
    }
    let released = r.cloud.as_ref().is_some_and(|c| c.released);
    // It was so already, whoever ordered it.
    let done = match &r.want {
        _ if released => s.state == VolumeIs::Released,
        VolumeWant::Trashed => s.state == VolumeIs::Trashed,
        VolumeWant::Destroyed | VolumeWant::ImageGone { .. } => s.state == VolumeIs::Destroyed,
        // Another machine has or had the image. That is a question for a person, or a fault of its own.
        VolumeWant::Image { .. } => matches!(s.state, VolumeIs::Released | VolumeIs::Failed),
        _ => false,
    };
    if done {
        (r.state, r.text) = (Some((r.order, s.state)), s.text.clone());
        return;
    }
    let there = s.state == VolumeIs::Ready;
    // Not by `trashed_at` alone: that of a local disk stays when it is taken back.
    let goes = released
        || matches!(r.want, VolumeWant::Trashed | VolumeWant::Destroyed | VolumeWant::ImageGone { .. });
    let keeps = match &r.want {
        _ if released && r.trashed_at > 0 => false,
        // Never with an order that may still make an empty disk, unless there is one already.
        VolumeWant::Exists { first, .. } | VolumeWant::Attached { first, .. } => there || !first,
        // Its number is also the lock of the image: only whoever holds that may go on with a higher one.
        VolumeWant::Image { .. } => there,
        _ => false,
    };
    if !keeps {
        let what = if goes { "the order to let it go" } else { "the one of this core" };
        r.text = match s.text.as_str() {
            "" => format!("{PASSED} {what}"),
            said => format!("{PASSED} {what}. It says: {said}"),
        };
        // What it said before the restore is not so any more: "in the trash" may have been taken back.
        r.state = None;
        return;
    }
    if there {
        // It has begun long ago, and it does not begin a second time.
        match &mut r.want {
            VolumeWant::Exists { first, from, backup, .. } => (*first, *from, *backup) = (false, None, None),
            VolumeWant::Attached { first, .. } => *first = false,
            VolumeWant::Image { first, backup, .. } => (*first, *backup) = (false, None),
            _ => {}
        }
    }
    // It was to leave this machine. That is decided anew, with everything that is asked before a disk may go.
    if let Some(c) = &mut r.cloud {
        c.released = false;
    }
    (r.order, r.state, r.text) = (s.revision + 1, None, String::new());
}
/// This does not go on by itself, so nobody may say that it does.
pub fn fault(o: &Object, text: &str, retiring: bool) -> Option<Fault> {
    let label = o.label();
    if text.starts_with(UNSENT) {
        let fix = "bring that machine up to date: `kermanich upgrade`. For `class: ceph` it also needs `ceph-common`: \
                   `apt install ceph-common`, then `systemctl restart kermanich-node`";
        return Some(Fault::new("AgentTooOld", text).fix(fix));
    }
    let fix = match retiring {
        true => format!(
            "this core deletes nothing now. Look whether you still need this disk. `kermanich undelete {label}` \
             keeps it, and after that it can be deleted again"
        ),
        false => "it does not go on by itself. `kermanich doctor` says how its machine is".into(),
    };
    text.starts_with(PASSED).then(|| Fault::new("OrderPassedOver", text).fix(fix))
}
