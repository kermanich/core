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
use crate::{
    db::{Db, Row, View},
    people::GrantRow,
};
use kermanich_model::{Object, Value};
use kermanich_proto::{
    Fault,
    cluster::{ClusterReply, ClusterRequest, Share, ShareOf},
};
use serde::{Deserialize, Serialize};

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
        let s = &self.share;
        format!("{}/{}{}", s.of.name(), s.name, s.namespace)
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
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

/// `None`: not about this.
pub async fn answer(db: &Db, who: &str, q: &ClusterRequest) -> Option<Result<ClusterReply, Fault>> {
    Some(match q {
        ClusterRequest::Shares => Ok(ClusterReply::Shares(list(&db.view()))),
        ClusterRequest::Share(s) => change(db, who, s, true).await,
        ClusterRequest::Unshare(s) => change(db, who, s, false).await,
        _ => return None,
    })
}
fn list(v: &View) -> Vec<Share> {
    v.rows::<ShareRow>("").into_iter().map(|r| r.share).collect()
}
async fn change(db: &Db, who: &str, s: &Share, give: bool) -> Result<ClusterReply, Fault> {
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
        } else {
            let old = old.ok_or_else(|| {
                Fault::new("NotFound", format!("{} has no share of {}", s.namespace, s.name))
            })?;
            tx.audit(None, "share taken away", Value::map(d));
            tx.drop_row(old);
        }
        match db.commit(tx).await {
            Ok(_) => return Ok(ClusterReply::Shares(list(&db.view()))),
            Err(crate::db::WriteError::Conflict(_)) => crate::world::sleep_ms(5).await,
            Err(e) => return Err(e.into()),
        }
    }
}
