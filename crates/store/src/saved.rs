//! Snapshot files: the whole state in one checked file.
//!
//! ```text
//! "KERMSNP1" | revision u64 | (key length u32, value length u32, key, value)* | u32::MAX, u32::MAX
//! | count u64 | crc32c u32
//! ```
use crate::log::{LogError, io_at, name, sync_dir};
use crate::state::{Pair, State, View, add, same};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"KERMSNP1";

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
pub fn save(dir: &Path, v: &dyn View) -> Result<PathBuf, SaveError> {
    let (tmp, path) = (dir.join("new.tmp"), dir.join(name(v.revision(), "snap")));
    let file = |e: io::Error| SaveError::File(io_at(&tmp)(e));
    let f = File::create(&tmp).map_err(file)?;
    let mut w = Summing { inner: BufWriter::with_capacity(1 << 20, f), crc: 0 };
    w.write_all(MAGIC).and_then(|()| w.write_all(&v.revision().to_le_bytes())).map_err(file)?;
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
    let end = |w: &mut Summing<BufWriter<File>>| {
        w.write_all(&[0xff; 8])?;
        w.write_all(&count.to_le_bytes())?;
        let crc = w.crc;
        w.inner.write_all(&crc.to_le_bytes())?;
        w.inner.flush()?;
        w.inner.get_ref().sync_all()
    };
    end(&mut w).map_err(file)?;
    drop(w);
    let check = |tmp: &Path| {
        let (_, mut r) = Reader::open(tmp)?;
        r.try_for_each(|x| x.map(|_| ()))
    };
    check(&tmp).map_err(|e| file(io::Error::other(format!("reading it back: {e}"))))?;
    fs::rename(&tmp, &path).map_err(file)?;
    sync_dir(dir).map_err(SaveError::File)?;
    Ok(path)
}

/// Fills `state` from a file and returns its revision. On an error `state` must be thrown away.
pub fn restore(path: &Path, state: &mut dyn State) -> Result<u64, String> {
    let (revision, mut r) = Reader::open(path)?;
    state.fill(revision, &mut r)?;
    Ok(revision)
}

struct Reader {
    r: Summing<BufReader<File>>,
    count: u64,
    over: bool,
}
impl Reader {
    fn open(path: &Path) -> Result<(u64, Reader), String> {
        let f = File::open(path).map_err(|e| e.to_string())?;
        let mut r = Summing { inner: BufReader::with_capacity(1 << 20, f), crc: 0 };
        let mut h = [0; 16];
        r.read_exact(&mut h).map_err(|e| e.to_string())?;
        if &h[..8] != MAGIC {
            return Err("it is no snapshot of this version".into());
        }
        Ok((u64::from_le_bytes(h[8..].try_into().unwrap()), Reader { r, count: 0, over: false }))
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
