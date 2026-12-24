//! Signs requests about files in the backups of volumes (`core/spec16-volume-backup.md`, section 5). A machine that
//! makes a backup never gets the login of the place. It gets a signature for one file, good for 15 minutes.
//!
//! The courier has no network. So the login comes to it in a file, which `kermanich backup login` writes as root.
use crate::{Courier, refused};
use kermanich_backup::Login;
use kermanich_model::Id;
use kermanich_proto::{
    Fault,
    backup::{Ask, Kind},
    secrets::Reply,
};
use std::{
    collections::BTreeMap,
    io::ErrorKind,
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};

/// One backup has thousands of files. The log says once in this time that a machine writes or reads them.
const QUIET: Duration = Duration::from_secs(3600);
/// Machine, repository, and what it does there.
type What = (Id, Id, u32, &'static str);
#[derive(Default)]
pub struct Said(Mutex<BTreeMap<What, Instant>>);
impl Said {
    fn is_new(&self, w: &What) -> bool {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|_, at| at.elapsed() < QUIET);
        !m.contains_key(w)
    }
    fn note(&self, w: What) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).insert(w, Instant::now());
    }
}

impl Courier {
    pub(crate) async fn backup_file(
        &self,
        uid: u32,
        node: &Id,
        volume: &Id,
        number: u32,
        ask: &Ask,
    ) -> Result<Reply, Fault> {
        let p = self.placements()?;
        let mut mine = p.backups.iter().filter(|b| b.node == *node && b.volume == *volume);
        let Some(right) = mine.find(|b| b.number == number && b.rights.allows(ask)) else {
            return Err(refused("this machine may not do that with the backups of this volume"));
        };
        let login = self.login(&right.place, matches!(ask, Ask::Write { .. } | Ask::Remove(_)))?;
        let (does, file) = match ask {
            Ask::List { .. } | Ask::Size(_) | Ask::Read { .. } => ("reads", None),
            Ask::Write { file, .. } => ("writes", Some(file).filter(|f| f.kind == Kind::Snapshot)),
            Ask::Remove(f) => ("removes", Some(f)),
        };
        let w = (node.clone(), volume.clone(), number, does);
        // What goes, and each finished backup, stands there by its name.
        if file.is_some() || self.said.is_new(&w) {
            let mut f = vec![
                ("node", node.to_string()),
                ("volume", volume.to_string()),
                ("number", number.to_string()),
                ("does", does.to_owned()),
            ];
            f.extend(file.map(|x| ("file", x.path())));
            self.log("BackupFile", uid, &f)?;
            self.said.note(w);
        }
        let at = login.volume(&self.installation, volume, number)?;
        at.signed(ask).await.map(Reply::BackupFile)
    }
    /// The login for this place. Another installation can still be alive and write to the place from before, so there
    /// nothing is ever written or removed.
    fn login(&self, place: &str, changes: bool) -> Result<Login, Fault> {
        let now = login(&self.login)?;
        if let Some(l) = now.as_ref().filter(|l| place.is_empty() || l.to == place) {
            return Ok(l.clone());
        }
        let none = |t: String| Fault::new("NoBackupPlace", t).fix("kermanich backup setup, on this member");
        if place.is_empty() {
            return Err(none("this member has no login for the place of the backups".into()));
        }
        match login(&self.old_login)?.filter(|l| l.to == place) {
            Some(_) if changes => Err(refused("the place from before is only read")),
            Some(l) => Ok(l),
            None => Err(none(format!("this backup lies in {place}, and this member has no login for that"))),
        }
    }
}
/// Read afresh each time: a login of AWS changes every few hours. `None`: there is no such place.
fn login(at: &Path) -> Result<Option<Login>, Fault> {
    let no = |t: String| Fault::new("NoBackupPlace", t).fix("kermanich backup setup, on this member");
    let t = match std::fs::read(at) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        t => zeroize::Zeroizing::new(t.map_err(|e| no(format!("{}: {e}", at.display())))?),
    };
    // Never with what it could not read: that is the login.
    serde_json::from_slice(&t).map(Some).map_err(|_| no(format!("{} is damaged", at.display())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Caller, audit::Audit, bao::Bao, login::LoginKey, login::Session};
    use kermanich_backup::Keys;
    use kermanich_proto::{
        backup::{File, Rights, Signed},
        mode::Says,
        secrets::{PlacedBackup, Placements, Request},
        wire,
    };
    use std::path::PathBuf;

    fn id(n: u128) -> Id {
        Id::from_parts(7, n)
    }
    fn file(kind: Kind, c: char) -> File {
        File { kind, name: c.to_string().repeat(64) }
    }
    fn write(kind: Kind) -> Ask {
        Ask::Write { file: file(kind, 'a'), sha256: "a".repeat(64) }
    }
    /// Without OpenBao, because no secret is needed here.
    fn courier(name: &str) -> (PathBuf, Courier) {
        let d = std::env::temp_dir().join(format!("kerm-backups-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        LoginKey::create(&d.join("key")).unwrap();
        let c = Courier {
            installation: "home".into(),
            file: Says::Production,
            bao: Bao::new(d.join("no.sock")),
            session: Session::new(LoginKey::load(&d.join("key")).unwrap()),
            audit: Audit::open(&d.join("audit.log"), 1 << 20).unwrap(),
            placements: d.join("placements.cbor"),
            nodes: d.join("nodes"),
            token_keys: Default::default(),
            login: d.join("login"),
            old_login: d.join("old-login"),
            said: Default::default(),
        };
        (d, c)
    }
    fn place(d: &Path, backups: Vec<PlacedBackup>) {
        let p = Placements { backups, ..Placements::default() };
        std::fs::write(d.join("placements.cbor"), wire::encode(&p).unwrap()).unwrap();
    }
    fn login(d: &Path) {
        login_for(&d.join("login"), "s3://example-backup/here");
    }
    fn login_for(file: &Path, to: &str) {
        let keys =
            Keys { id: "EXAMPLEID".into(), secret: "not-a-secret".to_owned().into(), session: String::new() };
        let l = Login {
            to: to.into(),
            region: "eu-central-1".into(),
            endpoint: Some("https://s3.example.com".into()),
            ca: None,
            keys,
        };
        std::fs::write(file, serde_json::to_vec(&l).unwrap()).unwrap();
    }
    async fn ask(c: &Courier, node: u128, volume: u128, number: u32, ask: Ask) -> Result<Signed, Fault> {
        let q = Request::BackupFile { node: id(node), volume: id(volume), number, ask };
        match c.answer(Caller::Root, 0, q).await? {
            Reply::BackupFile(s) => Ok(s),
            r => panic!("{r:?}"),
        }
    }

    #[tokio::test]
    async fn a_machine_gets_only_what_the_table_says() {
        let (d, c) = courier("table");
        login(&d);
        // No table yet: nothing is signed.
        assert_eq!(ask(&c, 1, 5, 1, write(Kind::Data)).await.unwrap_err().code, "NoPlacements");
        let placed = |node, volume, rights| PlacedBackup {
            node: id(node),
            volume: id(volume),
            number: 1,
            rights,
            place: String::new(),
        };
        place(&d, vec![placed(1, 5, Rights::Backup), placed(2, 5, Rights::Read)]);
        let s = ask(&c, 1, 5, 1, write(Kind::Data)).await.unwrap();
        let path = format!("/example-backup/here/home/volumes/{}/1/data/aa/{}", id(5), "a".repeat(64));
        assert_eq!(
            (s.method.as_str(), s.host.as_str(), s.target.as_str()),
            ("PUT", "s3.example.com", path.as_str())
        );
        assert!(!format!("{s:?} {:?}", s.headers).contains("not-a-secret"));
        // Another node, volume or history, something that this right does not have, and a content that is not the name.
        let other = Ask::Write { file: file(Kind::Data, 'a'), sha256: "b".repeat(64) };
        for (n, v, h, a) in [
            (3, 5, 1, write(Kind::Data)),
            (1, 6, 1, write(Kind::Data)),
            (1, 5, 2, write(Kind::Data)),
            (2, 5, 1, write(Kind::Data)),
            (1, 5, 1, write(Kind::Key)),
            (1, 5, 1, Ask::Remove(file(Kind::Snapshot, 'a'))),
            (1, 5, 1, other),
        ] {
            assert_eq!(
                ask(&c, n, v, h, a.clone()).await.unwrap_err().code,
                "NotAllowed",
                "{n} {v} {h} {a:?}"
            );
        }
        ask(&c, 2, 5, 1, Ask::Size(file(Kind::Data, 'a'))).await.unwrap();
        // An engine makes no backups of volumes.
        let q = || Request::BackupFile { node: id(1), volume: id(5), number: 1, ask: write(Kind::Data) };
        assert_eq!(c.answer(Caller::Engine, 5, q()).await.unwrap_err().code, "NotAllowed");
        // The table changes, and the right is gone at once.
        place(&d, vec![]);
        assert_eq!(ask(&c, 1, 5, 1, write(Kind::Data)).await.unwrap_err().code, "NotAllowed");
        let _ = std::fs::remove_dir_all(d);
    }
    #[tokio::test]
    async fn without_a_login_it_says_what_to_do() {
        let (d, c) = courier("login");
        place(
            &d,
            vec![PlacedBackup {
                node: id(1),
                volume: id(5),
                number: 1,
                rights: Rights::Backup,
                place: String::new(),
            }],
        );
        let e = ask(&c, 1, 5, 1, write(Kind::Data)).await.unwrap_err();
        assert!(e.code == "NoBackupPlace" && e.fix.contains("backup setup"), "{e:?}");
        std::fs::write(d.join("login"), "{\"keys\": \"not-a-secret\"").unwrap();
        let e = ask(&c, 1, 5, 1, write(Kind::Data)).await.unwrap_err();
        assert!(e.text.contains("damaged") && !e.text.contains("not-a-secret"), "{e:?}");
        let _ = std::fs::remove_dir_all(d);
    }
    /// After a restore the installation from before may be alive, and write there.
    #[tokio::test]
    async fn the_place_from_before_is_only_read() {
        let (d, c) = courier("old");
        login_for(&d.join("login"), "s3://example-backup/new");
        login_for(&d.join("old-login"), "s3://example-backup/old");
        let snapshots: std::collections::BTreeSet<String> = [("a".repeat(64))].into();
        let put = |at: &str| {
            let one =
                |rights| PlacedBackup { node: id(1), volume: id(5), number: 1, rights, place: at.to_owned() };
            place(&d, vec![one(Rights::Backup), one(Rights::Tidy { snapshots: snapshots.clone() })]);
        };
        let remove = || Ask::Remove(file(Kind::Snapshot, 'a'));
        for (at, folder) in
            [("s3://example-backup/old", "old"), ("s3://example-backup/new", "new"), ("", "new")]
        {
            put(at);
            let s = ask(&c, 1, 5, 1, Ask::Size(file(Kind::Data, 'a'))).await.unwrap();
            assert!(s.target.starts_with(&format!("/example-backup/{folder}/home/")), "{at}: {}", s.target);
            for a in [write(Kind::Data), remove()] {
                let code = ask(&c, 1, 5, 1, a).await.err().map(|e| e.code);
                assert_eq!(code.as_deref(), (folder == "old").then_some("NotAllowed"), "{at}");
            }
        }
        put("s3://example-backup/third");
        let e = ask(&c, 1, 5, 1, Ask::Size(file(Kind::Data, 'a'))).await.unwrap_err();
        assert!(e.code == "NoBackupPlace" && e.text.contains("/third"), "{e:?}");
        // No new place yet: what is there can come back, and nothing new is made.
        std::fs::remove_file(d.join("login")).unwrap();
        put("s3://example-backup/old");
        ask(&c, 1, 5, 1, Ask::Size(file(Kind::Data, 'a'))).await.unwrap();
        let _ = std::fs::remove_dir_all(d);
    }
    #[tokio::test]
    async fn the_log_has_every_backup_and_not_every_file() {
        let (d, c) = courier("log");
        login(&d);
        let snapshots = [("b".repeat(64))].into();
        place(
            &d,
            vec![
                PlacedBackup {
                    node: id(1),
                    volume: id(5),
                    number: 1,
                    rights: Rights::Backup,
                    place: String::new(),
                },
                PlacedBackup {
                    node: id(1),
                    volume: id(5),
                    number: 1,
                    rights: Rights::Tidy { snapshots },
                    place: String::new(),
                },
            ],
        );
        for _ in 0..5 {
            ask(&c, 1, 5, 1, write(Kind::Data)).await.unwrap();
        }
        ask(&c, 1, 5, 1, write(Kind::Snapshot)).await.unwrap();
        ask(&c, 1, 5, 1, Ask::Remove(file(Kind::Snapshot, 'b'))).await.unwrap();
        ask(&c, 1, 5, 1, Ask::Remove(file(Kind::Data, 'c'))).await.unwrap();
        let log = std::fs::read_to_string(d.join("audit.log")).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.len(), 4, "{log}");
        assert!(lines[1].contains(&format!("snapshots/{}", "a".repeat(64))), "{log}");
        assert!(lines[2].contains("removes") && lines[2].contains(&"b".repeat(64)), "{log}");
        assert!(!log.contains("Signature") && !log.contains("not-a-secret"));
        let _ = std::fs::remove_dir_all(d);
    }
}
