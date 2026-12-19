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
            let name = |n: u32| PathBuf::from(format!("{}.{n}", self.path.display()));
            for n in (1..KEEP).rev() {
                if name(n).exists() {
                    std::fs::rename(name(n), name(n + 1))?;
                }
            }
            std::fs::rename(&self.path, name(1))?;
            *f = open(&self.path)?;
        }
        f.write_all(format!("{}\n", Json::Object(line)).as_bytes())?;
        f.sync_data()
    }
}
