//! `kermanich setup --restore`: an installation rises again on an empty machine. First everything is
//! fetched, opened and checked, then each step puts its part in place. The marker files make every step
//! happen once, so an interrupted restore is repeated with the same command.
use crate::{Done, ETC, Setup, backup, fault, files::*, gone};
use kermanich_backup::{Config, file};
use kermanich_courier::{
    bao::{Bao, Health},
    bootstrap::{self, Birth, wait_for},
    login::{LoginKey, Session},
};
use kermanich_proto::{Fault, cluster::BackupView};
use kermanich_store::Options as StoreOptions;
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Component, Path, PathBuf},
    process::Command,
};

const WORK: &str = "/var/lib/kermanich-restore";
/// The work folder of a restore that has ended, until it is deleted.
const OVER: &str = "/var/lib/kermanich-restore.over";
const DATA: &str = "/var/lib/kermanich";

pub struct Restore {
    pub from: Config,
    pub installation: String,
    /// `None`: the newest.
    pub name: Option<String>,
    pub key: file::RecoveryKey,
}
impl std::fmt::Debug for Restore {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "restore of {} from {}", self.installation, self.from.to)
    }
}
fn part(name: &str) -> PathBuf {
    Path::new(WORK).join("parts").join(name)
}
fn mark(name: &str) -> PathBuf {
    Path::new(WORK).join(name)
}
fn set(name: &str) -> Done {
    write(&mark(name), b"", "root", "root", 0o600).map(|_| ())
}
pub(crate) fn plain(name: &str) -> bool {
    !name.is_empty() && Path::new(name).components().all(|c| matches!(c, Component::Normal(_)))
}
/// What the backup says about the installation. One from before this has no word, and is one of production.
pub(crate) fn mode() -> Result<kermanich_proto::mode::Says, Fault> {
    let word = read_if_there(&part(backup::MODE))?.unwrap_or_default();
    Ok(kermanich_proto::mode::Says::of_word(&String::from_utf8_lossy(&word)))
}
/// Whether a restore began on this machine and has not ended.
pub fn begun() -> Result<Option<BackupView>, Fault> {
    let t = read_if_there(&mark("ready"))?;
    t.map(|t| serde_json::from_slice(&t).map_err(|e| fault(format!("{WORK}/ready: {e}")))).transpose()
}

impl Setup<'_> {
    /// Everything on this machine and opened, before anything is changed.
    pub(crate) async fn fetch(&mut self) -> Done {
        if let Some(b) = begun()? {
            (self.say)(format!("Going on with the restore of {}", b.name));
            self.restored = Some(b);
            return Ok(());
        }
        let _ = fs::remove_dir_all(OVER);
        let Some(r) = self.o.restore.take() else { return Ok(()) };
        for p in
            ["/etc/kermanich/installation.yaml", "/var/lib/kermanich/member", "/var/lib/openbao/raft/raft"]
        {
            if Path::new(p).exists() {
                return Err(fault(format!("{p} exists, so this machine belongs to an installation already"))
                    .fix("restore on an empty machine"));
            }
        }
        let at = |e: io::Error| fault(format!("{WORK}: {e}"));
        let _ = fs::remove_dir_all(WORK);
        make_folder(Path::new(WORK), "root", "root", 0o700)?;
        let place = r.from.place(&r.installation)?;
        let all = place.list().await?;
        let f = backup::choose(&all, r.name.as_deref())?;
        (self.say)(format!("Fetching {}, {} KiB", f.name, f.size >> 10));
        let path = mark("backup");
        place.get(f, &mut fs::File::create(&path).map_err(at)?).await?;
        let from = io::BufReader::new(fs::File::open(&path).map_err(at)?);
        let head = file::open(from, &r.key, |name, _, content| {
            if !plain(name) {
                return Err(fault(format!("`{name}` in the backup is not a name that kermanich writes")));
            }
            let to = part(name);
            fs::create_dir_all(to.parent().unwrap_or(Path::new(WORK))).map_err(at)?;
            let mut to = fs::File::create(&to).map_err(at)?;
            io::copy(content, &mut to).and_then(|_| to.sync_all()).map_err(at)
        })?;
        backup::same(f, &head, &r.installation)?;
        fs::remove_file(&path).map_err(at)?;
        let b = BackupView {
            name: f.name.clone(),
            to: r.from.to.clone(),
            member: head.member,
            time: head.time,
            revision: head.revision,
            size: f.size,
        };
        (self.say)(format!(
            "It is whole: revision {}, written by {} at {}",
            b.revision,
            b.member,
            kermanich_backup::clock(b.time)
        ));
        // What lies there besides, such as the files of the volumes, comes later, and by then this command has ended.
        // And nobody sets the place up for new backups by mistake.
        if let Some(from) = r.from.known()? {
            write(&mark("place"), from.text().as_bytes(), "root", "root", 0o600)?;
        }
        let text = serde_json::to_vec(&b).map_err(|e| fault(e.to_string()))?;
        write(&mark("ready"), &text, "root", "root", 0o600)?;
        self.restored = Some(b);
        Ok(())
    }

    /// Keys, settings and the store. OpenBao follows when it runs.
    pub(crate) fn put_back(&mut self) -> Done {
        let Some(b) = self.restored.clone() else { return Ok(()) };
        if mark("placed").exists() {
            return Ok(());
        }
        for (name, to) in backup::KEYS {
            let Some(content) = read_if_there(&part(name))? else { continue };
            let content = zeroize::Zeroizing::new(content);
            let (user, group, mode) = match name {
                "keys/login.key" => ("kermanich-secrets", "kermanich-secrets", 0o400),
                "keys/state.key" => ("kermanich", "kermanich", 0o600),
                "keys/members.pem" => ("root", "openbao", 0o440),
                _ => ("openbao", "openbao", 0o400),
            };
            write(Path::new(to), &content, user, group, mode)?;
        }
        let mut settings = vec![];
        if part("etc").is_dir() {
            backup::below(&part("etc"), "", &mut settings)?;
        }
        let modes =
            read_if_there(&part(backup::MODES))?.ok_or_else(|| fault("the backup has no list of owners"))?;
        let modes: BTreeMap<String, (String, String, u32)> =
            serde_json::from_slice(&modes).map_err(|e| fault(format!("the list of owners: {e}")))?;
        for s in &settings {
            let content = fs::read(part("etc").join(s)).map_err(|e| fault(format!("{s}: {e}")))?;
            let to = Path::new(ETC).join(s);
            // Without an owner from before only root reads it: there are private keys among them.
            let known = |(u, g, _): &&(String, String, u32)| {
                id_of("/etc/passwd", u).is_some() && id_of("/etc/group", g).is_some()
            };
            let (user, group, mode) = match modes.get(s).filter(known) {
                Some((u, g, m)) => (u.as_str(), g.as_str(), m & 0o777),
                None => {
                    (self.say)(format!("{ETC}/{s} belongs to root now, because its owner is not known here"));
                    ("root", "root", 0o600)
                }
            };
            let folder = to.parent().unwrap_or(Path::new(ETC));
            if !folder.exists() {
                make_folder(folder, "root", group, 0o750)?;
            }
            write(&to, &content, user, group, mode)?;
        }
        if let Some(place) = read_if_there(&mark("place"))? {
            write(Path::new(backup::OLD), &place, "root", "root", 0o600)?;
        }
        self.changed(format!("the keys and {} files of settings", settings.len()));

        // Only this restore can have written them: before it the folder had no store.
        for p in ["member", "state.redb", "state.new", "log", "snapshots", "audit"]
            .map(|p| Path::new(DATA).join(p))
        {
            let r = if p.is_dir() { fs::remove_dir_all(&p) } else { fs::remove_file(&p) };
            match r {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    return Err(fault(format!("{}: {e}", p.display())));
                }
                _ => {}
            }
        }
        let revision =
            kermanich_store::refill(Path::new(DATA), &StoreOptions::default(), &part(backup::STORE))
                .map_err(|e| fault(format!("the store: {e}")))?;
        if revision != b.revision {
            return Err(fault(format!("the store has revision {revision}, not {}", b.revision)));
        }
        let mark_of_core = Path::new(DATA).join("restored.json");
        let text = serde_json::to_vec(&b).map_err(|e| fault(e.to_string()))?;
        fs::write(&mark_of_core, text).map_err(|e| fault(format!("{}: {e}", mark_of_core.display())))?;
        command(Command::new("chown").args(["-R", "kermanich:kermanich-run", DATA]))?;
        command(Command::new("sync").arg("-f").arg(DATA))?;
        self.changed(format!("the store at revision {revision}"));
        set("placed")
    }

    /// The new OpenBao is empty and has the old seal key. Its own root token does nothing but this.
    pub(crate) async fn refill_openbao(&mut self, bao: &Bao) -> Done {
        // Cut off between the mark and the end, they would still lie there.
        let end = || gone(crate::ASKED).and_then(|()| gone(crate::BIRTH));
        if mark("secrets").exists() {
            return end();
        }
        let old =
            || LoginKey::load(Path::new(crate::LOGIN)).map_err(|e| fault(format!("{}: {e}", crate::LOGIN)));
        // An empty one knows no courier, so this login is the proof that it has been filled already.
        if Session::new(old()?).token(bao).await.is_err() {
            let birth = zeroize::Zeroizing::new(
                fs::read(crate::BIRTH).map_err(|e| fault(format!("{}: {e}", crate::BIRTH)))?,
            );
            let birth: Birth =
                serde_json::from_slice(&birth).map_err(|_| fault(format!("{} is damaged", crate::BIRTH)))?;
            let path = part(backup::SECRETS);
            let snapshot = fs::read(&path).map_err(|e| fault(format!("{}: {e}", path.display())))?;
            bootstrap::restore(bao, &birth, snapshot).await?;
            let mut last = Ok(());
            for _ in 0..120 {
                wait_for(bao, &[Health::Active], 60).await?;
                last = Session::new(old()?).token(bao).await.map(|_| ());
                if last.is_ok() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            last.map_err(|f| {
                fault(format!("OpenBao took the backup, but does not know the courier: {}", f.text))
            })?;
        }
        self.changed("the secrets");
        set("secrets")?;
        end()
    }

    pub(crate) fn end_of_restore(&mut self) -> Done {
        let Some(b) = self.restored.take() else { return Ok(()) };
        // In one step. Half a folder would look like a restore that has to go on, over the living store.
        let _ = fs::remove_dir_all(OVER);
        fs::rename(WORK, OVER).map_err(|e| fault(format!("{WORK}: {e}")))?;
        command(Command::new("sync").arg("-f").arg("/var/lib"))?;
        fs::remove_dir_all(OVER).map_err(|e| fault(format!("{OVER}: {e}")))?;
        (self.say)(format!(
            "\nRestored from {}. The core shows what it knows, and starts, stops and changes nothing yet.\n\
             Make sure that the machines from before are off, for good, then:\n\n  \
             kermanich backup release --why \"<how you know>\"\n\n\
             Then set up the backup again, also on new members: kermanich backup setup --to …",
            b.name
        ));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_from_a_backup_stay_in_their_folder() {
        for good in ["store.snap", "etc/git/key"] {
            assert!(super::plain(good));
        }
        for bad in ["", "/etc/passwd", "../x", "etc/../../x", "./x"] {
            assert!(!super::plain(bad), "{bad}");
        }
    }
}
