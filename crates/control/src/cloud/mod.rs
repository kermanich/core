//! Objects that live in somebody's account: which account, who lends the rights, how many calls.
//! Nothing here knows a particular cloud.
pub mod budget;
pub mod cost;
pub mod drift;
pub mod import;
pub mod lend;
pub mod line;
pub mod status;
pub mod sweep;

use crate::db::{Row, Tx, View};
use kermanich_file::Target;
use kermanich_model::{Action, Id, Object, PlanLine};
use kermanich_proto::{
    Fault,
    cloud::{InCloud, OnDrift, Place, Urgency},
};
use serde::{Deserialize, Serialize};

/// The account of one target.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccountRow {
    #[serde(skip)]
    pub rev: u64,
    pub target: Id,
    pub place: Place,
    pub manage: bool,
    pub on_drift: OnDrift,
}
impl Row for AccountRow {
    const TABLE: kermanich_store::Table = "accounts";
    fn key(&self) -> String {
        self.target.to_string()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}

pub fn in_cloud(kind: &str) -> bool {
    kermanich_types::get(kind).is_some_and(|d| d.cloud.is_some())
}
pub fn urgency(o: &Object) -> Urgency {
    if o.is_ready() { Urgency::Drift } else { Urgency::Change }
}
/// Where the object lives. The credential comes later, right before a call.
pub fn of(v: &View, o: &Object) -> Option<InCloud> {
    if !in_cloud(&o.kind) {
        return None;
    }
    let a: AccountRow = v.row(o.origin.target.as_ref()?.as_str())?;
    let urgency = urgency(o);
    // Taken away since the plan: kermanich goes on looking, and changes nothing more.
    let shares = crate::outside::Shares::of(v);
    let manage = a.manage && shares.account(&v.path(&o.namespace), &a.place.account, true);
    Some(InCloud {
        place: a.place,
        target: a.target.to_string(),
        manage,
        correct: false,
        credential: None,
        urgency,
    })
}

/// Why nothing is changed for a namespace although its target says `manage: true`.
pub fn lacks_share(v: &View, o: &Object) -> Option<Fault> {
    let a: AccountRow = v.row(o.origin.target.as_ref()?.as_str())?;
    lacking(&crate::outside::Shares::of(v), &a, &v.path(&o.namespace)).map(|c| {
        let text = format!(
            "its namespace has no share of the account {}, so nothing is changed there",
            a.place.account
        );
        Fault::new("NoShare", text).fix(format!("an owner of / gives it: `{c}`"))
    })
}
/// The command for the share that this namespace lacks.
pub fn lacking(shares: &crate::outside::Shares, a: &AccountRow, namespace: &str) -> Option<String> {
    let s = kermanich_proto::cluster::Share {
        of: kermanich_proto::cluster::ShareOf::Account,
        name: a.place.account.clone(),
        namespace: namespace.into(),
        manage: true,
    };
    (a.manage && !shares.account(namespace, &a.place.account, true)).then(|| crate::outside::command(&s))
}

/// What the files say about the account, against what is stored.
pub fn row(v: &View, t: &Target) -> Option<AccountRow> {
    let a = t.account.as_ref()?;
    Some(AccountRow {
        rev: v.row::<AccountRow>(t.id.as_str()).map_or(0, |r| r.rev),
        target: t.id.clone(),
        place: Place { cloud: a.cloud.clone(), account: a.account.clone(), region: a.region.clone() },
        manage: a.manage,
        on_drift: if a.correct { OnDrift::Correct } else { OnDrift::Report },
    })
}
/// Lines for a changed account. Objects never move between accounts, so that is refused.
pub fn plan(v: &View, t: &Target) -> Result<Vec<PlanLine>, Fault> {
    let old: Option<AccountRow> = v.row(t.id.as_str());
    let new = row(v, t);
    let Some(old) = old else { return Ok(vec![]) };
    let lives = || {
        let mut all = v.of_target(&t.id).into_iter();
        all.find(|o| {
            in_cloud(&o.kind)
                && (v.work(&o.id).handle.is_some() || v.row::<crate::db::Intent>(o.id.as_str()).is_some())
        })
    };
    if new.as_ref().map(|n| &n.place) != Some(&old.place)
        && let Some(o) = lives()
    {
        let text = format!(
            "{} and others of this target exist in {}. Objects never move between accounts",
            o.label(),
            old.place
        );
        return Err(Fault::new("OtherAccount", text)
            .fix("bring account and region back, and use another target for the other account"));
    }
    let Some(new) = new else { return Ok(vec![]) };
    let mut out = Vec::new();
    let mut line = |path: &str, a: bool, b: bool, why: &str| {
        if a != b {
            let mut l = PlanLine::new(format!("Account/{}", new.place.account), Action::Change);
            (l.path, l.before, l.after, l.why) = (path.into(), a.into(), b.into(), why.into());
            out.push(l);
        }
    };
    line(
        "manage",
        old.manage,
        new.manage,
        if new.manage {
            "from now on kermanich changes this account"
        } else {
            "from now on it is only observed"
        },
    );
    line(
        "correct",
        old.on_drift == OnDrift::Correct,
        new.on_drift == OnDrift::Correct,
        "what happens to changes that nobody ordered",
    );
    Ok(out)
}
pub fn write(tx: &mut Tx, v: &View, t: &Target) {
    if let Some(new) = row(v, t)
        && v.row::<AccountRow>(t.id.as_str()).as_ref() != Some(&new)
    {
        tx.put(new);
    }
}
