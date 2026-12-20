//! Who may do what. A grant gives a person a role in a namespace and everything below it. Grants add up.
use crate::db::{Db, OpRow, Row, View};
use kermanich_model::Value;
use kermanich_proto::{
    Fault,
    client::Request,
    cloud::CloudRequest,
    cluster::{ClusterReply, ClusterRequest, GrantView, Role},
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

/// `/shop` covers `/shop` and `/shop/web`, not `/shopping`.
fn covers(above: &str, path: &str) -> bool {
    above == "/" || path.strip_prefix(above).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}
/// The console writes `alice (ui)`.
fn login(who: &str) -> &str {
    who.strip_suffix(" (ui)").unwrap_or(who)
}

/// What one person may do.
pub struct Rights(Option<Vec<GrantRow>>);
impl Rights {
    pub fn of(v: &View, who: &str) -> Rights {
        let mut all = v.rows::<GrantRow>("");
        // Whoever is root on a member can write its files anyway. Without any grant nothing has changed
        // since there were no roles: the group of the socket decides.
        if login(who) == "root" || all.is_empty() {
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

/// What a request needs. `None`: whoever answers it looks itself, because the place is inside the files,
/// or leaves out what the person may not see.
fn needs(v: &View, q: &Request) -> Option<(Role, String)> {
    use Role::{Developer, Operator, Owner, Viewer};
    let root = || "/".to_owned();
    // An operation that nobody knows is refused later. Until then it belongs to the owner of everything.
    let of_operation = |id: &str| {
        let op = v.row::<OpRow>(id).and_then(|o| v.object(&o.object));
        op.map_or_else(root, |o| v.path(&o.namespace))
    };
    Some(match q {
        Request::Explain { .. }
        | Request::List { .. }
        | Request::Plan { .. }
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
        // Whoever runs commands in a copy reads its secrets.
        Request::Exec { namespace, .. } => (Owner, namespace.clone()),
        Request::AcceptHistory { .. }
        | Request::AddApprover(_)
        | Request::RemoveApprover { .. }
        | Request::As { .. } => (Owner, root()),
        Request::Cluster(q) => match q {
            // It shows a token, and no person asks.
            ClusterRequest::JoinMember(_) => return None,
            ClusterRequest::Nodes
            | ClusterRequest::Members
            | ClusterRequest::Content
            | ClusterRequest::Grants => (Viewer, root()),
            ClusterRequest::Drain { .. } | ClusterRequest::Undrain { .. } | ClusterRequest::HandOver => {
                (Operator, root())
            }
            ClusterRequest::AddNode { .. }
            | ClusterRequest::AcceptNode { .. }
            | ClusterRequest::Label { .. }
            | ClusterRequest::ConfirmDead { .. }
            | ClusterRequest::RemoveNode { .. }
            | ClusterRequest::AddMember { .. }
            | ClusterRequest::RetireMember { .. }
            | ClusterRequest::Grant { .. }
            | ClusterRequest::Ungrant { .. } => (Owner, root()),
        },
    })
}
pub fn check(v: &View, who: &str, q: &Request) -> Result<(), Fault> {
    let rights = Rights::of(v, who);
    // It only reads sooner what is in Git already.
    if matches!(q, Request::Sync { .. }) {
        return match &rights.0 {
            Some(l) if l.iter().all(|g| g.role < Role::Developer) => rights.need(Role::Developer, "/"),
            _ => Ok(()),
        };
    }
    match needs(v, q) {
        Some((role, namespace)) => rights.need(role, &namespace),
        None => Ok(()),
    }
}

/// `None`: not about grants.
pub async fn answer(db: &Db, who: &str, q: &ClusterRequest) -> Option<Result<ClusterReply, Fault>> {
    if !matches!(q, ClusterRequest::Grants | ClusterRequest::Grant { .. } | ClusterRequest::Ungrant { .. }) {
        return None;
    }
    Some(change(db, who, q).await)
}
async fn change(db: &Db, who: &str, q: &ClusterRequest) -> Result<ClusterReply, Fault> {
    loop {
        let (v, mut tx) = (db.view(), db.tx(who));
        // Again here, so that a right that was just taken away is not used.
        check(&v, who, &Request::Cluster(q.clone()))?;
        let said = |role: &str, person: &str, namespace: &str| {
            Value::map([("person", person.into()), ("namespace", namespace.into()), ("role", role.into())])
        };
        match q {
            ClusterRequest::Grant { person, namespace, role } => {
                let odd = |c: char| c.is_control() || c.is_whitespace() || c == '/';
                if person.is_empty() || person.contains(odd) {
                    return Err(Fault::new("BadName", "write the login of a person"));
                }
                let good = namespace == "/"
                    || namespace.strip_prefix('/').is_some_and(|n| n.split('/').all(|p| !p.is_empty()));
                if !good {
                    return Err(Fault::new("BadName", "write a namespace such as /shop, or /"));
                }
                if login(who) != "root" && v.rows::<GrantRow>("").is_empty() {
                    let f = Fault::new(
                        "NotAllowed",
                        "the first grant ends the rule that everybody may do everything",
                    );
                    return Err(f.fix("do it as root"));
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
                tx.audit(None, "role granted", said(role.name(), person, namespace));
                tx.put(g);
            }
            ClusterRequest::Ungrant { person, namespace } => {
                let all = v.rows::<GrantRow>("");
                let Some(g) = all.iter().find(|g| g.person == *person && g.namespace == *namespace) else {
                    return Err(Fault::new("NotFound", format!("{person} has no role in {namespace}")));
                };
                if all.len() == 1 && login(who) != "root" {
                    let f = Fault::new("NotAllowed", "without any grant everybody may do everything again");
                    return Err(f.fix("do it as root"));
                }
                tx.audit(None, "role taken away", said(g.role.name(), person, namespace));
                tx.drop_row(g.clone());
            }
            _ => {}
        }
        match db.commit(tx).await {
            Ok(_) => break,
            Err(crate::db::WriteError::Conflict(_)) => crate::world::sleep_ms(5).await,
            Err(e) => return Err(e.into()),
        }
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
