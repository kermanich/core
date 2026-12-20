//! Snapshot files: the whole state in one checked file.
//!
//! ```text
//! "KERMSNP2" | revision u64 | length u32, what Raft knows | (key length u32, value length u32, key, value)* | u32::MAX, u32::MAX
//! | count u64 | crc32c u32
//! ```
//! Version 1, of a single machine, has no second part.
use crate::files::{Files, Handle, io_at, name};
use crate::log::LogError;
use crate::state::{MEMBERS, OWN, Pair, State, TERM, View, add, same};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAGIC: &[u8; 8] = b"KERMSNP2";
const ALONE: &[u8; 8] = b"KERMSNP1";

/// Reads or writes a file from its beginning to its end.
struct Along(Arc<dyn Handle>, u64, u64);
impl Write for Along {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0.write_at(self.1, b)?;
        self.1 += b.len() as u64;
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Read for Along {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = (self.2 - self.1).min(b.len() as u64) as usize;
        self.0.read_at(self.1, &mut b[..n])?;
        self.1 += n as u64;
        Ok(n)
    }
}

struct Summing<T> {
    inner: T,
    crc: u32,
}
impl<T: Write> Write for Summing<T> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(b)?;
        self.crc = crc32c::crc32c_append(self.crc, &b[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}
impl<T: Read> Read for Summing<T> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(b)?;
        self.crc = crc32c::crc32c_append(self.crc, &b[..n]);
        Ok(n)
    }
}

#[derive(Debug)]
pub enum SaveError {
    /// The state does not match its checksums, so a copy of it would be wrong too.
    State(String),
    File(LogError),
}

/// Writes the file, reads it back, and only then gives it its name.
pub fn save(files: &dyn Files, dir: &Path, v: &dyn View) -> Result<PathBuf, SaveError> {
    let (tmp, path) = (dir.join("new.tmp"), dir.join(name(v.revision(), "snap")));
    let file = |e: io::Error| SaveError::File(io_at(&tmp)(e));
    let f = files.create(&tmp).map_err(file)?;
    let mut w = Summing { inner: BufWriter::with_capacity(1 << 18, Along(f.clone(), 0, 0)), crc: 0 };
    let raft = Known::of(v).encode();
    w.write_all(MAGIC)
        .and_then(|()| w.write_all(&v.revision().to_le_bytes()))
        .and_then(|()| w.write_all(&(raft.len() as u32).to_le_bytes()))
        .and_then(|()| w.write_all(&raft))
        .map_err(file)?;
    let (mut sums, mut count, mut failed) = (Default::default(), 0u64, None);
    let read = v.each(&mut |k, x| {
        add(&mut sums, k, x);
        count += 1;
        let head = [(k.len() as u32).to_le_bytes(), (x.len() as u32).to_le_bytes()].concat();
        w.write_all(&head).and_then(|()| w.write_all(k)).and_then(|()| w.write_all(x)).map_err(|e| {
            failed = Some(e);
            "stop".into()
        })
    });
    if let Some(e) = failed {
        return Err(file(e));
    }
    read.and_then(|()| same(&sums, v.sums())).map_err(SaveError::State)?;
    let end = |w: &mut Summing<BufWriter<Along>>| {
        w.write_all(&[0xff; 8])?;
        w.write_all(&count.to_le_bytes())?;
        let crc = w.crc;
        w.inner.write_all(&crc.to_le_bytes())?;
        w.inner.flush()?;
        f.sync()
    };
    end(&mut w).map_err(file)?;
    drop(w);
    let check = |tmp: &Path| {
        let (_, _, mut r) = Reader::open(files, tmp)?;
        r.try_for_each(|x| x.map(|_| ()))
    };
    check(&tmp).map_err(|e| file(io::Error::other(format!("reading it back: {e}"))))?;
    files.rename(&tmp, &path).and_then(|()| files.sync_dir(dir)).map_err(file)?;
    Ok(path)
}

/// Term of the last applied record and the members at that point, as stored.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Known {
    pub term: Option<u64>,
    pub members: Vec<u8>,
}
impl Known {
    pub fn of(v: &dyn View) -> Known {
        let term = v.get(OWN, TERM).and_then(|e| e.value[..].try_into().ok()).map(u64::from_le_bytes);
        Known { term, members: v.get(OWN, MEMBERS).map_or_else(Vec::new, |e| e.value.to_vec()) }
    }
    fn encode(&self) -> Vec<u8> {
        let term = self.term.map_or_else(Vec::new, |t| t.to_le_bytes().to_vec());
        [&[term.len() as u8], &term[..], &self.members].concat()
    }
    fn decode(b: &[u8]) -> Option<Known> {
        let (n, rest) = b.split_first()?;
        let (term, members) = rest.split_at_checked(*n as usize)?;
        let term = if term.is_empty() { None } else { Some(u64::from_le_bytes(term.try_into().ok()?)) };
        Some(Known { term, members: members.to_vec() })
    }
}
/// What the file says about itself. Its content is not checked.
pub fn head(files: &dyn Files, path: &Path) -> Result<(u64, Known), String> {
    Reader::open(files, path).map(|(r, k, _)| (r, k))
}
/// Reads everything and compares the checksum.
pub fn check(files: &dyn Files, path: &Path) -> Result<(u64, Known), String> {
    let (revision, known, mut r) = Reader::open(files, path)?;
    r.try_for_each(|x| x.map(|_| ()))?;
    Ok((revision, known))
}

/// Fills `state` from a file and returns its revision. On an error `state` must be thrown away.
pub fn restore(files: &dyn Files, path: &Path, state: &mut dyn State) -> Result<u64, String> {
    let (revision, _, mut r) = Reader::open(files, path)?;
    state.fill(revision, &mut r)?;
    Ok(revision)
}

struct Reader {
    r: Summing<BufReader<Along>>,
    count: u64,
    over: bool,
}
impl Reader {
    fn open(files: &dyn Files, path: &Path) -> Result<(u64, Known, Reader), String> {
        let f = files.open(path).map_err(|e| e.to_string())?;
        let size = f.len().map_err(|e| e.to_string())?;
        let mut r = Summing { inner: BufReader::with_capacity(1 << 18, Along(f, 0, size)), crc: 0 };
        let mut h = [0; 16];
        r.read_exact(&mut h).map_err(|e| e.to_string())?;
        let known = if &h[..8] == ALONE {
            Known::default()
        } else if &h[..8] == MAGIC {
            let mut n = [0; 4];
            r.read_exact(&mut n).map_err(|e| e.to_string())?;
            let mut b = Vec::new();
            (&mut r).take(u32::from_le_bytes(n).into()).read_to_end(&mut b).map_err(|e| e.to_string())?;
            Known::decode(&b).ok_or("its beginning is damaged")?
        } else {
            return Err("it is no snapshot of this version".into());
        };
        Ok((u64::from_le_bytes(h[8..].try_into().unwrap()), known, Reader { r, count: 0, over: false }))
    }
    fn one(&mut self) -> io::Result<Option<(Vec<u8>, Vec<u8>)>> {
        let mut h = [0; 8];
        self.r.read_exact(&mut h)?;
        if h == [0xff; 8] {
            self.r.read_exact(&mut h)?;
            let crc = self.r.crc;
            let mut c = [0; 4];
            self.r.inner.read_exact(&mut c)?;
            let whole = u64::from_le_bytes(h) == self.count && u32::from_le_bytes(c) == crc;
            return if whole { Ok(None) } else { Err(io::Error::other("the checksum is wrong")) };
        }
        self.count += 1;
        let mut part = |n: &[u8]| {
            let n = u32::from_le_bytes(n.try_into().unwrap()) as u64;
            let mut b = Vec::new();
            // Grows with what is there, not with what a damaged length claims.
            match (&mut self.r).take(n).read_to_end(&mut b)? as u64 == n {
                true => Ok(b),
                false => Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
            }
        };
        Ok(Some((part(&h[..4])?, part(&h[4..])?)))
    }
}
impl Iterator for Reader {
    type Item = Pair;
    fn next(&mut self) -> Option<Pair> {
        if self.over {
            return None;
        }
        let r = self.one().map_err(|e| e.to_string()).transpose();
        self.over = !matches!(r, Some(Ok(_)));
        r
    }
}
