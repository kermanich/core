//! The log: the truth. Files named after their first record.
//!
//! One writer changes the files, in the order in which it was told. Everybody reads: the newest
//! records from memory, also before they are on disk, and older ones from the files.
use crate::files::{Files, Handle, io_at, name, numbered, read};
use crate::record::{Bad, Record, alone, later_group};
use crate::*;
use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// Records in memory, for followers that are nearly up to date.
const RECENT: usize = 16 << 20;
/// Most bytes that one reading gives.
const READ: usize = 8 << 20;

#[derive(Debug, thiserror::Error)]
pub enum LogError {
    #[error("cannot use {}: {error}", path.display())]
    Io { path: PathBuf, error: io::Error },
    /// A record that was confirmed is unreadable or missing.
    #[error("{} is damaged at byte {at}, record {record}: {what}", path.display())]
    Damaged { path: PathBuf, at: u64, record: u64, what: String },
    #[error(
        "it has format {format}, and this program reads formats up to {}",
        kermanich_proto::version::FORMAT
    )]
    Newer { format: u32 },
}

/// Term and number of a record.
pub type At = (u64, u64);

pub struct Cached {
    pub record: Record,
    written: AtomicBool,
}
struct Segment {
    first: u64,
    path: PathBuf,
    file: Arc<dyn Handle>,
    /// Where each record ends.
    ends: Vec<u64>,
}
impl Segment {
    fn size(&self) -> u64 {
        self.ends.last().copied().unwrap_or(0)
    }
    fn next(&self) -> u64 {
        self.first + self.ends.len() as u64
    }
    fn start_of(&self, n: u64) -> u64 {
        (n - self.first).checked_sub(1).map_or(0, |i| self.ends[i as usize])
    }
}
struct Tail {
    /// What the writer has written. Never empty.
    segments: Vec<Segment>,
    recent: VecDeque<Arc<Cached>>,
    bytes: usize,
    last: Option<At>,
    purged: Option<At>,
}
/// What readers see. It changes at once; the files follow.
pub struct Records(Mutex<Tail>);

impl Records {
    /// The last record that was given up, and the last one there is.
    pub fn ends(&self) -> (Option<At>, Option<At>) {
        let t = self.0.lock().unwrap();
        (t.purged, t.last.max(t.purged))
    }
    /// The last record that is safe in the files.
    pub fn safe(&self) -> u64 {
        self.0.lock().unwrap().segments.last().map_or(0, |s| s.next() - 1)
    }
    pub fn add(&self, new: Vec<Record>) -> Vec<Arc<Cached>> {
        let mut t = self.0.lock().unwrap();
        let mut out = Vec::with_capacity(new.len());
        for record in new {
            t.bytes += record.size();
            t.last = Some((record.term, record.number));
            let c = Arc::new(Cached { record, written: AtomicBool::new(false) });
            t.recent.push_back(c.clone());
            out.push(c);
        }
        out
    }
    /// Readers no longer see anything after `n`.
    pub fn cut(&self, last: Option<At>) {
        let mut t = self.0.lock().unwrap();
        let n = last.map_or(0, |l| l.1);
        while t.recent.back().is_some_and(|c| c.record.number > n) {
            let c = t.recent.pop_back().expect("just seen");
            t.bytes -= c.record.size();
        }
        t.last = last;
    }
    /// Readers no longer see anything up to `to`. True when nothing is left at all.
    pub fn purge(&self, to: At) -> bool {
        let mut t = self.0.lock().unwrap();
        t.purged = t.purged.max(Some(to));
        let over = t.last.is_none_or(|l| l.1 <= to.1);
        if over {
            (t.last, t.bytes) = (None, 0);
            t.recent.clear();
        }
        over
    }
    /// Records `from..to`, as many as fit into one reading but at least one.
    pub fn read(&self, from: u64, to: u64) -> io::Result<Vec<Record>> {
        let begin = self.0.lock().unwrap().purged.map_or(0, |p| p.1 + 1);
        if from < begin && from < to {
            // Whoever gets records from a later place and does not look has a gap.
            return Err(io::Error::other(format!(
                "the records before {begin} are gone, and {from} was asked for"
            )));
        }
        self.read_raw(from, to)
    }
    /// The same, also for what has been given up but is still there.
    pub fn read_raw(&self, from: u64, to: u64) -> io::Result<Vec<Record>> {
        // A file can be cut while it is read. Then the second look sees the new state.
        let mut last = None;
        for _ in 0..3 {
            match self.once(from, to) {
                Ok(v) => return Ok(v),
                Err(e) => last = Some(e),
            }
        }
        Err(last.expect("tried"))
    }
    fn once(&self, from: u64, to: u64) -> io::Result<Vec<Record>> {
        let (mut out, mut bytes) = (Vec::new(), 0);
        let mut at = from;
        while at < to && bytes < READ {
            let (file, start, end, first) = {
                let t = self.0.lock().unwrap();
                if t.last.is_none_or(|l| at > l.1) {
                    break;
                }
                let front = t.recent.front().map_or(u64::MAX, |c| c.record.number);
                if at >= front {
                    for c in t.recent.iter().skip((at - front) as usize).take((to - at) as usize) {
                        bytes += c.record.size();
                        out.push(c.record.clone());
                        if bytes >= READ {
                            break;
                        }
                    }
                    break;
                }
                let s = t.segments.iter().rev().find(|s| s.first <= at && at < s.next());
                let s = s.ok_or_else(|| io::Error::other(format!("record {at} is not in the log")))?;
                let start = s.start_of(at);
                let mut until = at + 1;
                while until < to.min(s.next()).min(front) && s.start_of(until + 1) - start <= READ as u64 {
                    until += 1;
                }
                (s.file.clone(), start, s.start_of(until), at)
            };
            let mut b = vec![0; (end - start) as usize];
            file.read_at(start, &mut b)?;
            let mut rest = &b[..];
            while !rest.is_empty() {
                let (r, n) = Record::decode(rest)
                    .map_err(|e| io::Error::other(format!("record {at} in the log: {}", e.what)))?;
                if r.number != at {
                    return Err(io::Error::other(format!("record {} is in the place of {at}", r.number)));
                }
                rest = &rest[n..];
                out.push(r);
                at += 1;
            }
            bytes += b.len();
            debug_assert!(at > first);
        }
        Ok(out)
    }
    /// Finished files whose records are all at most `n`, with the number of their first record.
    pub fn files_up_to(&self, n: u64) -> Vec<(u64, PathBuf)> {
        let t = self.0.lock().unwrap();
        let old = t.segments.windows(2).take_while(|w| w[1].first <= n + 1);
        old.map(|w| (w[0].first, w[0].path.clone())).collect()
    }
    pub fn first_file(&self) -> u64 {
        self.0.lock().unwrap().segments[0].first
    }
}

/// The only one who changes files.
pub struct Writer {
    files: Arc<dyn Files>,
    dir: PathBuf,
    pub records: Arc<Records>,
    file_bytes: u64,
    /// After a failed flush nobody knows what is on disk. Asking again may wrongly say "fine",
    /// because the kernel forgets the pages it could not write.
    broken: Option<String>,
    /// There are records of a store with members. Build 1 wrote only the other kind.
    pub raft: bool,
    #[cfg(test)]
    pub no_flush: bool,
    buf: Vec<u8>,
}

impl Writer {
    /// Reads every record, cuts off a torn end and opens the log for writing. Records up to `known`
    /// were confirmed, so the log must reach that far, unless the state up to `installed` came from
    /// another member.
    pub fn open(
        files: &Arc<dyn Files>,
        dir: &Path,
        known: u64,
        installed: u64,
        purged: Option<At>,
        file_bytes: u64,
    ) -> Result<Writer, LogError> {
        let found = numbered(&**files, dir, "seg")?;
        let begin = purged.map_or(1, |p| p.1 + 1);
        let mut next = found.first().map_or(begin, |f| f.0);
        let damaged = |path: &Path, at: u64, record: u64, what: String| LogError::Damaged {
            path: path.into(),
            at,
            record,
            what,
        };
        let mut segments: Vec<Segment> = Vec::new();
        let mut last: Option<At> = None;
        let mut raft = false;
        for (i, (first, path)) in found.iter().enumerate() {
            let is_last = i + 1 == found.len();
            let bytes = read(&**files, path).map_err(io_at(path))?;
            if *first != next {
                return Err(damaged(path, 0, next, format!("the file with record {next} is missing")));
            }
            let file = files.open(path).map_err(io_at(path))?;
            let (mut at, mut ends) = (0, Vec::new());
            while at < bytes.len() {
                let Bad { what, whole } = match Record::decode(&bytes[at..]) {
                    Ok((r, _)) if r.number != next => {
                        let what = format!("record {} is in its place", r.number);
                        return Err(damaged(path, at as u64, next, what));
                    }
                    Ok((r, n)) => {
                        raft |= !alone(&bytes[at..]);
                        last = Some((r.term, r.number));
                        next += 1;
                        at += n;
                        ends.push(at as u64);
                        continue;
                    }
                    Err(b) => b,
                };
                let why = if whole {
                    Some(what.to_owned())
                } else if !is_last {
                    Some(format!("{what}, and later files follow"))
                } else if next <= known {
                    Some(format!("{what}, and the state file shows that it was confirmed"))
                } else {
                    later_group(&bytes, at + 1, next).map(|(r, later)| {
                        format!("{what}, but record {r} at byte {later} is good and was written later")
                    })
                };
                if let Some(why) = why {
                    return Err(damaged(path, at as u64, next, why));
                }
                cut(&**files, path, &*file, &bytes[at..], at as u64)?;
                break;
            }
            segments.push(Segment { first: *first, path: path.clone(), file, ends });
        }
        let tail = Tail { segments, recent: VecDeque::new(), bytes: 0, last, purged };
        let mut w = Writer {
            files: files.clone(),
            dir: dir.into(),
            records: Arc::new(Records(Mutex::new(tail))),
            file_bytes,
            broken: None,
            raft,
            #[cfg(test)]
            no_flush: false,
            buf: Vec::new(),
        };
        if next < begin.max(known + 1) {
            // Given up on purpose and interrupted, or replaced by a state from another member.
            let on_purpose = known <= installed.max(begin - 1);
            if !on_purpose {
                let what =
                    format!("the log ends at record {}, but records up to {known} were confirmed", next - 1);
                let last = found.last().map_or(dir, |f| &f.1);
                return Err(damaged(last, 0, next, what));
            }
            if next < begin {
                w.reset(begin).map_err(io_at(dir))?;
            }
        } else if found.first().is_some_and(|f| f.0 > begin) {
            let first = found[0].0;
            return Err(damaged(dir, 0, begin, format!("the log starts only at record {first}")));
        }
        if w.records.0.lock().unwrap().segments.is_empty() {
            w.start(next).map_err(io_at(dir))?;
        }
        // Records that a crash left only in memory must be on disk before anyone counts on them. To flush is not
        // enough: after an error Linux shows pages that never reached the disk, and the next flush says that
        // all is well. So they are written once more. What the state knows was flushed without an error.
        let (file, from, path) = {
            let t = w.records.0.lock().unwrap();
            let s = t.segments.last().expect("one exists");
            let sure = (known + 1).saturating_sub(s.first).min(s.ends.len() as u64) as usize;
            (s.file.clone(), sure.checked_sub(1).map_or(0, |i| s.ends[i]), s.path.clone())
        };
        let mut unsure = vec![0; (file.len().map_err(io_at(&path))? - from) as usize];
        file.read_at(from, &mut unsure).map_err(io_at(&path))?;
        if !unsure.is_empty() {
            file.write_at(from, &unsure).map_err(io_at(&path))?;
        }
        file.sync().map_err(io_at(dir))?;
        files.sync_dir(dir).map_err(io_at(dir))?;
        Ok(w)
    }

    fn guard<T>(&mut self, what: &str, r: io::Result<T>) -> io::Result<T> {
        r.map_err(|e| {
            let why = format!("cannot {what} in {}: {e}", self.dir.display());
            self.broken = Some(why.clone());
            io::Error::new(e.kind(), why)
        })
    }
    fn whole(&self) -> io::Result<()> {
        self.broken.as_ref().map_or(Ok(()), |why| Err(io::Error::other(why.clone())))
    }
    /// A new file whose first record is `next`.
    fn start(&mut self, next: u64) -> io::Result<()> {
        let path = self.dir.join(name(next, "seg"));
        let file = self.files.create(&path)?;
        self.files.sync_dir(&self.dir)?;
        let s = Segment { first: next, path, file, ends: Vec::new() };
        self.records.0.lock().unwrap().segments.push(s);
        Ok(())
    }

    /// Appends a group and returns once it is on disk.
    pub fn append(&mut self, group: &[Arc<Cached>]) -> io::Result<()> {
        self.whole()?;
        let Some(first) = group.first() else { return Ok(()) };
        let first = first.record.number;
        let (mut file, mut size, next) = {
            let t = self.records.0.lock().unwrap();
            let s = t.segments.last().expect("one exists");
            (s.file.clone(), s.size(), s.next())
        };
        if first != next {
            let e = Err(io::Error::other(format!("record {first} does not follow {}", next - 1)));
            return self.guard("write", e);
        }
        if size >= self.file_bytes {
            let r = self.start(next);
            self.guard("start a file", r)?;
            file = self.records.0.lock().unwrap().segments.last().expect("just made").file.clone();
            size = 0;
        }
        self.buf.clear();
        let mut ends = Vec::with_capacity(group.len());
        for c in group {
            Record { group: first, ..c.record.clone() }.encode(&mut self.buf);
            ends.push(size + self.buf.len() as u64);
        }
        #[cfg(test)]
        let file: Arc<dyn Handle> =
            if self.no_flush { Arc::new(crate::sim::check::NoFlush(file)) } else { file };
        let r = file.write_at(size, &self.buf).and_then(|()| file.sync());
        self.guard("write", r)?;
        self.buf.shrink_to(4 << 20);
        let mut t = self.records.0.lock().unwrap();
        t.segments.last_mut().expect("one exists").ends.extend(ends);
        group.iter().for_each(|c| c.written.store(true, Ordering::Relaxed));
        while t.bytes > RECENT && t.recent.front().is_some_and(|c| c.written.load(Ordering::Relaxed)) {
            let c = t.recent.pop_front().expect("just seen");
            t.bytes -= c.record.size();
        }
        Ok(())
    }
    /// Removes every record after `n`, from the end backwards. Nothing is written after them before
    /// they are gone for good.
    pub fn truncate(&mut self, n: u64) -> io::Result<()> {
        self.whole()?;
        crate::seen("records of an earlier leader taken back");
        loop {
            let (path, file, cut_at, only) = {
                let mut t = self.records.0.lock().unwrap();
                let only = t.segments.len() == 1;
                let s = t.segments.last_mut().expect("one exists");
                if s.first > n && !only {
                    let s = t.segments.pop().expect("one exists");
                    (s.path, s.file, None, false)
                } else {
                    let keep = (n + 1).saturating_sub(s.first) as usize;
                    s.ends.truncate(keep);
                    (s.path.clone(), s.file.clone(), Some(s.size()), only)
                }
            };
            let r = match cut_at {
                None => self.files.remove(&path).and_then(|()| self.files.sync_dir(&self.dir)),
                Some(size) => file.set_len(size).and_then(|()| file.sync()),
            };
            self.guard("cut the end off", r)?;
            if cut_at.is_some() || only {
                return Ok(());
            }
        }
    }
    /// Forgets everything. The next record is `next`.
    pub fn reset(&mut self, next: u64) -> io::Result<()> {
        self.whole()?;
        let old = std::mem::take(&mut self.records.0.lock().unwrap().segments);
        let r = old
            .iter()
            .try_for_each(|s| self.files.remove(&s.path))
            .and_then(|()| self.files.sync_dir(&self.dir))
            .and_then(|()| self.start(next));
        self.guard("begin anew", r)
    }
    /// Removes finished files that begin before `first`.
    pub fn drop_before(&mut self, first: u64) -> io::Result<()> {
        loop {
            let path = {
                let mut t = self.records.0.lock().unwrap();
                if t.segments.len() < 2 || t.segments[0].first >= first {
                    return Ok(());
                }
                t.segments.remove(0).path
            };
            let r = self.files.remove(&path);
            self.guard("remove old records", r)?;
            let _ = self.files.remove(&path.with_extension("torn"));
        }
    }
}

/// Cuts a torn end off, and keeps the bytes next to the log for whoever wants to look.
fn cut(files: &dyn Files, path: &Path, file: &dyn Handle, tail: &[u8], at: u64) -> Result<(), LogError> {
    crate::seen("a torn end cut off");
    if let Ok(f) = files.create(&path.with_extension("torn")) {
        let _ = f.write_at(0, tail);
    }
    eprintln!("store: cut {} bytes of an unfinished write off {} at byte {at}", tail.len(), path.display());
    file.set_len(at).and_then(|()| file.sync()).map_err(io_at(path))
}

/// Every record of one finished file, for the audit export.
pub(crate) fn read_file(files: &dyn Files, path: &Path) -> Result<Vec<Record>, LogError> {
    let bytes = read(files, path).map_err(io_at(path))?;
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
