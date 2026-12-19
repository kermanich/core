//! The log: the truth. Files named after their first record, each record checked by a CRC32C.
//!
//! ```text
//! length u32 | crc32c u32 | version u8 | number u64 | group u64 | term u64 | time u64 | writes
//! ```
//! The length counts everything after the checksum, and the checksum covers the length too.
//! `group` is the number of the first record that was written and flushed together with this one.
//! A later group starts only after a flush, so a broken record is a torn write exactly when no good
//! record of a *later group* follows it.
use crate::*;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

const VERSION: u8 = 1;
const HEAD: usize = 8;
const FIXED: usize = 1 + 4 * 8;
/// Larger batches are refused before they reach the log.
pub const MAX_RECORD: usize = 256 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub number: u64,
    pub group: u64,
    /// Always 1 until the log is replicated.
    pub term: u64,
    /// Milliseconds since 1970.
    pub time: u64,
    pub writes: Arc<[Write]>,
}

/// Bytes that a batch takes in the log.
pub fn size_of(writes: &[Write]) -> usize {
    let one = |w: &Write| match w {
        Write::Put(k, v) => 11 + k.table.len() + k.key.len() + v.len(),
        Write::Delete(k) => 7 + k.table.len() + k.key.len(),
    };
    HEAD + FIXED + writes.iter().map(one).sum::<usize>()
}

#[derive(Debug, PartialEq, Eq)]
pub struct Bad {
    pub what: &'static str,
    /// The checksum is right, so this is no torn write.
    whole: bool,
}
const fn bad(what: &'static str) -> Bad {
    Bad { what, whole: false }
}

impl Record {
    pub fn encode(&self, out: &mut Vec<u8>) {
        let start = out.len();
        out.extend([0; HEAD]);
        out.push(VERSION);
        for n in [self.number, self.group, self.term, self.time] {
            out.extend(n.to_le_bytes());
        }
        for w in self.writes.iter() {
            let k = w.key();
            out.push(matches!(w, Write::Delete(_)) as u8);
            out.extend((k.table.len() as u16).to_le_bytes());
            out.extend((k.key.len() as u32).to_le_bytes());
            out.extend(k.table.as_bytes());
            out.extend(k.key.as_bytes());
            if let Write::Put(_, v) = w {
                out.extend((v.len() as u32).to_le_bytes());
                out.extend(v);
            }
        }
        let len = ((out.len() - start - HEAD) as u32).to_le_bytes();
        out[start..start + 4].copy_from_slice(&len);
        let crc = crc32c::crc32c_append(crc32c::crc32c(&len), &out[start + HEAD..]);
        out[start + 4..start + 8].copy_from_slice(&crc.to_le_bytes());
    }

    /// The record at the start of `b` and its size, or what is wrong with it.
    pub fn decode(b: &[u8]) -> Result<(Record, usize), Bad> {
        let body = frame(b)?;
        let (fixed, rest) = body.split_at(FIXED);
        if fixed[0] != VERSION {
            return Err(Bad { what: "it was written by another version of kermanich", whole: true });
        }
        let n = |i: usize| u64::from_le_bytes(fixed[1 + i * 8..9 + i * 8].try_into().unwrap());
        let writes = writes_of(rest).ok_or(Bad { what: "its content cannot be read", whole: true })?;
        let r = Record { number: n(0), group: n(1), term: n(2), time: n(3), writes };
        Ok((r, HEAD + body.len()))
    }
}

/// Checks length and checksum only.
fn frame(b: &[u8]) -> Result<&[u8], Bad> {
    if b.len() < HEAD {
        return Err(bad("it is cut off"));
    }
    let len = u32::from_le_bytes(b[..4].try_into().unwrap()) as usize;
    if !(FIXED..=MAX_RECORD).contains(&len) {
        return Err(bad("its length makes no sense"));
    }
    let body = b.get(HEAD..HEAD + len).ok_or(bad("it is cut off"))?;
    let crc = crc32c::crc32c_append(crc32c::crc32c(&b[..4]), body);
    if crc.to_le_bytes() != b[4..8] { Err(bad("its checksum is wrong")) } else { Ok(body) }
}

fn writes_of(mut b: &[u8]) -> Option<Arc<[Write]>> {
    fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
        let (a, rest) = b.split_at_checked(n)?;
        *b = rest;
        Some(a)
    }
    let long = |b: &mut &[u8]| Some(u32::from_le_bytes(take(b, 4)?.try_into().ok()?) as usize);
    let mut out = Vec::new();
    while !b.is_empty() {
        let kind = take(&mut b, 1)?[0];
        let t = u16::from_le_bytes(take(&mut b, 2)?.try_into().ok()?) as usize;
        let k = long(&mut b)?;
        let table = String::from_utf8(take(&mut b, t)?.to_vec()).ok()?;
        let key = Key { table, key: String::from_utf8(take(&mut b, k)?.to_vec()).ok()? };
        out.push(match kind {
            0 => {
                let n = long(&mut b)?;
                Write::Put(key, take(&mut b, n)?.to_vec())
            }
            1 => Write::Delete(key),
            _ => return None,
        });
    }
    Some(out.into())
}

#[derive(Debug, thiserror::Error)]
pub enum LogError {
    #[error("cannot use {}: {error}", path.display())]
    Io { path: PathBuf, error: io::Error },
    /// A record that was confirmed is unreadable or missing.
    #[error("{} is damaged at byte {at}, record {record}: {what}", path.display())]
    Damaged { path: PathBuf, at: u64, record: u64, what: String },
}
pub(crate) fn io_at(path: &Path) -> impl FnOnce(io::Error) -> LogError + '_ {
    move |error| LogError::Io { path: path.into(), error }
}

pub(crate) fn name(first: u64, ext: &str) -> String {
    format!("{first:020}.{ext}")
}
/// Files named by number, in order. A folder that cannot be read is an error, not an empty list.
pub(crate) fn numbered(dir: &Path, ext: &str) -> Result<Vec<(u64, PathBuf)>, LogError> {
    let mut v = Vec::new();
    for e in fs::read_dir(dir).map_err(io_at(dir))? {
        let p = e.map_err(io_at(dir))?.path();
        if p.extension().is_some_and(|x| x == ext)
            && let Some(n) = p.file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse().ok())
        {
            v.push((n, p));
        }
    }
    v.sort();
    Ok(v)
}
pub(crate) fn sync_dir(dir: &Path) -> Result<(), LogError> {
    File::open(dir).and_then(|f| f.sync_all()).map_err(io_at(dir))
}

pub struct Log {
    dir: PathBuf,
    file: File,
    path: PathBuf,
    size: u64,
    /// After a failed flush nobody knows what is on disk. Asking again may wrongly say "fine",
    /// because the kernel forgets the pages it could not write.
    broken: bool,
    buf: Vec<u8>,
    #[cfg(test)]
    pub(crate) fail_sync: Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Debug)]
pub enum AppendError {
    /// Nothing was kept, and the log can be used again.
    NoRoom,
    Broken(String),
}

impl Log {
    /// Reads every record, gives it to `each`, cuts off a torn end and opens the log for writing.
    /// The state holds everything up to `known`: the log must go on from there without a gap, and
    /// must not end before it. Returns the last number.
    pub fn open(
        dir: &Path,
        known: u64,
        mut each: impl FnMut(Record) -> Result<(), LogError>,
    ) -> Result<(Log, u64), LogError> {
        let files = numbered(dir, "seg")?;
        let mut next = files.first().map_or(1, |f| f.0);
        let damaged = |path: &Path, at: usize, record: u64, what: String| LogError::Damaged {
            path: path.into(),
            at: at as u64,
            record,
            what,
        };
        if next > known + 1 {
            return Err(damaged(dir, 0, known + 1, format!("the log starts only at record {next}")));
        }
        let mut end = 0;
        for (i, (first, path)) in files.iter().enumerate() {
            let last = i + 1 == files.len();
            let bytes = fs::read(path).map_err(io_at(path))?;
            if *first != next {
                return Err(damaged(path, 0, next, format!("the file with record {next} is missing")));
            }
            let mut at = 0;
            while at < bytes.len() {
                let Bad { what, whole } = match Record::decode(&bytes[at..]) {
                    Ok((r, _)) if r.number != next => {
                        return Err(damaged(path, at, next, format!("record {} is in its place", r.number)));
                    }
                    Ok((r, n)) => {
                        each(r)?;
                        next += 1;
                        at += n;
                        continue;
                    }
                    Err(b) => b,
                };
                let why = if whole {
                    Some(what.to_owned())
                } else if !last {
                    Some(format!("{what}, and later files follow"))
                } else if next <= known {
                    Some(format!("{what}, and the state file shows that it was confirmed"))
                } else {
                    later_group(&bytes, at + 1, next).map(|(r, later)| {
                        format!("{what}, but record {r} at byte {later} is good and was written later")
                    })
                };
                if let Some(why) = why {
                    return Err(damaged(path, at, next, why));
                }
                cut(path, &bytes[at..], at as u64)?;
                break;
            }
            end = at as u64;
        }
        if next <= known {
            let what =
                format!("the log ends at record {}, but records up to {known} were confirmed", next - 1);
            return Err(damaged(files.last().map_or(dir, |f| &f.1), end as usize, next, what));
        }
        let path = files.last().map_or_else(|| dir.join(name(next, "seg")), |f| f.1.clone());
        let mut log = Log {
            dir: dir.into(),
            file: open_end(&path)?,
            path,
            size: end,
            broken: false,
            buf: Vec::new(),
            #[cfg(test)]
            fail_sync: Arc::default(),
        };
        // Records that a crash left only in memory must be on disk before anyone sees them.
        log.sync().map_err(|e| LogError::Io { path: log.path.clone(), error: io::Error::other(e) })?;
        sync_dir(dir)?;
        Ok((log, next - 1))
    }

    /// Appends a group and returns once it is on disk.
    pub fn append(&mut self, group: &[Record]) -> Result<(), AppendError> {
        if self.broken {
            return Err(AppendError::Broken("an earlier write failed".into()));
        }
        self.buf.clear();
        group.iter().for_each(|r| r.encode(&mut self.buf));
        if let Err(e) = self.file.write_all(&self.buf) {
            let full = matches!(e.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded);
            // Nobody was told about these bytes, so they may go.
            if full && self.file.set_len(self.size).is_ok() {
                return Err(AppendError::NoRoom);
            }
            self.broken = true;
            return Err(AppendError::Broken(format!("cannot write {}: {e}", self.path.display())));
        }
        self.sync().map_err(AppendError::Broken)?;
        self.size += self.buf.len() as u64;
        self.buf.shrink_to(4 << 20);
        Ok(())
    }
    fn sync(&mut self) -> Result<(), String> {
        let r = self.file.sync_data();
        #[cfg(test)]
        let r = match self.fail_sync.load(std::sync::atomic::Ordering::SeqCst) {
            true => Err(io::Error::other("planned failure")),
            false => r,
        };
        r.map_err(|e| {
            self.broken = true;
            format!("cannot flush {}: {e}", self.path.display())
        })
    }

    pub fn size(&self) -> u64 {
        self.size
    }
    /// Starts a new file whose first record is `next`.
    pub fn roll(&mut self, next: u64) -> Result<(), LogError> {
        if self.size == 0 {
            return Ok(());
        }
        let path = self.dir.join(name(next, "seg"));
        self.file = open_end(&path)?;
        sync_dir(&self.dir)?;
        (self.path, self.size) = (path, 0);
        Ok(())
    }
}

fn open_end(path: &Path) -> Result<File, LogError> {
    OpenOptions::new().create(true).append(true).open(path).map_err(io_at(path))
}

/// Looks at every byte after a broken record for a good one of a group that began after `broken`.
fn later_group(b: &[u8], from: usize, broken: u64) -> Option<(u64, usize)> {
    (from..b.len().saturating_sub(HEAD + FIXED - 1)).find_map(|at| {
        let h = &b[at..];
        let n = |i: usize| u64::from_le_bytes(h[HEAD + 1 + i * 8..HEAD + 9 + i * 8].try_into().unwrap());
        // Cheap tests first: a checksum at every byte would take minutes.
        let likely = h[HEAD] == VERSION && n(1) > broken && n(0) >= n(1) && n(0) - broken < 1 << 32;
        (likely && frame(h).is_ok()).then(|| (n(0), at))
    })
}

/// Cuts a torn end off, and keeps the bytes next to the log for whoever wants to look.
fn cut(path: &Path, tail: &[u8], at: u64) -> Result<(), LogError> {
    let _ = fs::write(path.with_extension("torn"), tail);
    eprintln!("store: cut {} bytes of an unfinished write off {} at byte {at}", tail.len(), path.display());
    let f = OpenOptions::new().write(true).open(path).map_err(io_at(path))?;
    f.set_len(at).and_then(|()| f.sync_all()).map_err(io_at(path))
}

/// Every record of one finished file, for the audit export.
pub(crate) fn read_file(path: &Path) -> Result<Vec<Record>, LogError> {
    let bytes = fs::read(path).map_err(io_at(path))?;
    let (mut at, mut out) = (0, Vec::<Record>::new());
    while at < bytes.len() {
        let (r, n) = Record::decode(&bytes[at..]).map_err(|b| LogError::Damaged {
            path: path.into(),
            at: at as u64,
            record: out.last().map_or(0, |r| r.number + 1),
            what: b.what.into(),
        })?;
        out.push(r);
        at += n;
    }
    Ok(out)
}
