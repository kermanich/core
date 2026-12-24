//! What a restored core asks again.
//!
//! **A yes from before a restore counts no more.** Whoever gave it may have taken it back after the backup was made, and
//! the restored core cannot know that. So nothing that destroys data goes on without a new signature, whether its step
//! had begun or not. What keeps the data goes on. The same holds for whatever lets somebody in for a time: it may have
//! been ended meanwhile.
//!
//! Prior art: OpenTofu refuses a saved plan if the serial of the state is another one than at the time of the plan. A
//! restored state has an old serial, so a plan from that time fits again. OpenBao loads leases from its storage with the
//! end that they had, also after a restore. Both leave it to people to think of that. See `spec1.md`.
use crate::{
    capture::CaptureRow,
    ci::JobRow,
    db::{CloudDisk, OpKind, OpRow, Tx, View, VolumeRow},
    histories::HistoryRow,
    nodes::TokenRow,
    pool::disk::answer,
    power::PowerRow,
    signin::SessionRow,
};
use kermanich_model::Value;
use kermanich_proto::{
    change::Phase,
    node::{VolumeIs, VolumeWant},
};

/// In the write that begins the hold, so a crash leaves both or none.
pub fn ask_again(v: &View, tx: &mut Tx) {
    answers(v, tx);
    orders(v, tx);
    doors(v, tx);
}

/// Signatures and other answers that have not had their effect yet.
fn answers(v: &View, tx: &mut Tx) {
    crate::leave::sign_again(v, tx);
    let mut all = v.rows::<OpRow>("");
    all.retain(|op| !op.used && op.ended == 0);
    all.sort_by(|a, b| (a.created, &a.id).cmp(&(b.created, &b.id)));
    // One after the other, because operations keep their order.
    for (mut op, now) in all.into_iter().zip(tx.now..) {
        let what = match &mut op.kind {
            // Its next step that loses something asks by itself. To ask here too would be a second question.
            OpKind::Permit { at: Some(_) } if op.operation && op.phase == Phase::Running => {
                op.used = true;
                "a permit from before the restore is taken back"
            }
            OpKind::Permit { at } => {
                let given = at.take().is_some() || !op.signed_by.is_empty();
                op.signed_by.clear();
                // Signed after the backup and used then, such a signature would count a second time. It is older than
                // the question now.
                op.created = now;
                if given { "a permit from before the restore is taken back" } else { "" }
            }
            OpKind::Question { answer, question, .. } if answer.is_some() => {
                *answer = None;
                if question.is_empty() {
                    // Answered before anybody had asked. The question comes with its own words.
                    tx.drop_row(op);
                    continue;
                }
                "an answer from before the restore is taken back"
            }
            OpKind::Question { .. } | OpKind::Plain | OpKind::Claim { .. } => continue,
        };
        if !what.is_empty() {
            tx.audit(None, what, Value::map([("operation", op.id.as_str().into())]));
        }
        tx.put(op);
    }
}

/// Disks that a machine was told to destroy, and that it has not said to be gone. They are kept again, as before that
/// order, and the class asks for the next one. Disks of a test environment are not among them: their end cannot be
/// taken back, and they exist only in installations for tests.
fn orders(v: &View, tx: &mut Tx) {
    let captures = v.rows::<CaptureRow>("");
    for r in v.rows::<VolumeRow>("") {
        if matches!(answer(&r), Some(VolumeIs::Destroyed | VolumeIs::Missing)) {
            continue;
        }
        let captured = captures.iter().find_map(|c| Some((c, c.disks.iter().find(|d| d.is == r.volume)?)));
        let (want, cloud) = match (&r.want, captured) {
            (VolumeWant::Destroyed, Some((c, d))) => {
                let (of, capture, key) = (d.of.clone(), c.id.clone(), d.key.clone());
                // Never made a second time.
                (VolumeWant::Captured { of, capture, first: false, key, key_of: None }, r.cloud.clone())
            }
            (VolumeWant::Destroyed, None) => (VolumeWant::Trashed, r.cloud.clone()),
            (VolumeWant::ImageGone { .. }, _) => {
                (VolumeWant::Released, r.cloud.clone().map(|c| CloudDisk { released: true, ..c }))
            }
            _ => continue,
        };
        let detail = Value::map([("volume", r.volume.as_str().into())]);
        tx.audit(v.object(&r.volume).as_ref(), "a disk is kept until somebody signs again", detail);
        // With the same number: a machine that has heard a later order passes over this one, as over the one before.
        tx.put(VolumeRow { want, cloud, state: None, text: String::new(), ..r });
    }
}

/// What lets somebody in, or allows something, for a time.
fn doors(v: &View, tx: &mut Tx) {
    v.rows::<SessionRow>("").into_iter().for_each(|s| tx.drop_row(s));
    let now = tx.now;
    // These rows stay, so that nobody uses a token twice.
    for j in v.rows::<JobRow>("").into_iter().filter(|j| j.until > now) {
        tx.put(JobRow { until: now, ..j });
    }
    for t in v.rows::<TokenRow>("").into_iter().filter(|t| t.until > now) {
        tx.put(TokenRow { until: now, ..t });
    }
    // A machine that is lost now may be another one than the one that somebody wanted to be off.
    for p in v.rows::<PowerRow>("").into_iter().filter(|p| p.cut.is_some()) {
        tx.put(PowerRow { cut: None, said: String::new(), ..p });
    }
    for h in v.rows::<HistoryRow>("").into_iter().filter(|h| h.open_until > 0) {
        tx.put(HistoryRow { open_until: 0, open_to: None, ..h });
    }
}
