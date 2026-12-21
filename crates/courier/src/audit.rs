//! One line per decision, on disk before anything is delivered. Never a value, its length or hash.
use serde_json::{Map, Value as Json};
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const KEEP: u32 = 8;

pub struct Audit {
    path: PathBuf,
    max: u64,
    file: Mutex<File>,
}
fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new().append(true).create(true).mode(0o600).open(path)
}
impl Audit {
    pub fn open(path: &Path, max: u64) -> io::Result<Audit> {
        Ok(Audit { path: path.into(), max, file: Mutex::new(open(path)?) })
    }
    pub fn write(&self, what: &str, caller: u32, fields: &[(&str, String)]) -> io::Result<()> {
        let at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let mut line = Map::from_iter([
            ("at".into(), at.into()),
            ("what".into(), what.into()),
            ("caller".into(), caller.into()),
        ]);
        line.extend(fields.iter().map(|(k, v)| ((*k).to_owned(), Json::from(v.as_str()))));
        let mut f = self.file.lock().unwrap();
        if f.metadata()?.len() > self.max {
            // The new file exists before anything moves, so a disk without room changes nothing. Until it
            // works the old one goes on growing: no line is lost, and secrets are still delivered.
            let next = self.path.with_extension("next");
            match open(&next) {
                Ok(new) => {
                    self.rotate(&next)?;
                    *f = new;
                }
                // A file that has no name any more would take lines that nobody can read.
                Err(e) if !self.path.exists() => return Err(e),
                Err(_) => {}
            }
        }
        f.write_all(format!("{}\n", Json::Object(line)).as_bytes())?;
        f.sync_data()
    }
    fn rotate(&self, next: &Path) -> io::Result<()> {
        // An earlier try can have ended right before its last step. Then nothing has to make room.
        if self.path.exists() {
            let name = |n: u32| PathBuf::from(format!("{}.{n}", self.path.display()));
            for n in (1..KEEP).rev() {
                if name(n).exists() {
                    std::fs::rename(name(n), name(n + 1))?;
                }
            }
            std::fs::rename(&self.path, name(1))?;
        }
        std::fs::rename(next, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rotation_that_fails_once_loses_nothing() {
        let dir = std::env::temp_dir().join(format!("kerm-audit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("audit.log");
        let a = Audit::open(&path, 200).unwrap();
        let next = path.with_extension("next");
        // A folder in the way: the new file cannot be opened.
        std::fs::create_dir(&next).unwrap();
        for i in 0..10 {
            a.write("Use", i, &[]).unwrap();
        }
        assert!(!dir.join("audit.log.1").exists());
        std::fs::remove_dir(&next).unwrap();
        for i in 10..20 {
            a.write("Use", i, &[]).unwrap();
        }
        let text = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
        let all: String =
            (1..=KEEP).rev().map(|n| text(&dir.join(format!("audit.log.{n}")))).collect::<String>()
                + &text(&path);
        let seen: Vec<u32> = all
            .lines()
            .map(|l| serde_json::from_str::<Json>(l).unwrap()["caller"].as_u64().unwrap() as u32)
            .collect();
        assert_eq!(seen, (0..20).collect::<Vec<_>>());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
