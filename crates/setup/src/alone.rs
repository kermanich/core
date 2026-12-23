//! The majority is lost for good, and this member goes on alone: `spec4.md`, section 21.
//!
//! The store and OpenBao have a majority each, so both are repaired. OpenBao reads `raft/peers.json` once at its
//! start and removes it (openbao.org/docs, "Lost quorum recovery").
use crate::{fault, files::*, handing, is_active, member::Here};
use kermanich_model::Id;
use kermanich_proto::{Fault, join::CoreAt, tls::SecretKey};
use std::{
    fs,
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const OFF: [&str; 4] = ["kermanich-ui", "kermanich-core", "kermanich-courier", "openbao"];
const PEERS: &str = "/var/lib/openbao/raft/raft/peers.json";
/// What the repairs change.
const CHANGED: [(&str, &[&str]); 2] =
    [(crate::DATA, &["member", "log", "state.redb", "snapshots"]), ("/var/lib/openbao", &["raft"])];

pub struct Alone {
    pub name: String,
    pub others: Vec<SocketAddr>,
    openbao: String,
    address: std::net::Ipv4Addr,
}
impl Alone {
    /// Changes nothing. Refuses as long as another member answers.
    pub fn look() -> Result<Alone, Fault> {
        crate::fits()?;
        let here = Here::read()?.ok_or_else(|| {
            fault("this machine has no other members").fix("journalctl -u kermanich-core -n 50")
        })?;
        let p = Path::new(handing::MEMBER_KEY);
        if !p.is_file() || !Path::new(PEERS).parent().is_some_and(Path::is_dir) {
            return Err(fault("the store or the secrets of this machine are not here").fix(
                "do this on the machine that still has both. If none has: kermanich backup restore, on a new one",
            ));
        }
        let key = SecretKey::load_or_create(p).map_err(|e| fault(format!("{}: {e}", p.display())))?;
        let p = Path::new("/var/lib/kermanich-node/cores");
        let all = read_if_there(p)?.unwrap_or_default();
        let all: Vec<CoreAt> = serde_json::from_slice(&all)
            .map_err(|_| fault(format!("{} does not say where the other members were", p.display())))?;
        let others: Vec<SocketAddr> =
            crate::leave::others(all, &key.public()).into_iter().map(|c| c.address).collect();
        if let Some(a) = answers(&others) {
            return Err(fault(format!("a member answers at {a}, so it is not lost")).fix(
                "kermanich member list. If it is up and nobody leads: journalctl -u kermanich-core -n 50, there",
            ));
        }
        Ok(Alone { name: here.name, others, openbao: here.openbao, address: here.address })
    }
    /// `repair` changes our own store, and gets the user to whom it belongs.
    pub fn go(
        &self,
        repair: impl FnOnce() -> Result<(), Fault>,
        say: &mut dyn FnMut(String),
    ) -> Result<(), Fault> {
        let _ = Command::new("systemctl").arg("stop").args(OFF).status();
        if let Some(u) = OFF.iter().find(|u| is_active(u)) {
            return Err(fault(format!("{u} does not stop")).fix(format!("journalctl -u {u} -n 50")));
        }
        for to in copy(&CHANGED)? {
            say(format!("As it was before: {}. Delete it when all is well", to.display()));
        }
        repair()?;
        let peers = serde_json::json!([{"id": self.openbao, "address": format!("{}:8201", self.address)}]);
        write(Path::new(PEERS), peers.to_string().as_bytes(), "openbao", "openbao", 0o600)?;
        command(Command::new("systemctl").arg("start").args(OFF.iter().rev()))
    }
}
/// The first that takes a connection.
fn answers(all: &[SocketAddr]) -> Option<SocketAddr> {
    all.iter().copied().find(|a| TcpStream::connect_timeout(a, Duration::from_secs(3)).is_ok())
}
/// Beside the data, so that a full disk is known before anything has changed.
fn copy(what: &[(&str, &[&str])]) -> Result<Vec<PathBuf>, Fault> {
    let id = Id::fresh();
    let mut made = vec![];
    for (folder, files) in what {
        let from: Vec<PathBuf> =
            files.iter().map(|f| Path::new(folder).join(f)).filter(|f| f.exists()).collect();
        if from.is_empty() {
            return Err(fault(format!("{folder} has no data. Nothing was changed")));
        }
        let to = Path::new(folder).join(format!("before-{id}"));
        fs::create_dir(&to).map_err(|e| fault(format!("{}: {e}", to.display())))?;
        fs::set_permissions(&to, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .map_err(|e| fault(format!("{}: {e}", to.display())))?;
        if let Err(f) = command(Command::new("cp").arg("-a").args(&from).arg(&to)) {
            let _ = fs::remove_dir_all(&to);
            return Err(Fault::new(&f.code, format!("no copy could be made: {}", f.text)).fix(
                "make room on that disk, and run this again. Until then: systemctl start openbao kermanich-courier \
                 kermanich-core",
            ));
        }
        made.push(to);
    }
    Ok(made)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_member_that_answers_is_not_lost() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let up = l.local_addr().unwrap();
        // Not a port that was free a moment ago: another test may have it by now.
        let gone = "127.0.0.1:1".parse().unwrap();
        assert_eq!(answers(&[gone, up]), Some(up));
        assert_eq!(answers(&[gone]), None);
    }
    #[test]
    fn a_copy_of_both_or_nothing() {
        let d = std::env::temp_dir().join(format!("kerm-alone-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("a/log")).unwrap();
        fs::create_dir_all(d.join("b")).unwrap();
        fs::write(d.join("a/log/1"), "x").unwrap();
        let (a, b) = (d.join("a"), d.join("b"));
        let (a, b) = (a.to_str().unwrap(), b.to_str().unwrap());
        let made = copy(&[(a, &["log", "snapshots"])]).unwrap();
        assert_eq!(fs::read(made[0].join("log/1")).unwrap(), b"x");
        assert!(copy(&[(b, &["raft"])]).is_err());
        fs::remove_dir_all(&d).unwrap();
    }
}
