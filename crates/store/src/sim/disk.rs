//! A disk that forgets what was not flushed, also halves of writes, and that can lose power between any
//! two of its operations.
use crate::files::{Files, Handle};
use std::any::Any;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

enum Op {
    Write(u64, Vec<u8>),
    Len(u64),
}
impl Op {
    fn onto(&self, d: &mut Vec<u8>) {
        match self {
            Op::Write(at, b) => {
                let (at, end) = (*at as usize, *at as usize + b.len());
                if d.len() < end {
                    d.resize(end, 0);
                }
                d[at..end].copy_from_slice(b);
            }
            Op::Len(n) => d.resize(*n as usize, 0),
        }
    }
}
#[derive(Default)]
struct File {
    now: Vec<u8>,
    safe: Vec<u8>,
    open: Vec<Op>,
}
#[derive(Default)]
struct State {
    files: HashMap<u64, File>,
    names: BTreeMap<PathBuf, u64>,
    safe_names: BTreeMap<PathBuf, u64>,
    open_names: Vec<(PathBuf, Option<u64>)>,
    next: u64,
    /// Goes up with every loss of power. Programs from before can no longer do anything.
    life: u64,
    /// Operations until the power fails.
    fuse: Option<u32>,
    locked: bool,
    free: f64,
    /// Says "flushed" without doing it. Only to show that the checks notice.
    pub lies: bool,
}
#[derive(Clone)]
pub struct SimDisk {
    state: Arc<Mutex<State>>,
    life: u64,
}
pub struct SimFile {
    disk: SimDisk,
    id: u64,
}
impl fmt::Debug for SimFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "file {}", self.id)
    }
}
fn gone() -> io::Error {
    io::Error::other("the machine is off")
}

impl SimDisk {
    pub fn new() -> SimDisk {
        let s = State { free: 0.5, next: 1, ..State::default() };
        SimDisk { state: Arc::new(Mutex::new(s)), life: 0 }
    }
    fn step<T>(&self, f: impl FnOnce(&mut State) -> io::Result<T>) -> io::Result<T> {
        let mut s = self.state.lock().unwrap();
        super::trace(|| format!("disk {:p} {:?}", Arc::as_ptr(&self.state), s.fuse).replace("0x", ""));
        if s.life != self.life {
            return Err(gone());
        }
        if let Some(n) = &mut s.fuse {
            if *n == 0 {
                s.life += 1;
                return Err(gone());
            }
            *n -= 1;
        }
        f(&mut s)
    }
    pub fn burn_after(&self, n: u32) {
        self.state.lock().unwrap().fuse = Some(n);
    }
    pub fn mend(&self) {
        self.state.lock().unwrap().fuse = None;
    }
    pub fn is_off(&self) -> bool {
        self.state.lock().unwrap().life != self.life
    }
    pub fn set_free(&self, share: f64) {
        self.state.lock().unwrap().free = share;
    }
    pub fn lie(&self) {
        self.state.lock().unwrap().lies = true;
    }
    /// The power fails and comes back. What was not flushed is there, half there or gone.
    pub fn power_cut(&self) -> SimDisk {
        let mut s = self.state.lock().unwrap();
        let s = &mut *s;
        s.life += 1;
        (s.fuse, s.locked) = (None, false);
        // Names change in order, as in the journal of a file system.
        let kept = fastrand::usize(0..=s.open_names.len());
        for (p, id) in s.open_names.drain(..).take(kept) {
            _ = match id {
                Some(id) => s.safe_names.insert(p, id),
                None => s.safe_names.remove(&p),
            };
        }
        s.names = s.safe_names.clone();
        let used: Vec<u64> = s.names.values().copied().collect();
        s.files.retain(|id, _| used.contains(id));
        let mut ids: Vec<u64> = s.files.keys().copied().collect();
        ids.sort();
        for id in ids {
            let f = s.files.get_mut(&id).unwrap();
            for op in f.open.drain(..) {
                match (fastrand::u8(0..4), op) {
                    (0 | 1, op) => op.onto(&mut f.safe),
                    (2, Op::Write(at, mut b)) => {
                        // Sectors arrive in any order; here a beginning and perhaps the end.
                        b.truncate(fastrand::usize(0..=b.len()));
                        Op::Write(at, b).onto(&mut f.safe);
                    }
                    _ => {}
                }
            }
            f.now = f.safe.clone();
        }
        SimDisk { state: self.state.clone(), life: s.life }
    }
}
impl Files for SimDisk {
    fn make_dir(&self, _: &Path) -> io::Result<()> {
        self.step(|_| Ok(()))
    }
    fn list(&self, dir: &Path) -> io::Result<Vec<PathBuf>> {
        self.step(|s| Ok(s.names.keys().filter(|p| p.parent() == Some(dir)).cloned().collect()))
    }
    fn exists(&self, p: &Path) -> bool {
        self.state.lock().unwrap().names.contains_key(p)
    }
    fn open(&self, p: &Path) -> io::Result<Arc<dyn Handle>> {
        let id = self.step(|s| s.names.get(p).copied().ok_or(io::ErrorKind::NotFound.into()))?;
        Ok(Arc::new(SimFile { disk: self.clone(), id }))
    }
    fn create(&self, p: &Path) -> io::Result<Arc<dyn Handle>> {
        let id = self.step(|s| {
            if let Some(id) = s.names.get(p) {
                let f = s.files.get_mut(id).unwrap();
                f.now.clear();
                f.open.push(Op::Len(0));
                return Ok(*id);
            }
            s.next += 1;
            s.files.insert(s.next, File::default());
            s.names.insert(p.into(), s.next);
            s.open_names.push((p.into(), Some(s.next)));
            Ok(s.next)
        })?;
        Ok(Arc::new(SimFile { disk: self.clone(), id }))
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.step(|s| {
            let id = s.names.remove(from).ok_or(io::Error::from(io::ErrorKind::NotFound))?;
            s.names.insert(to.into(), id);
            s.open_names.push((to.into(), Some(id)));
            s.open_names.push((from.into(), None));
            Ok(())
        })
    }
    fn remove(&self, p: &Path) -> io::Result<()> {
        self.step(|s| {
            s.names.remove(p).ok_or(io::Error::from(io::ErrorKind::NotFound))?;
            s.open_names.push((p.into(), None));
            Ok(())
        })
    }
    fn sync_dir(&self, _: &Path) -> io::Result<()> {
        self.step(|s| {
            if s.lies {
                return Ok(());
            }
            s.open_names.clear();
            s.safe_names = s.names.clone();
            Ok(())
        })
    }
    fn lock(&self, _: &Path) -> io::Result<Box<dyn Any + Send + Sync>> {
        struct Unlock(SimDisk);
        impl Drop for Unlock {
            fn drop(&mut self) {
                let _ = self.0.step(|s| {
                    s.locked = false;
                    Ok(())
                });
            }
        }
        self.step(|s| match std::mem::replace(&mut s.locked, true) {
            true => Err(io::ErrorKind::WouldBlock.into()),
            false => Ok(()),
        })?;
        Ok(Box::new(Unlock(self.clone())))
    }
    fn free(&self, _: &Path) -> Option<f64> {
        Some(self.state.lock().unwrap().free)
    }
}
impl SimFile {
    fn on<T>(&self, f: impl FnOnce(&mut File, bool) -> io::Result<T>) -> io::Result<T> {
        self.disk.step(|s| f(s.files.get_mut(&self.id).ok_or_else(gone)?, s.lies))
    }
}
impl Handle for SimFile {
    fn len(&self) -> io::Result<u64> {
        self.on(|f, _| Ok(f.now.len() as u64))
    }
    fn read_at(&self, at: u64, out: &mut [u8]) -> io::Result<()> {
        self.on(|f, _| {
            let b = f.now.get(at as usize..at as usize + out.len());
            out.copy_from_slice(b.ok_or(io::Error::from(io::ErrorKind::UnexpectedEof))?);
            Ok(())
        })
    }
    fn write_at(&self, at: u64, data: &[u8]) -> io::Result<()> {
        self.on(|f, _| {
            let op = Op::Write(at, data.to_vec());
            op.onto(&mut f.now);
            f.open.push(op);
            Ok(())
        })
    }
    fn set_len(&self, len: u64) -> io::Result<()> {
        self.on(|f, _| {
            Op::Len(len).onto(&mut f.now);
            f.open.push(Op::Len(len));
            Ok(())
        })
    }
    fn sync(&self) -> io::Result<()> {
        self.on(|f, lies| {
            if !lies {
                let File { safe, open, .. } = f;
                open.drain(..).for_each(|op| op.onto(safe));
            }
            Ok(())
        })
    }
}
