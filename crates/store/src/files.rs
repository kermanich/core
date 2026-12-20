//! The few things the store wants from a disk. The simulator has a disk of its own behind this, one
//! that forgets what was not flushed.
use crate::log::LogError;
use std::any::Any;
use std::fmt::Debug;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// An open file. It stays readable when its name is gone.
#[allow(clippy::len_without_is_empty)]
pub trait Handle: Send + Sync + Debug {
    fn len(&self) -> io::Result<u64>;
    fn read_at(&self, at: u64, out: &mut [u8]) -> io::Result<()>;
    fn write_at(&self, at: u64, data: &[u8]) -> io::Result<()>;
    fn set_len(&self, len: u64) -> io::Result<()>;
    /// Returns once everything written before is safe.
    fn sync(&self) -> io::Result<()>;
}
pub trait Files: Send + Sync {
    fn make_dir(&self, p: &Path) -> io::Result<()>;
    fn list(&self, dir: &Path) -> io::Result<Vec<PathBuf>>;
    fn exists(&self, p: &Path) -> bool;
    fn open(&self, p: &Path) -> io::Result<Arc<dyn Handle>>;
    fn create(&self, p: &Path) -> io::Result<Arc<dyn Handle>>;
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn remove(&self, p: &Path) -> io::Result<()>;
    /// New names, changed names and removed names in this folder are safe after this.
    fn sync_dir(&self, dir: &Path) -> io::Result<()>;
    /// Held until the result is dropped.
    fn lock(&self, p: &Path) -> io::Result<Box<dyn Any + Send + Sync>>;
    /// Share of the disk that is free, 0 to 1. `None` when it cannot be found out.
    fn free(&self, p: &Path) -> Option<f64>;
}

pub fn read(files: &dyn Files, p: &Path) -> io::Result<Vec<u8>> {
    let f = files.open(p)?;
    let mut b = vec![0; f.len()? as usize];
    f.read_at(0, &mut b)?;
    Ok(b)
}
/// The whole file is there under its name, or nothing changed.
pub fn replace(files: &dyn Files, p: &Path, data: &[u8]) -> io::Result<()> {
    let new = p.with_extension("new");
    let f = files.create(&new)?;
    f.write_at(0, data)?;
    f.sync()?;
    files.rename(&new, p)?;
    files.sync_dir(p.parent().unwrap_or(Path::new("/")))
}

pub(crate) fn io_at(path: &Path) -> impl FnOnce(io::Error) -> LogError + '_ {
    move |error| LogError::Io { path: path.into(), error }
}
pub(crate) fn name(first: u64, ext: &str) -> String {
    format!("{first:020}.{ext}")
}
/// Files named by number, in order. A folder that cannot be read is an error, not an empty list.
pub(crate) fn numbered(files: &dyn Files, dir: &Path, ext: &str) -> Result<Vec<(u64, PathBuf)>, LogError> {
    let all = files.list(dir).map_err(io_at(dir))?;
    let number = |p: &PathBuf| match p.extension().is_some_and(|x| x == ext) {
        true => p.file_stem()?.to_str()?.parse().ok(),
        false => None,
    };
    let mut v: Vec<(u64, PathBuf)> = all.into_iter().filter_map(|p| Some((number(&p)?, p))).collect();
    v.sort();
    Ok(v)
}

/// The disk of this machine.
pub struct Disk;
#[derive(Debug)]
struct Real(File);
impl Handle for Real {
    fn len(&self) -> io::Result<u64> {
        Ok(self.0.metadata()?.len())
    }
    fn read_at(&self, at: u64, out: &mut [u8]) -> io::Result<()> {
        self.0.read_exact_at(out, at)
    }
    fn write_at(&self, at: u64, data: &[u8]) -> io::Result<()> {
        self.0.write_all_at(data, at)
    }
    fn set_len(&self, len: u64) -> io::Result<()> {
        self.0.set_len(len)
    }
    fn sync(&self) -> io::Result<()> {
        self.0.sync_data()
    }
}
fn open(p: &Path, new: bool) -> io::Result<Arc<dyn Handle>> {
    let f = OpenOptions::new().read(true).write(true).create(new).truncate(new).open(p)?;
    Ok(Arc::new(Real(f)))
}
impl Files for Disk {
    fn make_dir(&self, p: &Path) -> io::Result<()> {
        fs::create_dir_all(p)
    }
    fn list(&self, dir: &Path) -> io::Result<Vec<PathBuf>> {
        fs::read_dir(dir)?.map(|e| Ok(e?.path())).collect()
    }
    fn exists(&self, p: &Path) -> bool {
        // "Cannot look" is not "is not there".
        p.try_exists().unwrap_or(true)
    }
    fn open(&self, p: &Path) -> io::Result<Arc<dyn Handle>> {
        open(p, false)
    }
    fn create(&self, p: &Path) -> io::Result<Arc<dyn Handle>> {
        open(p, true)
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }
    fn remove(&self, p: &Path) -> io::Result<()> {
        fs::remove_file(p)
    }
    fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        File::open(dir)?.sync_all()
    }
    fn lock(&self, p: &Path) -> io::Result<Box<dyn Any + Send + Sync>> {
        /// A program that is being started has a copy of every open file for a moment. Closing ours
        /// would leave the lock to that copy, so it is given up by name.
        struct Held(File);
        impl Drop for Held {
            fn drop(&mut self) {
                let _ = self.0.unlock();
            }
        }
        let f = File::create(p)?;
        f.try_lock().map_err(io::Error::from)?;
        Ok(Box::new(Held(f)))
    }
    fn free(&self, p: &Path) -> Option<f64> {
        let s = rustix::fs::statvfs(p).ok()?;
        Some(s.f_bavail as f64 / s.f_blocks.max(1) as f64)
    }
}
