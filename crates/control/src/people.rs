//! Who may do what. A grant gives a person a role in a namespace and everything below it. Grants add up.
use crate::{
    ci::BY_JOB,
    db::{Db, OpRow, Row, View},
    signin::{BY_PROVIDER, PersonRow},
};
use kermanich_model::Value;
use kermanich_proto::{
    Fault,
    client::Request,
    cloud::CloudRequest,
    cluster::{ClusterReply, ClusterRequest, GrantView, KeyView, Role},
    join::JoinToken,
    look::Question,
    node::CoreAt,
    tls::PublicKey,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GrantRow {
    #[serde(skip)]
    pub rev: u64,
    pub person: String,
    pub namespace: String,
    pub role: Role,
    pub by: String,
    pub since: u64,
}
impl Row for GrantRow {
    const TABLE: &'static str = "grants";
    fn key(&self) -> String {
        format!("{}{}", self.person, self.namespace)
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeyRow {
    #[serde(skip)]
    pub rev: u64,
    pub key: PublicKey,
    pub person: String,
    pub by: String,
    pub since: u64,
    pub used: u64,
}
impl Row for KeyRow {
    const TABLE: &'static str = "person_keys";
    fn key(&self) -> String {
        self.key.fingerprint()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}
const BY_KEY: &str = " (key)";
/// The name of a person who has proven this key over the network. The key of somebody who is blocked is a key that nobody
/// knows, so its answer tells nothing.
pub fn by_key(v: &View, key: &PublicKey, now: u64) -> Option<String> {
    match v.row::<KeyRow>(&key.fingerprint()) {
        Some(k) => (!is_blocked(v, &k.person)).then(|| k.person + BY_KEY),
        None => crate::signin::by_key(v, key, now).or_else(|| crate::ci::by_key(v, key, now)),
    }
}
/// Whether an owner has shut out whoever comes with this name: at a machine, with a key, at the console, or from the
/// provider. A name is one person, as for the roles.
pub fn is_blocked(v: &View, who: &str) -> bool {
    let mut name = who;
    while login(name) != name {
        name = login(name);
    }
    !always(name) && v.row::<PersonRow>(name).is_some_and(|p| p.blocked)
}
/// Nobody shuts these out. Root on a member can write its files anyway, and the administrator key is for the day on which
/// nobody else gets in.
fn always(name: &str) -> bool {
    ["root", ADMINISTRATOR].contains(&name)
}
/// Before somebody is blocked or removed: does that shut out the last who can undo it?
pub fn can_be_shut_out(who: &str, name: &str) -> Result<(), Fault> {
    if name == ADMINISTRATOR {
        let f = "the administrator key is for the day on which nobody else gets in, so it is taken away by itself";
        return Err(Fault::new("NotAllowed", f).fix("kermanich key list, then key remove"));
    }
    if name == "root" {
        return Err(Fault::new("NotAllowed", "whoever is root on a member can write its files anyway"));
    }
    if !first(who) && same(login(who), name) {
        let f = Fault::new("NotAllowed", "you would shut yourself out");
        return Err(f.fix("another owner of / does it, or root on a member"));
    }
    Ok(())
}
/// For emergencies: may do everything, without any role. Whoever uses it is seen by all.
const ADMINISTRATOR: &str = "administrator";
fn is_administrator(who: &str) -> bool {
    who.strip_suffix(BY_KEY) == Some(ADMINISTRATOR)
}
const HOUR_MS: u64 = 3_600_000;
const ALERT_MS: u64 = 7 * 24 * HOUR_MS;
/// What `status` and the console tell everybody.
pub fn alerts(v: &View, now: u64) -> Vec<String> {
    let used = |k: &KeyRow| k.person == ADMINISTRATOR && k.used > 0 && now.saturating_sub(k.used) < ALERT_MS;
    // Which of several keys it was is not known, so none is named.
    let say = |k: KeyRow| {
        let at = jiff::Timestamp::from_millisecond(k.used as i64).map(|t| format!("{t:.0}"));
        format!(
            "an administrator key was used at {}. If none of you did it: kermanich key list, then key remove",
            at.unwrap_or_default()
        )
    };
    v.rows::<KeyRow>("").into_iter().filter(used).map(say).collect()
}
/// The log says when somebody came over the network, once an hour.
pub async fn note(db: &Db, who: &str) -> Result<(), Fault> {
    let Some(person) = who.strip_suffix(BY_KEY) else { return Ok(()) };
    let (v, mut tx) = (db.view(), db.tx(who));
    for mut k in v.rows::<KeyRow>("").into_iter().filter(|k| k.person == person) {
        if k.used + HOUR_MS <= tx.now {
            k.used = tx.now;
            tx.audit(None, "signed in with a key", Value::map([("person", person.into())]));
            tx.put(k);
            return match db.commit(tx).await {
                // Somebody else notes the same, or nobody can write now. Reading goes on.
                Ok(_) | Err(crate::db::WriteError::Conflict(_)) => Ok(()),
                Err(e) => {
                    eprintln!("core: {who} signed in, which could not be noted: {}", Fault::from(e).text);
                    Ok(())
                }
            };
        }
    }
    Ok(())
}

/// `/shop` covers `/shop` and `/shop/web`, not `/shopping`.
fn covers(above: &str, path: &str) -> bool {
    above == "/" || path.strip_prefix(above).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}
/// The console writes `alice (ui)`.
fn login(who: &str) -> &str {
    [" (ui)", BY_KEY, BY_PROVIDER].iter().find_map(|s| who.strip_suffix(s)).unwrap_or(who)
}

/// The same person at the computer, with a key and in the console. A name at the sign-in provider is another one: who
/// has it there is not for us to say.
pub fn same(a: &str, b: &str) -> bool {
    let person = |w: &str| -> String {
        let w = w.strip_suffix(" (ui)").unwrap_or(w);
        w.strip_suffix(BY_KEY).unwrap_or(w).to_owned()
    };
    person(a) == person(b)
}

/// What one person may do.
#[derive(PartialEq)]
pub struct Rights(Option<Vec<GrantRow>>);
impl Rights {
    pub fn of(v: &View, who: &str) -> Rights {
        let mut all = v.rows::<GrantRow>("");
        if is_administrator(who) {
            return Rights(None);
        }
        // Also what a member passes on that has not heard of it yet.
        if is_blocked(v, who) {
            return Rights(Some(vec![]));
        }
        if who.ends_with(BY_JOB) {
            return Rights(Some(crate::ci::rights(v, who)));
        }
        // Only what an owner or a group gives. That there are no roles yet opens nothing.
        if let Some(name) = who.strip_suffix(BY_PROVIDER) {
            let groups = crate::signin::groups(v, name);
            all.retain(|g| {
                g.person == name
                    || g.person.strip_prefix("group:").is_some_and(|n| groups.iter().any(|x| x == n))
            });
            return Rights(Some(all));
        }
        // Whoever is root on a member can write its files anyway. Without any grant nothing has changed
        // since there were no roles: the group of the socket decides.
        // That never holds for somebody on another machine.
        if !who.ends_with(BY_KEY) && (login(who) == "root" || all.is_empty()) {
            return Rights(None);
        }
        // The console looks at everything once, for all who are signed in there.
        // So a narrow role does not hide anything from people who may sign in at the console.
        let console = who == "kermanich-ui";
        all.retain(|g| g.person == login(who) && !console);
        if console {
            all.push(GrantRow {
                rev: 0,
                person: who.into(),
                namespace: "/".into(),
                role: Role::Viewer,
                by: String::new(),
                since: 0,
            });
        }
        Rights(Some(all))
    }
    pub fn may(&self, role: Role, namespace: &str) -> bool {
        match &self.0 {
            None => true,
            Some(l) => l.iter().any(|g| g.role >= role && covers(&g.namespace, namespace)),
        }
    }
    /// A key that may only plan, or somebody who may change what is there anyway.
    pub fn need_plan(&self, namespace: &str) -> Result<(), Fault> {
        let mut own = self.0.iter().flatten();
        match own.any(|g| g.role == Role::Planner && covers(&g.namespace, namespace)) {
            true => Ok(()),
            false => self.need(Role::Developer, namespace).map_err(|mut f| {
                f.text = format!("this needs the role `planner` or `developer` in {namespace}");
                f
            }),
        }
    }
    pub fn need(&self, role: Role, namespace: &str) -> Result<(), Fault> {
        match self.may(role, namespace) {
            true => Ok(()),
            false => {
                Err(Fault::new("NotAllowed", format!("this needs the role `{}` in {namespace}", role.name()))
                    .fix("an owner of / gives it: kermanich role grant"))
            }
        }
    }
}

/// Everybody with this role there. Empty: there are no roles yet.
pub fn who_may(v: &View, role: Role, namespace: &str) -> Vec<String> {
    let all = v.rows::<GrantRow>("").into_iter();
    let its = all.filter(|g| g.role >= role && covers(&g.namespace, namespace) && !is_blocked(v, &g.person));
    its.map(|g| g.person).collect::<std::collections::BTreeSet<_>>().into_iter().collect()
}

/// Whether somebody may send files. The console asks for others, who are checked afterwards.
pub fn sends_files(v: &View, who: &str) -> bool {
    who == "kermanich-ui"
        || Rights::of(v, who)
            .0
            .is_none_or(|l| l.iter().any(|g| g.role >= Role::Tester || g.role == Role::Planner))
}

/// What a request needs. `None`: whoever answers it looks itself, because the place is inside the files,
/// or leaves out what the person may not see.
fn needs(v: &View, q: &Request) -> Option<(Role, String)> {
    use Role::{Developer, Operator, Owner, Viewer};
    let root = || "/".to_owned();
    // An operation that nobody knows is refused later. Until then it belongs to the owner of everything.
    let of_operation = |id: &str| {
        if let Some(plan) = id.strip_prefix(crate::operations::PLAN) {
            return crate::operations::place_of_plan(v, plan);
        }
        let op = v.row::<OpRow>(id).and_then(|o| v.object(&o.object));
        op.map_or_else(root, |o| v.path(&o.namespace))
    };
    Some(match q {
        Request::Explain { .. }
        | Request::List { .. }
        | Request::Plan { .. }
        | Request::Cloud(CloudRequest::Price { .. })
        | Request::Apply { .. }
        | Request::Sync { .. } => {
            return None;
        }
        Request::Get { namespace, .. }
        | Request::Copies { namespace, .. }
        | Request::Why { namespace, .. }
        | Request::Reach { namespace, .. }
        | Request::History { namespace, .. }
        | Request::Logs { namespace, .. }
        | Request::Runs { namespace, .. } => (Viewer, namespace.clone()),
        // Several places, so `check` looks at them.
        Request::Look(Question::MayDeploy { .. }) => return None,
        // The target says which places count.
        Request::Env(_) => return None,
        Request::Look(Question::Rollouts { of }) => (Viewer, of.as_ref().map_or_else(root, |o| o.0.clone())),
        Request::Look(Question::Network { namespace, .. }) => (Viewer, namespace.clone()),
        Request::Look(Question::Versions | Question::Pulls | Question::Machine { .. }) => (Viewer, root()),
        Request::Usage { of } => (Viewer, of.as_ref().map_or_else(root, |o| o.0.clone())),
        Request::WorkflowRuns { of } => (Viewer, of.as_ref().map_or_else(root, |o| o.0.clone())),
        Request::Operation { id } | Request::Approval { id } => (Viewer, of_operation(id)),
        // These show everything at once.
        Request::Status
        | Request::Watch
        | Request::Activity { .. }
        | Request::Source { .. }
        | Request::Commits { .. }
        | Request::Operations { .. }
        | Request::Approvers => (Viewer, root()),
        Request::Run { namespace, .. }
        | Request::Undelete { namespace, .. }
        | Request::StartWorkflow { namespace, .. } => (Developer, namespace.clone()),
        Request::SetSecret { namespace, .. }
        | Request::Operate { namespace, .. }
        | Request::Claim { namespace, .. }
        | Request::Rollout { namespace, .. } => (Operator, namespace.clone()),
        Request::Allow { id, .. } | Request::Answer { question: id, .. } | Request::Cancel { id } => {
            (Operator, of_operation(id))
        }
        // The signature says who it is and what for.
        Request::Approve { .. } => (Viewer, root()),
        Request::Cloud(CloudRequest::Status) => (Viewer, root()),
        Request::Cloud(_) => (Operator, root()),
        // Past every NetworkPolicy, but the program still asks for its password.
        Request::Connect { namespace, .. } => (Operator, namespace.clone()),
        // Whoever runs commands in a copy reads its secrets.
        Request::Exec { namespace, .. } => (Owner, namespace.clone()),
        Request::AcceptHistory { .. }
        | Request::AddApprover(_)
        | Request::RemoveApprover { .. }
        | Request::As { .. }
        | Request::AsSignedIn { .. } => (Owner, root()),
        // Only the console and the computer itself, and whoever answers looks at that.
        Request::SignIn(_) => return None,
        Request::Cluster(ClusterRequest::Limits { namespace }) => (Viewer, namespace.clone()),
        // Whoever lives under a limit does not move it.
        Request::Cluster(ClusterRequest::SetLimit { namespace, .. }) => {
            (Owner, crate::limits::above(namespace).into())
        }
        // The place may take money for it.
        Request::Cluster(ClusterRequest::CheckBackups { namespace, .. }) => (Operator, namespace.clone()),
        Request::Cluster(q) => match q {
            // It shows a token, and no person asks.
            ClusterRequest::JoinMember(_)
            | ClusterRequest::AskMember(_)
            | ClusterRequest::StillMember { .. } => return None,
            ClusterRequest::Limits { .. }
            | ClusterRequest::SetLimit { .. }
            | ClusterRequest::CheckBackups { .. } => unreachable!("above"),
            ClusterRequest::Nodes
            | ClusterRequest::Alerts
            | ClusterRequest::Health
            | ClusterRequest::Updates
            | ClusterRequest::Power
            | ClusterRequest::Ceph
            | ClusterRequest::Issuer
            | ClusterRequest::Authorities
            | ClusterRequest::Members
            | ClusterRequest::Asking
            | ClusterRequest::AboutNode { .. }
            | ClusterRequest::Content
            | ClusterRequest::Format
            | ClusterRequest::Grants
            | ClusterRequest::Shares
            | ClusterRequest::Keys => (Viewer, root()),
            ClusterRequest::Drain { .. }
            | ClusterRequest::Undrain { .. }
            | ClusterRequest::CloseNode { .. }
            | ClusterRequest::OpenNode { .. }
            | ClusterRequest::QuietAlerts { .. }
            | ClusterRequest::TestAlerts
            | ClusterRequest::StartUpdates
            | ClusterRequest::StopUpdates { .. }
            | ClusterRequest::CheckPower { .. }
            | ClusterRequest::SwitchOn { .. }
            | ClusterRequest::HandOver
            | ClusterRequest::HandOverTo { .. } => (Operator, root()),
            ClusterRequest::AddNode { .. }
            | ClusterRequest::ReplaceKey { .. }
            | ClusterRequest::AcceptNode { .. }
            | ClusterRequest::Label { .. }
            | ClusterRequest::ConfirmDead { .. }
            | ClusterRequest::RemoveNode { .. }
            | ClusterRequest::SetPower { .. }
            | ClusterRequest::SetCeph { .. }
            | ClusterRequest::AddMember { .. }
            | ClusterRequest::AcceptMember { .. }
            | ClusterRequest::RetireMember { .. }
            | ClusterRequest::RetireMembers { .. }
            | ClusterRequest::RaiseFormat { .. }
            | ClusterRequest::Grant { .. }
            | ClusterRequest::GrantFirst { .. }
            | ClusterRequest::Ungrant { .. }
            | ClusterRequest::AddKey { .. }
            | ClusterRequest::RemoveKey { .. }
            | ClusterRequest::Share(_)
            | ClusterRequest::ShareFirst { .. }
            | ClusterRequest::Unshare(_)
            | ClusterRequest::UnshareInUse(_)
            | ClusterRequest::SaveStore
            | ClusterRequest::SetIssuer { .. }
            | ClusterRequest::NewIssuerKey
            | ClusterRequest::NewAuthority { .. }
            | ClusterRequest::UseAuthority { .. }
            | ClusterRequest::UseIssuerKey { .. }
            | ClusterRequest::DropIssuerKeys { .. }
            | ClusterRequest::BackedUp(_)
            | ClusterRequest::WentAlone { .. }
            | ClusterRequest::WithoutBackup { .. }
            | ClusterRequest::BackupChore { .. }
            | ClusterRequest::BackupChoreDone(_)
            | ClusterRequest::BackupKeys { .. }
            | ClusterRequest::BackupsIn { .. }
            | ClusterRequest::AdoptBackups { .. }
            | ClusterRequest::People
            | ClusterRequest::CiRules
            | ClusterRequest::CiAllow(_)
            | ClusterRequest::CiForget { .. }
            | ClusterRequest::SetProvider(_)
            | ClusterRequest::ChangePerson { .. }
            | ClusterRequest::Release { .. } => (Owner, root()),
        },
    })
}
pub fn check(v: &View, who: &str, q: &Request) -> Result<(), Fault> {
    // Before everything else: some requests need no role, and a test environment that somebody has needs none either.
    if is_blocked(v, who) {
        return Err(Fault::new("Blocked", "an owner has shut you out here").fix("ask an owner of /"));
    }
    if who.ends_with(BY_PROVIDER) && crate::signin::refused(q) {
        return Err(Fault::new(
            "NotAllowed",
            "a sign-in with the provider never opens this, whatever the role",
        )
        .fix("do it on a machine of the core, or with a key: kermanich key add"));
    }
    let rights = Rights::of(v, who);
    // It only reads sooner what is in Git already.
    if matches!(q, Request::Sync { .. }) {
        return match &rights.0 {
            Some(l) if l.iter().all(|g| g.role < Role::Developer) => rights.need(Role::Developer, "/"),
            _ => Ok(()),
        };
    }
    if let Request::Look(Question::MayDeploy { namespaces }) = q {
        // Nothing named means nothing known, and that is not a yes.
        if namespaces.is_empty() {
            return rights.need(Role::Developer, "/");
        }
        return namespaces.iter().try_for_each(|n| rights.need(Role::Developer, n));
    }
    if let Some(namespace) = inside(q)
        && let Some(e) = crate::pool::at(v, namespace)
    {
        // Whoever has it may do everything there. For others it is not enough that they may change the shop: the test of
        // somebody would meet what they did, or the pool would hand it out.
        match crate::pool::held(v, who, &e.path) {
            Ok(_) if e.is_of(who) => return Ok(()),
            Ok(_) => {}
            Err(f) => rights.need(Role::Operator, namespace).map_err(|_| f)?,
        }
    }
    match needs(v, q) {
        Some((role, namespace)) => rights.need(role, &namespace),
        None => Ok(()),
    }
}

/// The namespace of a request that acts on what runs there, or shows a secret.
fn inside(q: &Request) -> Option<&str> {
    match q {
        Request::Exec { namespace, .. }
        | Request::Connect { namespace, .. }
        | Request::Run { namespace, .. }
        | Request::StartWorkflow { namespace, .. }
        | Request::SetSecret { namespace, .. }
        | Request::Operate { namespace, .. }
        | Request::Rollout { namespace, .. } => Some(namespace),
        _ => None,
    }
}

/// `None`: not about grants.
pub async fn answer(
    db: &Db,
    cores: Vec<CoreAt>,
    who: &str,
    q: &ClusterRequest,
) -> Option<Result<ClusterReply, Fault>> {
    use ClusterRequest::{AddKey, Grant, GrantFirst, Grants, Keys, RemoveKey, Ungrant};
    let roles = matches!(q, Grants | Grant { .. } | GrantFirst { .. } | Ungrant { .. });
    if !roles && !matches!(q, Keys | AddKey { .. } | RemoveKey { .. }) {
        return None;
    }
    if matches!(q, AddKey { .. }) && cores.is_empty() {
        let f = Fault::new("NoAddress", "no member of the core listens on the network");
        return Some(Err(f.fix("kermanich setup --address <an address that people reach>")));
    }
    Some(change(db, cores, who, q).await)
}
/// May begin and end the time in which roles count.
fn first(who: &str) -> bool {
    who == "root" || is_administrator(who)
}
pub fn plain(person: &str) -> Result<(), Fault> {
    let odd = |c: char| c.is_control() || c.is_whitespace() || "/()".contains(c);
    match person.is_empty() || person.contains(odd) {
        true => Err(Fault::new("BadName", "write the login of a person")),
        false => Ok(()),
    }
}
async fn change(db: &Db, cores: Vec<CoreAt>, who: &str, q: &ClusterRequest) -> Result<ClusterReply, Fault> {
    loop {
        let (v, mut tx) = (db.view(), db.tx(who));
        // Again here, so that a right that was just taken away is not used.
        check(&v, who, &Request::Cluster(q.clone()))?;
        let said = |role: &str, person: &str, namespace: &str| {
            Value::map([("person", person.into()), ("namespace", namespace.into()), ("role", role.into())])
        };
        match q {
            ClusterRequest::Grant { person, namespace, role }
            | ClusterRequest::GrantFirst { person, namespace, role, .. } => {
                plain(person)?;
                let good = namespace == "/"
                    || namespace.strip_prefix('/').is_some_and(|n| n.split('/').all(|p| !p.is_empty()));
                if !good {
                    return Err(Fault::new("BadName", "write a namespace such as /shop, or /"));
                }
                if !first(who) && v.rows::<GrantRow>("").is_empty() {
                    let f = Fault::new(
                        "NotAllowed",
                        "the first grant ends the rule that everybody may do everything",
                    );
                    return Err(f.fix("do it as root"));
                }
                if (*role == Role::Planner && v.format() < 2) || (*role == Role::Tester && v.format() < 3) {
                    return Err(Fault::new(
                        "UpgradeNotFinished",
                        format!("older cores do not know the role `{}`", role.name()),
                    )
                    .fix("kermanich upgrade finish"));
                }
                let mut g = GrantRow {
                    rev: 0,
                    person: person.clone(),
                    namespace: namespace.clone(),
                    role: *role,
                    by: who.into(),
                    since: tx.now,
                };
                g.rev = v.row::<GrantRow>(&g.key()).map_or(0, |old| old.rev);
                let in_use = match q {
                    ClusterRequest::GrantFirst { in_use, .. } => Some(*in_use),
                    _ => None,
                };
                let at = if namespace == "/" { String::new() } else { format!(" --namespace {namespace}") };
                let command = format!("kermanich role grant {person} {}{at}", role.name());
                crate::outside::ask(&v, &mut tx, who, crate::outside::Change::Role, in_use, &command)?;
                tx.audit(None, "role granted", said(role.name(), person, namespace));
                tx.put(g);
            }
            ClusterRequest::Ungrant { person, namespace } => {
                let all = v.rows::<GrantRow>("");
                let Some(g) = all.iter().find(|g| g.person == *person && g.namespace == *namespace) else {
                    return Err(Fault::new("NotFound", format!("{person} has no role in {namespace}")));
                };
                if all.len() == 1 && !first(who) {
                    let f = Fault::new("NotAllowed", "without any grant everybody may do everything again");
                    return Err(f.fix("do it as root"));
                }
                tx.audit(None, "role taken away", said(g.role.name(), person, namespace));
                tx.drop_row(g.clone());
            }
            ClusterRequest::AddKey { person, key } => {
                plain(person)?;
                if person == ADMINISTRATOR && who != "root" {
                    let f = Fault::new("NotAllowed", "only root on a member makes an administrator key");
                    return Err(f.fix("sudo kermanich key administrator <folder>"));
                }
                if is_blocked(&v, person) {
                    let f =
                        Fault::new("Blocked", format!("{person} is blocked, so a key would open nothing"));
                    return Err(f.fix(format!("kermanich person unblock {person}")));
                }
                if let Some(k) = v.row::<KeyRow>(&key.fingerprint()) {
                    let f = Fault::new("KeyTaken", format!("this key belongs to {} already", k.person));
                    return Err(f);
                }
                let d = [("person", person.as_str().into()), ("key", key.fingerprint().into())];
                tx.audit(None, "key added", Value::map(d));
                let (person, by, since) = (person.clone(), who.into(), tx.now);
                tx.put(KeyRow { rev: 0, key: *key, person, by, since, used: 0 });
            }
            ClusterRequest::RemoveKey { fingerprint } => {
                let Some(k) = v.row::<KeyRow>(fingerprint) else {
                    return Err(Fault::new("NotFound", format!("there is no key {fingerprint}")));
                };
                let d = [("person", k.person.as_str().into()), ("key", fingerprint.as_str().into())];
                tx.audit(None, "key taken away", Value::map(d));
                tx.drop_row(k);
            }
            _ => {}
        }
        match db.commit(tx).await {
            Ok(_) => break,
            Err(crate::db::WriteError::Conflict(_)) => crate::world::sleep_ms(5).await,
            Err(e) => return Err(e.into()),
        }
    }
    match q {
        ClusterRequest::AddKey { .. } => {
            let t = JoinToken { cores, name: String::new(), secret: String::new() };
            return Ok(ClusterReply::Token(t.write().map_err(|e| Fault::new("Bug", e.to_string()))?));
        }
        ClusterRequest::Keys | ClusterRequest::RemoveKey { .. } => {
            let v = db.view();
            let show = |k: KeyRow| KeyView {
                blocked: is_blocked(&v, &k.person),
                fingerprint: k.key.fingerprint(),
                person: k.person,
                by: k.by,
                since: k.since,
                used: k.used,
            };
            return Ok(ClusterReply::Keys(v.rows::<KeyRow>("").into_iter().map(show).collect()));
        }
        _ => {}
    }
    let show = |g: GrantRow| GrantView {
        person: g.person,
        namespace: g.namespace,
        role: g.role,
        by: g.by,
        since: g.since,
    };
    Ok(ClusterReply::Grants(db.view().rows::<GrantRow>("").into_iter().map(show).collect()))
}
