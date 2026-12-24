//! The way to the courier, and the table from which it decides who may have a secret.
use crate::{
    db::{CopyRow, View, VolumeRow},
    refs,
};
use kermanich_model::{Id, State, Value};
use kermanich_proto::{
    BoxFuture, Fault,
    disk::Source,
    node::VolumeWant,
    secrets::{PlacedCopy, Placements, Reply, Request, VersionRef},
    wire,
};
use std::{io::Write as _, path::PathBuf, sync::Mutex};

pub trait Courier: Send + Sync {
    fn ask(&self, r: Request) -> BoxFuture<'_, Result<Reply, Fault>>;
}
pub struct Socket(pub PathBuf);
impl Courier for Socket {
    fn ask(&self, r: Request) -> BoxFuture<'_, Result<Reply, Fault>> {
        Box::pin(async move {
            let limit = std::time::Duration::from_secs(30);
            tokio::time::timeout(limit, wire::call(&self.0, &r))
                .await
                .unwrap_or_else(|_| Err(Fault::new("Timeout", "the courier did not answer within 30 s")))
        })
    }
}

/// Version of a `Secret` object that users get now. 0: none yet.
pub fn version(secret: &kermanich_model::Object) -> u64 {
    secret.status.get("version").and_then(Value::as_int).unwrap_or(0) as u64
}

/// In a test environment a secret has no value of its own: this is the one that its capture holds. It is written when the
/// object is made, and never later.
pub fn reference(secret: &kermanich_model::Object) -> Option<VersionRef> {
    VersionRef::held(secret)
}
pub fn refer(secret: &mut kermanich_model::Object, to: &VersionRef) {
    to.hold(secret);
}

/// Nobody will ever open this disk again: it was ordered away, or its object goes and its machine is gone for ever. While
/// the key still stood here, the courier would refuse to forget it.
fn is_over(v: &View, r: &VolumeRow) -> bool {
    let goes = || v.object(&r.volume).is_none_or(|o| o.state == State::Retiring);
    match r.want {
        VolumeWant::Destroyed | VolumeWant::CopyGone { .. } => true,
        VolumeWant::Copy { .. } | VolumeWant::Base { .. } => crate::pool::disk::is_dead(v, &r.node) && goes(),
        _ => false,
    }
}
pub fn placements(v: &View) -> Placements {
    let mut copies: Vec<PlacedCopy> = v
        .rows::<CopyRow>("")
        .into_iter()
        .filter(|c| !c.is_over() && !c.is_finished())
        .map(|mut c| {
            // Always the version of today, so a copy that waits for its image tries the new password.
            let logins = c.logins.iter().filter_map(|l| v.object(l)).filter(|s| version(s) > 0);
            for what in logins.map(|s| crate::builtin::secret::what(&s, version(&s))) {
                if !c.secrets.contains(&what) {
                    c.secrets.push(what);
                }
            }
            PlacedCopy {
                // A copy without tokens needs no name that people can read.
                workload: match c.audiences.is_empty() {
                    true => String::new(),
                    false => v.object(&c.workload).map(|o| full_name(v, &o)).unwrap_or_default(),
                },
                copy: c.id,
                node: c.node,
                secrets: c.secrets,
                identity: c.identity,
                audiences: c.audiences,
            }
        })
        .filter(|c| !c.secrets.is_empty() || c.identity.is_some())
        .collect();
    copies.extend(crate::traffic::keys(v));
    // The node of a disk gets its key under the ID of the volume. To destroy a disk nobody has to open it.
    copies.extend(v.rows::<VolumeRow>("").into_iter().filter(|r| !is_over(v, r)).filter_map(|r| {
        // Until a volume is made from a snapshot, its node needs the key of that one too.
        let of_source = match &r.want {
            VolumeWant::Exists { from: Some(f), .. } => f.key.clone(),
            VolumeWant::Captured { key_of, .. } => key_of.clone(),
            VolumeWant::Copy { from: Source::Capture { key, .. }, .. }
            | VolumeWant::Base { from: Source::Capture { key, .. }, .. } => key.clone(),
            _ => None,
        };
        // Its machine also needs the login to the Ceph cluster, and to delete an image nothing but that.
        let login = crate::builtin::ceph::login(&r);
        let key = r.key.filter(|_| !matches!(r.want, VolumeWant::ImageGone { .. }));
        let secrets: Vec<VersionRef> = key.into_iter().chain(of_source).chain(login).collect();
        (!secrets.is_empty()).then_some(PlacedCopy {
            copy: r.volume,
            node: r.node,
            secrets,
            identity: None,
            audiences: vec![],
            workload: String::new(),
        })
    }));
    let (keys, backups) = crate::histories::placed(v);
    copies.extend(keys);
    // A certificate has the same ID on every machine.
    copies.sort_by(|a, b| (&a.copy, &a.node).cmp(&(&b.copy, &b.node)));
    let mut uses: Vec<(Id, VersionRef)> = vec![];
    for s in v.of_kind("Secret") {
        let mut who = v.owners(&s);
        if s.state == State::Retiring {
            // An owner that stays has given this child up, as after a rotation. Its program is done with the
            // value, and would otherwise hold it for ever. Copies that have it still count.
            who.retain(|w| v.object(w).is_some_and(|o| o.state == State::Retiring));
        }
        for (to, _) in refs::access(&s.spec) {
            who.extend(
                v.named(&s.namespace, to).filter(|o| !crate::builtin::is_workload(&o.kind)).map(|o| o.id),
            );
        }
        for version in 1..=version(&s) {
            let what = crate::builtin::secret::what(&s, version);
            uses.extend(who.iter().map(|w| (w.clone(), what.clone())));
        }
    }
    uses.extend(crate::signin::uses(v));
    uses.extend(crate::power::uses(v));
    uses.extend(crate::storage::uses(v));
    uses.sort();
    uses.dedup();
    Placements { revision: v.revision(), copies, uses, tokens: crate::issuer::signs(v), backups }
}

/// `/shop/Service/orders`
fn full_name(v: &View, o: &kermanich_model::Object) -> String {
    let at = v.path(&o.namespace);
    format!("{}/{}", at.trim_end_matches('/'), o.label())
}

/// Keeps `placements.cbor` up to date. Nothing that needs a secret is sent before it returns.
pub struct PlacementFile {
    path: Option<PathBuf>,
    last: Mutex<Placements>,
}
impl PlacementFile {
    /// Without a path it only remembers, for tests.
    pub fn new(path: Option<PathBuf>) -> PlacementFile {
        PlacementFile { path, last: Mutex::default() }
    }
    pub fn now(&self) -> Placements {
        self.last.lock().unwrap().clone()
    }
    /// An older picture never replaces a newer one.
    pub fn update(&self, v: &View) -> std::io::Result<()> {
        let mut last = self.last.lock().unwrap();
        if last.revision >= v.revision() && last.revision != 0 {
            return Ok(());
        }
        let new = placements(v);
        let same = new.copies == last.copies
            && new.uses == last.uses
            && new.tokens == last.tokens
            && new.backups == last.backups
            && last.revision != 0;
        if let Some(p) = self.path.as_ref().filter(|_| !same) {
            let dir = p.parent().unwrap_or(std::path::Path::new("."));
            let temporary = p.with_extension("new");
            let mut f = std::fs::File::create(&temporary)?;
            f.write_all(&wire::encode(&new)?)?;
            f.sync_all()?;
            #[cfg(unix)]
            std::fs::set_permissions(&temporary, std::os::unix::fs::PermissionsExt::from_mode(0o644))?;
            std::fs::rename(&temporary, p)?;
            std::fs::File::open(dir)?.sync_all()?;
        }
        *last = new;
        Ok(())
    }
}
