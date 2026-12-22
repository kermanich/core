//! The Ceph clusters that volumes of the class `ceph` can use. Somebody else runs them.
//!
//! They belong to the installation: a project names one, and only an owner says what is behind the name.
use crate::{
    courier::version,
    db::{Db, Row, View, VolumeRow, WriteError},
    nodes, people,
};
use kermanich_model::{Id, Object, Value};
use kermanich_proto::{
    Fault, client,
    cluster::{CephCluster, CephView, ClusterReply, ClusterRequest},
    node::{CEPH, CephImage},
    secrets::VersionRef,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CephRow {
    #[serde(skip)]
    pub rev: u64,
    pub name: String,
    pub is: CephCluster,
    pub by: String,
    pub since: u64,
}
impl Row for CephRow {
    const TABLE: &'static str = "ceph";
    fn key(&self) -> String {
        self.name.clone()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}
type Told<T> = Result<T, Fault>;

fn login_object(v: &View, c: &CephCluster) -> Told<Object> {
    let (namespace, label) = &c.secret;
    let s = v.namespace_at(namespace).and_then(|n| v.named(&n.id, label));
    let s = s.filter(|_| label.starts_with("Secret/")).ok_or_else(|| {
        Fault::new("NotFound", format!("there is no {label} in {namespace}"))
            .fix("declare a `Secret` with `import` and the key `key`, and give it a value")
    })?;
    let keys = s.spec.get("source.import.keys").and_then(Value::as_list).unwrap_or_default();
    match keys.iter().any(|k| k.as_text() == Some("key")) {
        true => Ok(s),
        false => Err(Fault::new("WrongSecret", format!("{label} needs `import` with the key `key`"))),
    }
}
/// What a machine has to know about the cluster with this name, as it is now.
pub fn image(v: &View, name: &str) -> Result<CephImage, String> {
    let r = v.row::<CephRow>(name).ok_or_else(|| {
        format!("there is no Ceph cluster `{name}` here. An owner adds it: kermanich storage ceph set {name}")
    })?;
    let s = login_object(v, &r.is).map_err(|f| f.text)?;
    let login = match version(&s) {
        0 => return Err(format!("{} has no value yet: kermanich secret set", s.label())),
        n => crate::builtin::secret::what(&s, n),
    };
    let CephCluster { monitors, cluster, pool, space, user, .. } = r.is;
    Ok(CephImage { cluster, monitors, pool, space, user, login })
}
/// Who may use which login, for the courier: each volume the one of its own cluster.
pub fn uses(v: &View) -> Vec<(Id, VersionRef)> {
    let all = v.rows::<VolumeRow>("").into_iter();
    all.filter_map(|r| Some((r.volume.clone(), crate::builtin::ceph::login(&r)?))).collect()
}
fn users(v: &View, name: &str) -> u64 {
    let its = |r: &VolumeRow| r.cloud.as_ref().is_some_and(|c| c.ceph.as_deref() == Some(name));
    v.rows::<VolumeRow>("").iter().filter(|r| its(r)).count() as u64
}
pub fn list(v: &View) -> Vec<CephView> {
    let machines: Vec<String> =
        nodes::machines(v).into_iter().filter(|m| nodes::knows(v, &m.node, CEPH)).map(|m| m.name).collect();
    let view = |r: CephRow| CephView {
        volumes: users(v, &r.name),
        machines: machines.clone(),
        wrong: match image(v, &r.name) {
            Err(why) => why,
            Ok(_) if machines.is_empty() => {
                "no machine can use it: `apt install ceph-common`, then `systemctl restart kermanich-node`"
                    .into()
            }
            Ok(_) => String::new(),
        },
        name: r.name,
        is: r.is,
        by: r.by,
        since: r.since,
    };
    v.rows::<CephRow>("").into_iter().map(view).collect()
}
/// The settings, if each of them can be what it says. They end up in the arguments of programs.
fn good(c: &CephCluster) -> Told<()> {
    let bad = |t: &str| Err(Fault::new("BadStorage", t));
    let plain = |s: &str| {
        s.len() < 64
            && s.starts_with(|c: char| c.is_ascii_alphanumeric())
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    let host = |m: &String| {
        !m.is_empty()
            && m.len() < 256
            && !m.starts_with('-')
            && m.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b))
    };
    if c.monitors.is_empty() || !c.monitors.iter().all(host) {
        return bad("the monitors are host names or addresses, such as 10.0.0.1 or 10.0.0.1:6789");
    }
    let parts: Vec<usize> = c.cluster.split('-').map(str::len).collect();
    let hex = c.cluster.bytes().all(|b| b == b'-' || matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if parts != [8, 4, 4, 4, 12] || !hex {
        return bad("the ID of the cluster is what `ceph fsid` prints");
    }
    if !plain(&c.pool) || !(c.space.is_empty() || plain(&c.space)) {
        return bad("the pool and its namespace have letters, digits and `.`, `_`, `-`");
    }
    if !plain(&c.user) || c.user.starts_with("client.") {
        return bad("the user is written without `client.`");
    }
    Ok(())
}
/// `None`: not about this.
pub async fn answer(db: &Db, who: &str, q: &ClusterRequest) -> Option<Told<ClusterReply>> {
    let done = match q {
        ClusterRequest::Ceph => Ok(()),
        ClusterRequest::SetCeph { name, to } => set(db, who, q, name, to.as_deref()).await,
        _ => return None,
    };
    Some(done.map(|()| ClusterReply::Ceph(list(&db.view()))))
}
async fn set(db: &Db, who: &str, q: &ClusterRequest, name: &str, to: Option<&CephCluster>) -> Told<()> {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    if name.is_empty() || name.len() > 63 || !name.bytes().all(plain) {
        return Err(Fault::new("BadName", "a name has up to 63 lower case letters, digits and `-`"));
    }
    to.map_or(Ok(()), good)?;
    loop {
        let (v, mut tx) = (db.view(), db.tx(who));
        // Again here, so that a right that was just taken away is not used.
        people::check(&v, who, &client::Request::Cluster(q.clone()))?;
        nodes::finished(&v, "volumes on Ceph")?;
        let old = v.row::<CephRow>(name);
        let place = |c: &CephCluster| (c.cluster.clone(), c.pool.clone(), c.space.clone());
        let stays = old.as_ref().is_none_or(|o| to.is_some_and(|t| place(t) == place(&o.is)));
        let used = users(&v, name);
        if !stays && used > 0 {
            let text = format!("{used} volumes are in this pool, and nothing moves them");
            return Err(Fault::new("InUse", text).fix("add the other pool under another name"));
        }
        let detail = |c: &CephCluster| {
            Value::map([
                ("name", name.into()),
                ("cluster", c.cluster.as_str().into()),
                ("pool", c.pool.as_str().into()),
                ("user", c.user.as_str().into()),
            ])
        };
        match (old, to) {
            (None, None) => return Err(Fault::new("NotFound", format!("there is no Ceph cluster `{name}`"))),
            (Some(o), None) => {
                tx.audit(None, "a Ceph cluster is forgotten", detail(&o.is));
                tx.drop_row(o);
            }
            (old, Some(is)) => {
                login_object(&v, is)?;
                tx.audit(None, "a Ceph cluster for volumes", detail(is));
                let rev = old.map_or(0, |o| o.rev);
                tx.put(CephRow { rev, name: name.into(), is: is.clone(), by: who.into(), since: tx.now });
            }
        }
        match db.commit(tx).await {
            Ok(_) => return Ok(()),
            Err(WriteError::Conflict(_)) => {}
            Err(e) => return Err(Fault::new("Store", e.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_that_a_program_would_misread_are_refused() {
        let is = CephCluster {
            monitors: vec!["10.0.0.1".into(), "[fd00::1]:6789".into(), "mon-a.lan".into()],
            cluster: "82423b2a-6acc-4642-87ac-403f38bdaa61".into(),
            pool: "kermanich".into(),
            space: String::new(),
            user: "kermanich".into(),
            secret: ("/".into(), "Secret/ceph".into()),
        };
        assert!(good(&is).is_ok() && good(&CephCluster { space: "prod".into(), ..is.clone() }).is_ok());
        let bad = [
            CephCluster { monitors: vec![], ..is.clone() },
            CephCluster { monitors: vec!["--conf=/tmp/x".into()], ..is.clone() },
            CephCluster { monitors: vec!["a,b".into()], ..is.clone() },
            CephCluster { cluster: "82423b2a".into(), ..is.clone() },
            CephCluster { pool: "a/b".into(), ..is.clone() },
            CephCluster { space: "-n".into(), ..is.clone() },
            CephCluster { user: "client.kermanich".into(), ..is.clone() },
        ];
        bad.iter().for_each(|b| assert!(good(b).is_err(), "{b:?}"));
    }
}
