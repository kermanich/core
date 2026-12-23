//! The audit log outside the store: one file for each day, readable without any of our programs.
//!
//! `2026-12-20.jsonl` has one entry in each line, and `2026-12-20.jsonl.sha256` is what `sha256sum --check`
//! reads. Every member writes them from its own copy of the table. The leader later removes old entries from
//! the table with an ordinary change, and each member looks again before it applies that change: an entry
//! that is in no checked file on this machine is written to one first. So neither a change of leader, nor a
//! lost message, nor a member that was away can remove the last copy of an entry from a machine.
//!
//! Compared with Kubernetes 1218fe6f, below `staging/src/k8s.io/apiserver`: `plugin/pkg/audit/log/backend.go`
//! writes to a file only, `pkg/server/options/audit.go` limits it by size and age, and each API server has only
//! its own requests. Here every member has all entries, and what is recent stays in the store.
use crate::db::{Db, View, WriteError};
use jiff::{Timestamp, ToSpan, civil::Date, tz::TimeZone};
use kermanich_model::{Id, Value};
use kermanich_proto::{client::AuditEntry, wire};
use kermanich_store::{Keeper, Snapshot, Step, Write};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, BufRead, BufReader, Read, Write as _},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

const AUDIT: &str = "audit";
/// Clocks of two leaders may differ. A day is written once there is an entry this much later.
const LATE_MS: u64 = 3_600_000;
const DAY_MS: u64 = 86_400_000;
/// So much is read from files for one question. Whoever wants more has the files.
const READ: u64 = 256 << 20;
/// Entries that one change removes.
const PART: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Entries stay in the store for so many days, or until there are too many.
    pub table_days: u64,
    pub table_entries: u64,
    pub file_days: u64,
    pub file_bytes: u64,
}
impl Default for Limits {
    fn default() -> Limits {
        Limits { table_days: 30, table_entries: 100_000, file_days: 400, file_bytes: 5 << 30 }
    }
}

#[derive(Serialize, Deserialize)]
struct Line {
    key: String,
    number: u64,
    /// The same as `at`, for people.
    time: String,
    at: u64,
    who: String,
    object: Option<Id>,
    label: String,
    what: String,
    detail: serde_json::Value,
    /// Only where `detail` had to leave something out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exact: Option<Value>,
}
impl Line {
    fn new(key: &str, e: AuditEntry) -> Line {
        let plain = e.detail.to_json().ok();
        let same = plain.as_ref().is_some_and(|j| Value::from_json(j) == e.detail);
        Line {
            key: key.into(),
            number: e.number,
            time: Timestamp::from_millisecond(e.at as i64).map_or_else(|_| String::new(), |t| t.to_string()),
            at: e.at,
            who: e.who,
            object: e.object,
            label: e.label,
            what: e.what,
            detail: plain.unwrap_or(serde_json::Value::Null),
            exact: (!same).then_some(e.detail),
        }
    }
    fn entry(self) -> AuditEntry {
        AuditEntry {
            number: self.number,
            at: self.at,
            who: self.who,
            object: self.object,
            label: self.label,
            what: self.what,
            detail: self.exact.unwrap_or_else(|| Value::from_json(&self.detail)),
        }
    }
}

fn time_of(key: &str) -> u64 {
    key.split('-').next().and_then(|t| t.parse().ok()).unwrap_or(0)
}
fn day_of(key: &str) -> Date {
    Timestamp::from_millisecond(time_of(key) as i64).unwrap_or_default().to_zoned(TimeZone::UTC).date()
}
/// When this day begins, as keys begin.
fn begin(d: Date) -> u64 {
    d.to_zoned(TimeZone::UTC).map_or(0, |z| z.timestamp().as_millisecond().max(0) as u64)
}
fn key_at(ms: u64) -> String {
    format!("{ms:015}")
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
type Cut = Box<dyn FnMut(&str) -> bool + Send>;

pub struct Archive {
    dir: PathBuf,
    pub limits: Limits,
    /// Keys in checked files, for the days that were looked at last.
    held: Mutex<BTreeMap<Date, BTreeSet<String>>>,
    /// For tests: called between two steps that a power cut may separate.
    #[cfg(test)]
    pub cut: Mutex<Option<Cut>>,
}
/// An entry as it is in the table: its number and its bytes.
type Kept = (u64, Arc<[u8]>);
/// An archive file and its day.
type Filed = (Date, PathBuf);

impl Archive {
    /// Reads `audit.yaml`, which may have any of `table-days`, `table-entries`, `file-days` and
    /// `file-megabytes`. Without the file there are the usual limits.
    pub fn read_limits(p: &Path) -> Result<Limits, String> {
        let (mut l, name) = (Limits::default(), p.display().to_string());
        let text = match fs::read(p) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(l),
            Err(e) => return Err(format!("cannot read {name}: {e}")),
        };
        let docs = kermanich_file::parse(&name, &text).map_err(|e| e.to_string())?;
        // Not ignored: records would then be deleted earlier than somebody wanted.
        docs.first()
            .map_or(Ok(()), |d| kermanich_file::known::refuse(&name, d, kermanich_file::known::AUDIT))?;
        let Some(Value::Map(m)) = docs.first().map(|d| &d.value) else { return Ok(l) };
        for (k, v) in m {
            let n = match v {
                Value::Int(n) if *n > 0 => *n as u64,
                _ => return Err(format!("{name}: `{k}` has to be a number above 0")),
            };
            match k.as_str() {
                "table-days" => l.table_days = n,
                "table-entries" => l.table_entries = n,
                "file-days" => l.file_days = n,
                "file-megabytes" => l.file_bytes = n << 20,
                _ => return Err(format!("{name}: nobody knows `{k}`")),
            }
        }
        Ok(l)
    }
    pub fn open(dir: &Path, limits: Limits) -> io::Result<Arc<Archive>> {
        fs::create_dir_all(dir)?;
        Ok(Arc::new(Archive {
            dir: dir.into(),
            limits,
            held: Mutex::default(),
            #[cfg(test)]
            cut: Mutex::default(),
        }))
    }
    #[cfg(test)]
    fn may_cut(&self, at: &str) -> io::Result<()> {
        match self.cut.lock().unwrap().as_mut().is_some_and(|f| f(at)) {
            true => Err(io::Error::other(format!("cut at {at}"))),
            false => Ok(()),
        }
    }
    #[cfg(not(test))]
    fn may_cut(&self, _: &str) -> io::Result<()> {
        Ok(())
    }

    /// All files with a checksum beside them, by day. One without is unfinished and counts for nothing.
    fn files(&self) -> io::Result<Vec<Filed>> {
        let mut out = vec![];
        for e in fs::read_dir(&self.dir)? {
            let p = e?.path();
            let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let day = name.get(..10).and_then(|d| d.parse::<Date>().ok());
            if let (Some(d), true) = (day, name.ends_with(".jsonl"))
                && sums(&p).exists()
            {
                out.push((d, p));
            }
        }
        out.sort();
        Ok(out)
    }
    /// Keys of this day that are safe on this disk: in files whose checksum is right.
    fn load(&self, day: Date) -> io::Result<BTreeSet<String>> {
        let mut out = BTreeSet::new();
        for (_, p) in self.files()?.into_iter().filter(|f| f.0 == day) {
            match keys_of(&p) {
                Ok(k) => out.extend(k),
                Err(e) => eprintln!("core: ALERT {} is damaged and counts for nothing: {e}", p.display()),
            }
        }
        Ok(out)
    }
    #[cfg(test)]
    pub fn all_keys(&self) -> BTreeSet<String> {
        self.files().unwrap().iter().filter_map(|f| keys_of(&f.1).ok()).flatten().collect()
    }
    fn hold(&self, day: Date, held: &mut BTreeMap<Date, BTreeSet<String>>) -> io::Result<()> {
        if !held.contains_key(&day) {
            let keys = self.load(day)?;
            // Two days are enough: the one that is removed, and the next.
            while held.len() > 1 {
                held.pop_first();
            }
            held.insert(day, keys);
        }
        Ok(())
    }
    /// The content is safe under its name before the checksum is, and the checksum makes it count.
    fn write(&self, name: &str, lines: impl Iterator<Item = Line>) -> io::Result<u64> {
        let (to, tmp) = (self.dir.join(format!("{name}.jsonl")), self.dir.join(format!("{name}.new")));
        let mut f = io::BufWriter::new(fs::File::create(&tmp)?);
        let (mut sum, mut n) = (Sha256::new(), 0);
        for l in lines {
            let mut b = serde_json::to_vec(&l)?;
            b.push(b'\n');
            sum.update(&b);
            f.write_all(&b)?;
            n += 1;
        }
        self.may_cut("half written")?;
        f.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        // An older one under this name has no valid checksum, or the caller has what it says.
        let _ = fs::remove_file(sums(&to));
        fs::rename(&tmp, &to)?;
        self.may_cut("no checksum yet")?;
        let mut f = fs::File::create(&tmp)?;
        f.write_all(format!("{}  {name}.jsonl\n", hex(&sum.finalize())).as_bytes())?;
        f.sync_all()?;
        fs::rename(&tmp, sums(&to))?;
        fs::File::open(&self.dir)?.sync_all()?;
        self.may_cut("written")?;
        Ok(n)
    }

    /// Writes every finished day that has no file yet. Returns how many it wrote.
    pub fn export(&self, v: &dyn Snapshot) -> io::Result<usize> {
        let there: BTreeSet<Date> = self.files()?.into_iter().map(|f| f.0).collect();
        let mut written = 0;
        for day in days(v) {
            let end = begin(day) + DAY_MS;
            let later = !v.scan(AUDIT, "", Some(&key_at(end + LATE_MS)), 1).is_empty();
            if !later {
                break;
            }
            if there.contains(&day) {
                continue;
            }
            let n = self.write(&day.to_string(), entries(v, day).map(|(k, e)| Line::new(&k, e)))?;
            eprintln!("core: {n} audit entries of {day} are in {}", self.dir.display());
            self.held.lock().unwrap().remove(&day);
            written += 1;
        }
        // The next day that goes from the table is checked now, and not while a change waits for it.
        if let Some(day) = days(v).next() {
            self.hold(day, &mut self.held.lock().unwrap())?;
        }
        Ok(written)
    }
    /// Removes files that are too old or too many, oldest first.
    pub fn clean(&self, v: &dyn Snapshot, now: u64) -> io::Result<()> {
        // What the table still has would only be written again.
        let needed = days(v).next().map_or(u64::MAX, begin);
        let mut all = vec![];
        for e in fs::read_dir(&self.dir)? {
            let e = e?;
            let (p, m) = (e.path(), e.metadata()?);
            let name = e.file_name().to_string_lossy().into_owned();
            // Until build 4 the store copied its own records here, as `<number>.audit`.
            let old = p.extension().is_some_and(|x| x == "audit");
            let day = name.get(..10).and_then(|d| d.parse::<Date>().ok()).filter(|_| !old);
            let time = match day {
                Some(d) => begin(d),
                None if old => {
                    let t = m.modified()?.duration_since(std::time::UNIX_EPOCH);
                    t.map_or(0, |d| d.as_millis() as u64)
                }
                None => continue,
            };
            all.push((time, p, m.len()));
        }
        all.sort();
        let mut sum: u64 = all.iter().map(|f| f.2).sum();
        for (time, p, len) in all {
            let fits = time + self.limits.file_days * DAY_MS > now && sum <= self.limits.file_bytes;
            if fits || time >= needed {
                continue;
            }
            // Without its content a checksum says nothing. The other way round the file would not count.
            fs::remove_file(&p)?;
            sum -= len;
        }
        self.held.lock().unwrap().clear();
        Ok(())
    }

    /// Entries older than `before` that fit, oldest first, and whether older ones may exist elsewhere.
    fn read(
        &self,
        before: &str,
        limit: usize,
        fits: &dyn Fn(&Line) -> bool,
        hint: Option<&str>,
    ) -> (Vec<AuditEntry>, bool) {
        let (mut out, mut left, mut days) = (vec![], READ, BTreeMap::<Date, Vec<PathBuf>>::new());
        for (d, p) in self.files().unwrap_or_default() {
            days.entry(d).or_default().push(p);
        }
        for (d, files) in days.into_iter().rev().filter(|d| key_at(begin(d.0)).as_str() < before) {
            if out.len() >= limit {
                return (out.into_iter().rev().collect(), false);
            }
            let mut of_day = BTreeMap::new();
            for p in files {
                let len = fs::metadata(&p).map_or(0, |m| m.len());
                let Some(rest) = left.checked_sub(len) else {
                    return (out.into_iter().rev().collect(), true);
                };
                left = rest;
                let Ok(f) = fs::File::open(&p) else { continue };
                for l in BufReader::new(f).lines().map_while(Result::ok) {
                    if hint.is_some_and(|h| !l.contains(h)) {
                        continue;
                    }
                    match serde_json::from_str::<Line>(&l) {
                        Ok(l) if l.key.as_str() < before && fits(&l) => _ = of_day.insert(l.key.clone(), l),
                        Ok(_) => {}
                        Err(e) => eprintln!("core: {d}: a line of the audit cannot be read: {e}"),
                    }
                }
            }
            let room = limit - out.len();
            out.extend(of_day.into_values().rev().take(room).map(Line::entry));
        }
        (out.into_iter().rev().collect(), false)
    }
    /// Puts what only the files still have before `recent`, which came from the table.
    fn older(
        &self,
        v: &View,
        mut recent: Vec<AuditEntry>,
        limit: usize,
        of: Option<&Id>,
        before: u64,
    ) -> Vec<AuditEntry> {
        if recent.len() >= limit {
            return recent;
        }
        let first = v.first_audit().unwrap_or_else(|| key_at(999_999_999_999_999));
        let first = first.min(key_at(before.min(999_999_999_999_999)));
        let fits = |l: &Line| of.is_none_or(|o| l.object.as_ref() == Some(o));
        let (mut out, more) = self.read(&first, limit - recent.len(), &fits, of.map(Id::as_str));
        if more {
            out.insert(
                0,
                AuditEntry {
                    number: 0,
                    at: out.first().or(recent.first()).map_or(0, |e| e.at),
                    who: "core".into(),
                    object: of.cloned(),
                    label: String::new(),
                    what: format!("older entries are in {}", self.dir.display()),
                    detail: Value::Null,
                },
            );
        }
        out.append(&mut recent);
        out
    }
    pub fn history(&self, v: &View, o: &Id, limit: usize) -> Vec<AuditEntry> {
        self.older(v, v.history(o, limit), limit, Some(o), u64::MAX)
    }
    pub fn activity(&self, v: &View, before: u64, limit: usize) -> Vec<AuditEntry> {
        self.older(v, v.activity(before, limit), limit, None, before)
    }

    /// Writes down what is in no file yet. `name` is the same when the same change is applied again.
    fn keep(&self, number: u64, gone: BTreeMap<String, Kept>) -> io::Result<()> {
        let mut days: BTreeMap<Date, Vec<(String, Kept)>> = BTreeMap::new();
        for (k, e) in gone {
            days.entry(day_of(&k)).or_default().push((k, e));
        }
        let mut held = self.held.lock().unwrap();
        for (day, entries) in days {
            self.hold(day, &mut held)?;
            let known = held.get_mut(&day).expect("just loaded");
            let missing: Vec<_> = entries.into_iter().filter(|e| !known.contains(&e.0)).collect();
            if missing.is_empty() {
                continue;
            }
            let read = |(k, (number, b)): &(String, Kept)| {
                let e: AuditEntry = wire::decode(b)?;
                Ok(Line::new(k, AuditEntry { number: *number, ..e }))
            };
            let lines = missing.iter().map(read).collect::<io::Result<Vec<_>>>()?;
            self.write(&format!("{day}.{number}"), lines.into_iter())?;
            known.extend(missing.into_iter().map(|e| e.0));
        }
        Ok(())
    }
}
fn sums(p: &Path) -> PathBuf {
    p.with_extension("jsonl.sha256")
}
/// Reads a file completely. An error when it is not what its checksum says.
fn keys_of(p: &Path) -> io::Result<Vec<String>> {
    #[derive(Deserialize)]
    struct Key {
        key: String,
    }
    let want = fs::read_to_string(sums(p))?;
    let mut f = BufReader::new(fs::File::open(p)?);
    let (mut sum, mut out, mut line) = (Sha256::new(), vec![], vec![]);
    while f.by_ref().read_until(b'\n', &mut line)? > 0 {
        sum.update(&line);
        out.push(serde_json::from_slice::<Key>(&line)?.key);
        line.clear();
    }
    let same = want.split_whitespace().next() == Some(&hex(&sum.finalize()));
    if same { Ok(out) } else { Err(io::Error::other("its checksum is wrong")) }
}
/// Days that have entries in the table, oldest first.
fn days(v: &dyn Snapshot) -> impl Iterator<Item = Date> + '_ {
    let mut after = String::new();
    std::iter::from_fn(move || {
        let (k, _) = v.scan(AUDIT, "", Some(&after), 1).pop()?;
        let d = day_of(&k);
        after = key_at(begin(d.checked_add(1.day()).ok()?));
        Some(d)
    })
}
/// Entries of one day, a few at a time: a day may be larger than the memory that we want to use.
fn entries(v: &dyn Snapshot, day: Date) -> impl Iterator<Item = (String, AuditEntry)> + '_ {
    let end = key_at(begin(day) + DAY_MS);
    let (mut after, mut part) = (key_at(begin(day)), Vec::new().into_iter());
    std::iter::from_fn(move || {
        if part.len() == 0 {
            part = v.scan(AUDIT, "", Some(&after), 1000).into_iter();
        }
        let (k, e) = part.next().filter(|(k, _)| *k < end)?;
        after.clone_from(&k);
        let a: AuditEntry =
            wire::decode(&e.value).unwrap_or_else(|x| panic!("the audit entry {k} cannot be read: {x}"));
        Some((k, AuditEntry { number: e.revision, ..a }))
    })
}

impl Keeper for Archive {
    fn before(&self, now: &dyn Snapshot, steps: &[Step]) -> Result<(), String> {
        let mut gone: BTreeMap<String, Kept> = BTreeMap::new();
        let mut fresh: BTreeMap<&str, (u64, &[u8])> = BTreeMap::new();
        let mut number = 0;
        for s in steps {
            for w in s.writes.iter().filter(|w| w.key().table == AUDIT) {
                let k = w.key().key.as_str();
                if let Write::Put(_, b) = w {
                    fresh.insert(k, (s.revision, b));
                    continue;
                }
                let e = match fresh.get(k) {
                    Some((r, b)) => Some((*r, (*b).into())),
                    None => now.get(AUDIT, k).map(|e| (e.revision, e.value)),
                };
                if let Some(e) = e {
                    number = s.revision;
                    gone.insert(k.into(), e);
                }
            }
        }
        if gone.is_empty() {
            return Ok(());
        }
        self.keep(number, gone)
            .map_err(|e| format!("audit entries cannot be written to {}: {e}", self.dir.display()))
    }
    fn replaced(&self, old: &dyn Snapshot, new: &dyn Snapshot) -> Result<(), String> {
        let first = new.scan(AUDIT, "", None, 1).pop().map(|e| e.0);
        let mut after = String::new();
        loop {
            let part = old.scan(AUDIT, "", Some(&after), 1000);
            let Some((last, _)) = part.last() else { return Ok(()) };
            after.clone_from(last);
            let part = part.into_iter().filter(|(k, _)| new.get(AUDIT, k).is_none());
            let gone: BTreeMap<_, _> = part.map(|(k, e)| (k, (e.revision, e.value))).collect();
            let number = gone.values().map(|e| e.0).max().unwrap_or(0);
            let text = |e| format!("audit entries cannot be written to {}: {e}", self.dir.display());
            self.keep(number, gone).map_err(text)?;
            // Entries go in their order, so nothing after the first one of the new state is missing there.
            if first.as_ref().is_some_and(|f| *f <= after) {
                return Ok(());
            }
        }
    }
}

/// One round of the leader: removes the oldest days from the table while there is too much in it. `has`
/// says whether every member has applied this revision. Returns how many entries went.
pub async fn trim(db: &Db, a: &Archive, has: impl Fn(u64) -> bool) -> Result<u64, WriteError> {
    // A member of the release before would remove entries without writing them to a file first.
    if db.view().format() < 2 {
        return Ok(0);
    }
    let now = db.world.now();
    let count = |v: &dyn Snapshot| {
        let (mut n, mut after) = (0, String::new());
        loop {
            let part = v.scan(AUDIT, "", Some(&after), 1000);
            let Some((k, _)) = part.last() else { return n };
            after.clone_from(k);
            n += part.len() as u64;
        }
    };
    let mut left = count(&*db.store().snapshot());
    let mut gone = 0;
    while let Some(day) = days(&*db.store().snapshot()).next() {
        let v = db.store().snapshot();
        let end = begin(day) + DAY_MS;
        let finished = !v.scan(AUDIT, "", Some(&key_at(end + LATE_MS)), 1).is_empty();
        let old = end + a.limits.table_days * DAY_MS <= now;
        if !finished || (!old && left <= a.limits.table_entries) {
            break;
        }
        // Nobody removes what this member itself could not write.
        if !a.files().is_ok_and(|f| f.iter().any(|f| f.0 == day)) {
            break;
        }
        let newest = entries(&*v, day).map(|e| e.1.number).max().unwrap_or(0);
        // A member that is away may miss these for good, but the table cannot wait for ever.
        if !has(newest) && left <= 2 * a.limits.table_entries {
            break;
        }
        let mut of_day = 0;
        loop {
            let v = db.store().snapshot();
            let part: Vec<_> = entries(&*v, day).take(PART).collect();
            if part.is_empty() {
                break;
            }
            let mut tx = db.tx("core");
            of_day += part.len() as u64;
            tx.forget_audit(&part);
            if part.len() < PART {
                let detail = [("day", day.to_string().into()), ("entries", (of_day as i64).into())];
                tx.audit(None, "older audit entries are only in files", Value::map(detail));
            }
            match db.commit(tx).await {
                Ok(_) => {}
                Err(WriteError::Conflict(_)) => continue,
                Err(e) => return Err(e),
            }
            // Other changes come first.
            crate::world::sleep_ms(20).await;
        }
        (left, gone) = (left.saturating_sub(of_day), gone + of_day);
    }
    Ok(gone)
}

/// Every member writes its files. Errors are told and tried again, because nothing is lost by waiting.
pub async fn keep_writing(store: Arc<dyn kermanich_store::Store>, a: Arc<Archive>) {
    loop {
        let (v, me) = (store.snapshot(), a.clone());
        let done = tokio::task::spawn_blocking(move || {
            me.export(&*v)?;
            me.clean(&*v, Timestamp::now().as_millisecond().max(0) as u64)
        });
        if let Ok(Err(e)) = done.await {
            eprintln!("core: ALERT the audit files: {e}");
        }
        tokio::time::sleep(Duration::from_secs(600)).await;
    }
}
