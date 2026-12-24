//! Who may use what does not belong to one namespace alone: a zone of names, and an account in a cloud.
//! A role says what a person may do inside a namespace. Without this, anybody who may change one namespace
//! could take the name of another team's service, or write to any account that the broker knows.
//!
//! As with roles, nothing is limited until somebody begins: while there is neither a role nor an entry
//! here, everybody may do everything.
//!
//! Prior art: Kubernetes lets any Ingress or Gateway claim any host, and leaves the limit to policy
//! engines; Gateway API added `allowedRoutes` with namespaces; Config Connector binds a namespace to a
//! Google project by an annotation that only an administrator may set.
//!
//! The first role or share would stop what others have in use, so it is refused until somebody says what to do with it.
//! Prior art: `kubectl auth reconcile` computes what is missing and extra without a write (kubernetes v1.34.0,
//! component-helpers/auth/rbac/reconciliation/reconcile_role.go, `Confirm`), but knows only rules, not who needs them;
//! IAM Access Analyzer shows the findings of a policy before it counts, but only when somebody asks. Here nobody has to
//! ask, and only what is in use counts.
use crate::{
    cloud::AccountRow,
    db::{Db, NamespaceRow, Row, SourceRow, Tx, View},
    people::GrantRow,
};
use kermanich_model::{Id, Object, State, Value};
use kermanich_proto::{
    Fault,
    cluster::{ClusterReply, ClusterRequest, InUse, Share, ShareOf},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShareRow {
    #[serde(skip)]
    pub rev: u64,
    pub share: Share,
    pub by: String,
    pub since: u64,
}
impl Row for ShareRow {
    const TABLE: &'static str = "shares";
    fn key(&self) -> String {
        key(&self.share)
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}

/// Whether it may also change the account is no part of it.
fn key(s: &Share) -> String {
    format!("{}/{}{}", s.of.name(), s.name, s.namespace)
}

/// `path` is this namespace or lies below it.
pub fn covers(above: &str, path: &str) -> bool {
    above == "/" || path == above || path.strip_prefix(above).is_some_and(|r| r.starts_with('/'))
}
/// Read once, for many questions.
pub struct Shares(Option<Vec<Share>>);
impl Shares {
    pub fn of(v: &View) -> Shares {
        let all: Vec<Share> = v.rows::<ShareRow>("").into_iter().map(|r| r.share).collect();
        Shares((!all.is_empty() || !v.rows::<GrantRow>("").is_empty()).then_some(all))
    }
    /// The whole installation may use everything.
    fn may(&self, path: &str, fits: impl Fn(&Share) -> bool) -> bool {
        let Some(all) = &self.0 else { return true };
        path == "/" || all.iter().any(|s| covers(&s.namespace, path) && fits(s))
    }
    pub fn zone(&self, path: &str, name: &str) -> bool {
        let below = |z: &str| name == z || name.strip_suffix(z).is_some_and(|r| r.ends_with('.'));
        self.may(path, |s| s.of == ShareOf::Zone && below(&s.name))
    }
    fn lets(&self, s: &Share) -> bool {
        match s.of {
            ShareOf::Zone => self.zone(&s.namespace, &s.name),
            ShareOf::Account => self.account(&s.namespace, &s.name, s.manage),
        }
    }
    pub fn account(&self, path: &str, account: &str, manage: bool) -> bool {
        self.may(path, |s| s.of == ShareOf::Account && s.name == account && (s.manage || !manage))
    }
}
/// Whether the object of a `Domain` may have this name. The names of services belong to the services.
pub fn named(shares: &Shares, v: &View, o: &Object, name: &str, installation: &str) -> bool {
    !of_services(name, installation) && shares.zone(&v.path(&o.namespace), name)
}
pub fn of_services(name: &str, installation: &str) -> bool {
    let own = crate::compile::domain("/", installation);
    name == own || name.ends_with(&format!(".{own}"))
}

/// The command that gives it.
pub fn command(s: &Share) -> String {
    let more = if s.manage { " --manage" } else { "" };
    format!("kermanich share {} {} {}{more}", s.of.name(), s.name, s.namespace)
}

/// What a namespace uses, and the smallest share that lets it go on.
#[derive(Debug, PartialEq)]
pub struct Missing {
    pub share: Share,
    /// Such as `Domain/pay`.
    pub by: BTreeSet<String>,
}
/// What somebody is about to do with roles and shares.
#[derive(Clone, Copy)]
pub enum Change<'a> {
    Role,
    Give(&'a Share),
    Take(&'a Share),
}
impl Change<'_> {
    fn after(self, v: &View) -> Shares {
        let mut all = list(v);
        let limited = match self {
            Change::Role => true,
            Change::Give(s) => {
                all.retain(|x| key(x) != key(s));
                all.push(s.clone());
                true
            }
            Change::Take(s) => {
                all.retain(|x| key(x) != key(s));
                // Without the last one, everybody may do everything again.
                !all.is_empty() || !v.rows::<GrantRow>("").is_empty()
            }
        };
        Shares(limited.then_some(all))
    }
}
/// What a change would stop: what is in use, may be used now, and could not be used after it. Taking a role away never
/// stops anything: a share belongs to a namespace and not to a person, and without the last role there is at most one
/// limit less.
pub fn stops(v: &View, before: &Shares, after: &Shares) -> Vec<Missing> {
    let mut used: Vec<(Share, String)> = vec![];
    for o in v.of_kind("Domain").iter().filter(|o| o.state != State::Retiring) {
        if let Some(n) = crate::builtin::domain::name(o) {
            // No list says where the zones of others begin, so only the name itself is offered.
            let name = n.strip_prefix("*.").unwrap_or(&n).to_owned();
            let namespace = v.path(&o.namespace);
            used.push((Share { of: ShareOf::Zone, name, namespace, manage: false }, o.label()));
        }
    }
    let spaces = v.rows::<NamespaceRow>("");
    for a in v.rows::<AccountRow>("") {
        let own = spaces.iter().filter(|n| n.target == a.target && !n.leaving).map(|n| n.path.clone());
        let there = v.of_target(&a.target).into_iter().filter(|o| crate::cloud::in_cloud(&o.kind));
        let mut paths: BTreeSet<String> = own.chain(there.map(|o| v.path(&o.namespace))).collect();
        paths.retain(|p| p.starts_with('/'));
        let folder = v.row::<SourceRow>(a.target.as_str()).map_or_else(|| a.target.to_string(), |s| s.folder);
        used.extend(paths.into_iter().map(|namespace| {
            let name = a.place.account.clone();
            (Share { of: ShareOf::Account, name, namespace, manage: a.manage }, folder.clone())
        }));
    }
    // A wide share comes before those that it makes needless.
    used.sort_by_key(|(s, _)| {
        let parts = |t: &str, by: char| t.split(by).filter(|p| !p.is_empty()).count();
        (
            s.of == ShareOf::Account,
            !s.manage,
            parts(&s.name, '.'),
            parts(&s.namespace, '/'),
            s.namespace.clone(),
            s.name.clone(),
        )
    });
    let mut out: Vec<Missing> = vec![];
    for (s, by) in used.into_iter().filter(|(s, _)| before.lets(s) && !after.lets(s)) {
        match out.iter_mut().find(|m| Shares(Some(vec![m.share.clone()])).lets(&s)) {
            Some(m) => {
                m.by.insert(by);
            }
            None => out.push(Missing { share: s, by: BTreeSet::from([by]) }),
        }
    }
    out
}
/// Called before a role or share is written. Refused while it would stop something in use, until somebody says what to do
/// with it. All that it writes is in `tx`, so role and shares are there together or not at all. `again` is the command of
/// the caller.
pub fn ask(
    v: &View,
    tx: &mut Tx,
    who: &str,
    change: Change,
    in_use: Option<InUse>,
    again: &str,
) -> Result<(), Fault> {
    let before = Shares::of(v);
    let all = stops(v, &before, &change.after(v));
    if all.is_empty() {
        return Ok(());
    }
    let Some(in_use) = in_use else { return Err(would_stop(&all, change, before.0.is_none(), again)) };
    for m in all {
        let s = m.share;
        let d = [
            (s.of.name(), s.name.as_str().into()),
            ("namespace", s.namespace.as_str().into()),
            ("manage", s.manage.into()),
        ];
        match in_use {
            InUse::Share => {
                tx.audit(None, "share given", Value::map(d));
                tx.put(ShareRow { rev: 0, share: s, by: who.into(), since: tx.now });
            }
            InUse::Lose => tx.audit(None, "in use without a share", Value::map(d)),
        }
    }
    Ok(())
}
/// Lines in one answer. `--keep` gives all of them, however many there are.
const SHOWN: usize = 100;
fn would_stop(all: &[Missing], change: Change, begins: bool, again: &str) -> Fault {
    let limited =
        "a namespace needs a share for each name and each account of a cloud, also for those in use. These";
    let mut text = match change {
        Change::Role => format!("With the first role, {limited} would stop:"),
        Change::Give(_) if begins => format!("With the first share, {limited} would stop:"),
        Change::Give(_) => {
            "This share allows less than the one before. These are in use and would stop:".into()
        }
        Change::Take(_) => "Without this share, these are in use and would stop:".into(),
    };
    text.insert_str(0, "nothing was changed. ");
    let shown = &all[..all.len().min(SHOWN)];
    let more = all.len() - shown.len();
    for m in shown {
        let s = &m.share;
        let what = match (s.of, s.manage) {
            (ShareOf::Zone, _) => format!("the name {}", s.name),
            (ShareOf::Account, true) => format!("changes in the account {}", s.name),
            (ShareOf::Account, false) => format!("plans for the account {}", s.name),
        };
        let mut by: Vec<&str> = m.by.iter().take(3).map(String::as_str).collect();
        let rest = format!("{} more", m.by.len().saturating_sub(3));
        by.extend((m.by.len() > 3).then_some(rest.as_str()));
        text += &format!("\n{}: {what} ({})", s.namespace, by.join(", "));
    }
    let rest = if more > 0 { format!("\n  and {more} more") } else { String::new() };
    text += rest.replace("  ", "").as_str();
    let commands = |first: &str| {
        let one = |(n, m): (usize, &Missing)| {
            format!("\n  {}{}", command(&m.share), if n == 0 { first } else { "" })
        };
        shown.iter().enumerate().map(one).collect::<String>() + &rest
    };
    let fix = match change {
        // The first one already limits all others, so it would ask as well.
        _ if begins => format!(
            "{again} --keep\n  gives the missing shares in the same step, and nothing stops\nor give them yourself, \
             one right after the other:{}\nor let them stop: ",
            commands(" --yes")
        ),
        // Only smaller ones help.
        Change::Take(s) if all.iter().all(|m| key(&m.share) != key(s)) => {
            format!("first give shares for only what is in use:{}\nor let them stop: ", commands(""))
        }
        _ => "to let them stop: ".into(),
    };
    Fault::new("WouldStop", text).fix(format!("{fix}{again} --yes"))
}

/// Objects that may do more or less after a change of this share or role.
pub fn concerned(v: &View, table: &str, row: &str) -> Vec<Id> {
    let (shares, roles) = (v.rows::<ShareRow>("").len(), v.rows::<GrantRow>("").len());
    // The first of all and the last of all concern everybody, the other roles nobody.
    let turns = shares + roles <= 1;
    let mut parts = row.splitn(3, '/');
    let (of, name, namespace) = (parts.next(), parts.next(), parts.next());
    let namespace = format!("/{}", namespace.unwrap_or_default());
    if table == "grants" && !turns {
        return vec![];
    }
    let mut out: Vec<Id> = vec![];
    let near = |o: &Object| turns || covers(&namespace, &v.path(&o.namespace));
    if turns || of == Some(ShareOf::Zone.name()) {
        out.extend(v.of_kind("Domain").iter().filter(|o| near(o)).map(|o| o.id.clone()));
    }
    if turns || of == Some(ShareOf::Account.name()) {
        for a in v.rows::<AccountRow>("").iter().filter(|a| turns || name == Some(a.place.account.as_str())) {
            let its =
                v.of_target(&a.target).into_iter().filter(|o| crate::cloud::in_cloud(&o.kind) && near(o));
            out.extend(its.map(|o| o.id));
        }
    }
    out
}

/// `None`: not about this.
pub async fn answer(db: &Db, who: &str, q: &ClusterRequest) -> Option<Result<ClusterReply, Fault>> {
    Some(match q {
        ClusterRequest::Shares => Ok(ClusterReply::Shares(list(&db.view()))),
        ClusterRequest::Share(s) => change(db, who, s, true, None).await,
        ClusterRequest::ShareFirst { share, in_use } => change(db, who, share, true, Some(*in_use)).await,
        ClusterRequest::Unshare(s) => change(db, who, s, false, None).await,
        ClusterRequest::UnshareInUse(s) => change(db, who, s, false, Some(InUse::Lose)).await,
        _ => return None,
    })
}
fn list(v: &View) -> Vec<Share> {
    v.rows::<ShareRow>("").into_iter().map(|r| r.share).collect()
}
async fn change(
    db: &Db,
    who: &str,
    s: &Share,
    give: bool,
    in_use: Option<InUse>,
) -> Result<ClusterReply, Fault> {
    let mut s = s.clone();
    if s.of == ShareOf::Zone {
        s.name = s.name.trim_end_matches('.').to_ascii_lowercase();
        s.manage = false;
    }
    let good = match s.of {
        ShareOf::Zone => crate::builtin::domain::valid(&s.name),
        ShareOf::Account => {
            !s.name.is_empty() && s.name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        }
    };
    let space =
        |n: &str| n == "/" || n.strip_prefix('/').is_some_and(|n| n.split('/').all(|p| !p.is_empty()));
    if !good || !space(&s.namespace) {
        return Err(Fault::new(
            "BadName",
            "write a zone such as corp.example or the ID of an account, and a namespace such as /shop",
        ));
    }
    loop {
        let (v, mut tx) = (db.view(), db.tx(who));
        // Again here, so that a right that was just taken away is not used.
        let q = kermanich_proto::client::Request::Cluster(match give {
            true => ClusterRequest::Share(s.clone()),
            false => ClusterRequest::Unshare(s.clone()),
        });
        crate::people::check(&v, who, &q)?;
        let mut row = ShareRow { rev: 0, share: s.clone(), by: who.into(), since: tx.now };
        let old = v.row::<ShareRow>(&row.key());
        let d = [
            (s.of.name(), s.name.as_str().into()),
            ("namespace", s.namespace.as_str().into()),
            ("manage", s.manage.into()),
        ];
        if give {
            row.rev = old.map_or(0, |o| o.rev);
            tx.audit(None, "share given", Value::map(d));
            tx.put(row);
            // After it, because a share for what is in use may be the same one with more rights.
            ask(&v, &mut tx, who, Change::Give(&s), in_use, &command(&s))?;
        } else {
            let old = old.ok_or_else(|| {
                Fault::new("NotFound", format!("{} has no share of {}", s.namespace, s.name))
            })?;
            tx.audit(None, "share taken away", Value::map(d));
            let again = format!("{} --remove", command(&Share { manage: false, ..s.clone() }));
            ask(&v, &mut tx, who, Change::Take(&s), in_use, &again)?;
            tx.drop_row(old);
        }
        match db.commit(tx).await {
            Ok(_) => return Ok(ClusterReply::Shares(list(&db.view()))),
            Err(crate::db::WriteError::Conflict(_)) => crate::world::sleep_ms(5).await,
            Err(e) => return Err(e.into()),
        }
    }
}
