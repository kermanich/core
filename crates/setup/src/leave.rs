//! A member becomes a machine that only runs programs: `spec4.md`, section 21. Its programs go on.
//!
//! Compared with kubeadm (kubernetes 082d04543b44, cmd/kubeadm/app/cmd/phases/reset): `reset` goes on when it cannot
//! take the member out of etcd, and leaves that to the person. Here nothing is deleted before another member has
//! said that this one is out.
use crate::{ETC, LIB, SEAL, fault, files::*, handing, is_active, member, units, upgrade};
use kermanich_model::Id;
use kermanich_proto::{
    Fault,
    join::{Accepted, CoreAt},
    tls::{PublicKey, SecretKey},
};
use std::{
    fs,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

type Done = Result<(), Fault>;
const NODE: &str = "/var/lib/kermanich-node";
const DATA: &str = "/var/lib/kermanich";
const OLD_LOGS: &str = "/var/lib/kermanich-old";

/// A member that is to go.
pub struct Leaves {
    pub name: String,
    pub installation: String,
    /// Where OpenBao knows it.
    pub address: Ipv4Addr,
    others: Vec<CoreAt>,
}
impl Leaves {
    /// Changes nothing.
    pub fn look() -> Result<Leaves, Fault> {
        crate::fits()?;
        let Some(here) = member::Here::read()? else {
            return Err(fault("this machine is no member of a store that has others")
                .fix("the last machine of an installation: kermanich uninstall"));
        };
        if Path::new(crate::RECOVERY).exists() {
            return Err(fault(format!("{} is still here, and it may be the only copy", crate::RECOVERY))
                .fix("take it to a safe place outside this machine, delete it here, and run this again"));
        }
        let p = Path::new(handing::MEMBER_KEY);
        if !p.is_file() {
            return Err(fault(format!("{} is missing, so the others cannot be asked", p.display())));
        }
        let key = SecretKey::load_or_create(p).map_err(|e| fault(format!("{}: {e}", p.display())))?;
        let p = Path::new(NODE).join("cores");
        let all = read_if_there(&p)?.unwrap_or_default();
        let all: Vec<CoreAt> = serde_json::from_slice(&all)
            .map_err(|_| fault(format!("{} does not say where the other members are", p.display())))?;
        let others = others(all, &key.public());
        if others.is_empty() {
            return Err(fault("the agent of this machine knows no other member")
                .fix("journalctl -u kermanich-node -n 50"));
        }
        Ok(Leaves { name: here.name, installation: installation()?, address: here.address, others })
    }
    pub async fn is_member(&self) -> Result<bool, Fault> {
        handing::still_member(Path::new(handing::MEMBER_KEY), &self.others).await
    }
    /// Every step can be cut off and done again.
    pub async fn clean(&self, say: &mut (dyn FnMut(String) + Send)) -> Done {
        if self.is_member().await? {
            return Err(fault("the others still count this machine as a member. Nothing was changed"));
        }
        // The machine on which the installation began never joined: it only had its own core.
        let joined = Path::new(NODE).join("joined");
        if !joined.exists() {
            let a = Accepted {
                node: node_id()?,
                name: self.name.clone(),
                installation: self.installation.clone(),
                cores: self.others.clone(),
                // Its agent has always used these (`node_address` there).
                address: Ipv4Addr::new(100, 64, 0, 1),
                packet_size: 0,
                // The file that says it goes below.
                mode: crate::member::mode()?.word().into(),
            };
            let a = serde_json::to_vec(&a).map_err(|e| fault(e.to_string()))?;
            write(&joined, &a, "root", "root", 0o600)?;
        }
        let quiet = |args: &[&str]| {
            // Units that are gone since an earlier try are no fault. What counts is looked at below.
            let _ = Command::new("systemctl").args(args).stderr(std::process::Stdio::null()).status();
        };
        let timers = units::timer().map(|(file, _)| file);
        let services: Vec<&str> =
            units::all().iter().map(|u| u.name).filter(|u| *u != "kermanich-node").collect();
        quiet(&[&["disable", "--now", "--quiet"][..], &timers, &services].concat());
        if let Some(u) = services.iter().find(|u| is_active(u)) {
            return Err(fault(format!("{u} does not stop")).fix(format!("journalctl -u {u} -n 50")));
        }
        say("The store, the secrets and their programs are off".into());
        // The others have the log as well, each from the day on which it came.
        let audit = Path::new(DATA).join("audit");
        if audit.exists() {
            make_folder(Path::new(OLD_LOGS), "root", "root", 0o700)?;
            let to = Path::new(OLD_LOGS).join(format!("audit-{}", Id::fresh()));
            fs::rename(&audit, &to)
                .or_else(|e| match e.kind() {
                    // The store has a disk of its own.
                    std::io::ErrorKind::CrossesDevices => {
                        command(Command::new("cp").arg("-a").arg(&audit).arg(&to))
                            .map_err(|f| std::io::Error::other(f.text))?;
                        fs::remove_dir_all(&audit)
                    }
                    _ => Err(e),
                })
                .map_err(|e| fault(format!("{}: {e}", audit.display())))?;
            say(format!("The old part of the audit log is in {}", to.display()));
        }
        for p in gone() {
            remove(&p)?;
        }
        // Its folders may be mounts of a disk of their own, so only what is in them goes.
        for d in ["/etc/openbao", "/var/lib/openbao", "/var/lib/kermanich-courier"] {
            empty(Path::new(d), &[])?;
        }
        empty(Path::new(DATA), &["member.key"])?;
        upgrade::only_agent()?;
        command(Command::new("systemctl").arg("daemon-reload"))?;
        command(Command::new("systemctl").args(["restart", "kermanich-node"]))?;
        tokio::time::sleep(Duration::from_secs(3)).await;
        if !is_active("kermanich-node") {
            return Err(fault("kermanich-node does not stay up").fix("journalctl -u kermanich-node -n 50"));
        }
        // Last: with these two a try that was cut off knows what it was doing.
        remove(Path::new(handing::MEMBER_KEY))?;
        remove(&Path::new(ETC).join("member.yaml"))
    }
}
pub(crate) fn others(all: Vec<CoreAt>, me: &PublicKey) -> Vec<CoreAt> {
    all.into_iter().filter(|c| c.key != *me && !c.address.ip().is_loopback()).collect()
}
/// An earlier try may have deleted the file of the member.
fn installation() -> Result<String, Fault> {
    if let Some(j) = crate::plain::joined()? {
        return Ok(j.installation);
    }
    Ok(member::installation()?.0)
}
fn node_id() -> Result<Id, Fault> {
    let path = format!("{ETC}/installation.yaml");
    let text = fs::read(&path).map_err(|e| fault(format!("{path}: {e}")))?;
    let docs = kermanich_file::parse(&path, &text).map_err(|e| fault(e.to_string()))?;
    let id = docs.first().and_then(|d| d.value.get("node.id")).and_then(|v| Id::parse(v.as_text()?));
    id.ok_or_else(|| fault(format!("{path} has no `node.id`")))
}
/// Settings and units of a member. `node.yaml` is that of the agent and stays.
fn gone() -> Vec<PathBuf> {
    let etc = [
        "installation.yaml",
        "sources.yaml",
        "sources.yaml.old",
        "state.yaml",
        "accounts.yaml",
        "backup.yaml",
        "backup-old.yaml",
        "ui.yaml",
        "join",
        "joining.key",
        "restart-pending",
        "store",
        "git",
        "ui",
        "recovery",
    ];
    let services = units::all().into_iter().filter(|u| u.name != "kermanich-node");
    let files = services.map(|u| format!("{}.service", u.name));
    let files = files.chain(units::timer().map(|(f, _)| f.to_owned()));
    let mut all: Vec<PathBuf> = etc.iter().map(|f| Path::new(ETC).join(f)).collect();
    all.extend(files.map(|f| Path::new("/etc/systemd/system").join(f)));
    // The login of the place for backups is in the last one.
    all.extend(
        ["/etc/tmpfiles.d/kermanich.conf", "/run/kermanich", "/run/kermanich-backup"].map(PathBuf::from),
    );
    all.push(Path::new(LIB).join("openbao"));
    debug_assert!(!all.iter().any(|p| p == Path::new(SEAL)));
    all
}
fn remove(p: &Path) -> Done {
    // A link is removed and not followed.
    let r = match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(p),
        Ok(_) => fs::remove_file(p),
        Err(e) => Err(e),
    };
    match r {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(fault(format!("{}: {e}", p.display()))),
        _ => Ok(()),
    }
}
fn empty(d: &Path, but: &[&str]) -> Done {
    let all = match fs::read_dir(d) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        r => r.map_err(|e| fault(format!("{}: {e}", d.display())))?,
    };
    for e in all {
        let e = e.map_err(|e| fault(format!("{}: {e}", d.display())))?;
        let name = e.file_name();
        // Of the file system itself.
        if name != "lost+found" && !but.iter().any(|b| name == **b) {
            remove(&e.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_goes_and_what_stays() {
        let all = gone();
        let has = |p: &str| all.iter().any(|x| x == Path::new(p));
        assert!(has("/etc/kermanich/installation.yaml") && has("/etc/systemd/system/openbao.service"));
        assert!(has("/run/kermanich-backup"), "the login for the bucket is only for members");
        assert!(has("/etc/systemd/system/kermanich-volume-backups.timer"));
        for stays in [
            "/etc/kermanich",
            "/etc/kermanich/node.yaml",
            "/etc/kermanich/member.yaml",
            "/etc/systemd/system/kermanich-node.service",
            "/etc/systemd/system/kermanich-copies.service",
            "/etc/systemd/system/kermanich.slice",
            "/usr/local/lib/kermanich",
            "/var/lib/kermanich-node",
        ] {
            assert!(!has(stays), "{stays}");
        }
        assert!(all.iter().all(|p| !p.starts_with(NODE)));
    }
    #[test]
    fn a_folder_is_emptied_and_links_are_not_followed() {
        let d = std::env::temp_dir().join(format!("kerm-leave-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("in/deep")).unwrap();
        fs::create_dir_all(d.join("other")).unwrap();
        fs::write(d.join("other/file"), "stays").unwrap();
        fs::write(d.join("in/member.key"), "stays").unwrap();
        std::os::unix::fs::symlink(d.join("other"), d.join("in/link")).unwrap();
        empty(&d.join("in"), &["member.key"]).unwrap();
        empty(&d.join("nothing"), &[]).unwrap();
        let left: Vec<_> = fs::read_dir(d.join("in")).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["member.key"]);
        assert!(d.join("other/file").exists());
        fs::remove_dir_all(&d).unwrap();
    }
    #[test]
    fn it_does_not_ask_itself() {
        let (me, b) = (SecretKey::fresh().public(), SecretKey::fresh().public());
        let at = |a: &str, key| CoreAt { address: a.parse().unwrap(), key };
        let all = vec![at("192.0.2.1:14610", me), at("192.0.2.2:14610", b)];
        assert_eq!(others(all.clone(), &me), all[1..]);
        assert!(others(all[..1].to_vec(), &me).is_empty());
    }
}
