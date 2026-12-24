use crate::disk::*;
use crate::files::{Disk, Files, Handle, name};
use crate::log::{self, LogError, Writer};
use crate::record::{Content, Record, encode_alone};
use crate::state::State;
use crate::*;
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

struct Dir(PathBuf);
impl Dir {
    fn new(n: &str) -> Dir {
        static N: AtomicU64 = AtomicU64::new(0);
        let i = N.fetch_add(1, Ordering::SeqCst);
        let d = std::env::temp_dir().join(format!("kerm-store-{n}-{}-{i}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
impl std::ops::Deref for Dir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}
fn numbered(dir: &Path, ext: &str) -> Result<Vec<(u64, PathBuf)>, LogError> {
    crate::files::numbered(&Disk, dir, ext)
}
/// The disk of the test machine must not decide.
fn roomy() -> Options {
    Options { free: Arc::new(|_| Some(0.5)), ..Options::default() }
}
fn small() -> Options {
    Options {
        snapshot_records: 150,
        keep_records: 50,
        file_bytes: 8_000,
        state_every: Duration::from_millis(50),
        ..roomy()
    }
}
fn put(t: &str, k: &str, v: &[u8]) -> Write {
    Write::Put(Key { table: t.into(), key: k.into() }, v.to_vec())
}
fn batch(writes: Vec<Write>) -> Batch {
    Batch { writes, ..Batch::default() }
}
const TABLES: [&str; 3] = ["a", "ab", "objects"];

/// Programs that are started inherit every open file until they begin to run.
#[test]
fn a_lock_is_free_although_programs_are_started() {
    use crate::files::{Disk, Files};
    let dir = Dir::new("lock");
    std::fs::create_dir_all(&*dir).unwrap();
    let over = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while !over.load(std::sync::atomic::Ordering::SeqCst) {
                    std::process::Command::new("/usr/bin/true").status().unwrap();
                }
            });
        }
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut r = Ok(());
        while r.is_ok() && std::time::Instant::now() < end {
            r = Disk.lock(&dir.join("lock")).map(drop);
        }
        over.store(true, std::sync::atomic::Ordering::SeqCst);
        r.unwrap();
    });
}

#[tokio::test]
async fn behaves_like_the_store_in_memory() {
    for seed in 0..4 {
        let dir = Dir::new("same");
        let mut r = fastrand::Rng::with_seed(seed);
        let (mem, mut disk) = (MemoryStore::default(), DiskStore::open(&dir, small()).await.unwrap());
        // The disk also counts records that write nothing. This is the revision there for one here.
        let mut there: Vec<u64> = vec![disk.snapshot().revision()];
        let same = |there: &[u64], m: Vec<(String, Entry)>| -> Vec<(String, Entry)> {
            m.into_iter().map(|(k, e)| (k, Entry { revision: there[e.revision as usize], ..e })).collect()
        };
        let whole = |there: &[u64], m: &MemoryStore, d: &DiskStore| {
            for t in TABLES {
                let m = same(there, m.snapshot().scan(t, "", None, usize::MAX));
                assert_eq!(m, d.snapshot().scan(t, "", None, usize::MAX));
            }
        };
        for step in 0..600 {
            let mut key = || Key { table: TABLES[r.usize(..3)].into(), key: format!("{:x}", r.u32(..40)) };
            let mut writes: BTreeMap<Key, Write> = BTreeMap::new();
            for n in 0..3 {
                let k = key();
                let w = match n == 2 {
                    true => Write::Delete(k.clone()),
                    false => Write::Put(k.clone(), vec![step as u8; n * 70]),
                };
                writes.insert(k, w);
            }
            let k = key();
            let seen = mem.snapshot().get(TABLES.iter().find(|t| **t == k.table).unwrap(), &k.key);
            let (here, disks) = match seen {
                Some(e) if r.u8(..5) > 0 => {
                    (Condition::Is(k.clone(), e.revision), Condition::Is(k, there[e.revision as usize]))
                }
                _ => (Condition::Absent(k.clone()), Condition::Absent(k)),
            };
            let b = |c| Batch {
                conditions: vec![c],
                writes: writes.values().cloned().collect(),
                ..Batch::default()
            };
            let (m, d) = (mem.commit(b(here)).await, disk.commit(b(disks)).await);
            match (m, d) {
                (Ok(m), Ok(d)) => {
                    assert_eq!(m as usize, there.len());
                    assert!(d > *there.last().unwrap());
                    there.push(d);
                }
                (Err(CommitError::Conflict { key, found }), d) => {
                    let found = found.map(|f| there[f as usize]);
                    assert_eq!(d, Err(CommitError::Conflict { key, found }), "seed {seed} step {step}");
                }
                other => panic!("seed {seed} step {step}: {other:?}"),
            }
            if r.u32(..150) == 0 {
                disk.close().await;
                disk = DiskStore::open(&dir, small()).await.unwrap();
            }
            let (m, d) = (mem.snapshot(), disk.snapshot());
            let (t, p, a) =
                (TABLES[r.usize(..3)], format!("{:x}", r.u32(..16)), format!("{:x}", r.u32(..40)));
            assert_eq!(same(&there, m.scan(t, &p, None, 5)), d.scan(t, &p, None, 5));
            assert_eq!(same(&there, m.scan(t, "", Some(&a), 5)), d.scan(t, "", Some(&a), 5));
        }
        whole(&there, &mem, &disk);
        disk.close().await;
        // Without the state file and with a damaged one the result is the same.
        std::fs::remove_file(dir.join("state.redb")).unwrap();
        let disk = DiskStore::open(&dir, small()).await.unwrap();
        whole(&there, &mem, &disk);
        disk.close().await;
        let mut bytes = std::fs::read(dir.join("state.redb")).unwrap();
        for _ in 0..200 {
            let i = r.usize(..bytes.len());
            bytes[i] ^= 1 << r.u8(..8);
        }
        std::fs::write(dir.join("state.redb"), bytes).unwrap();
        let disk = DiskStore::open(&dir, small()).await.unwrap();
        whole(&there, &mem, &disk);
        disk.close().await;
    }
}

/// Groups of 1, 2, 3 and 2 records, as they would lie in one file.
fn little_log() -> (Vec<u8>, Vec<Record>, Vec<usize>) {
    let (mut bytes, mut records, mut ends, mut n) = (vec![], vec![], vec![0], 1);
    for size in [1, 2, 3, 2] {
        let group = n;
        for _ in 0..size {
            let writes = [
                put("a", &format!("k{n}"), &vec![n as u8; n as usize % 4 * 9]),
                Write::Delete(Key::new("b", "x")),
            ];
            let b = Batch { writes: writes.into(), ..Batch::default() };
            let content = Content::Batch(Arc::new(b));
            let r = Record { number: n, group, term: 1, time: 1_700_000_000_000 + n, content };
            r.encode(&mut bytes);
            records.push(r);
            ends.push(bytes.len());
            n += 1;
        }
    }
    (bytes, records, ends)
}
fn reopen(dir: &Path, bytes: &[u8], known: u64) -> Result<Vec<Record>, String> {
    for (_, p) in numbered(dir, "seg").unwrap() {
        std::fs::remove_file(p).unwrap();
    }
    std::fs::write(dir.join(name(1, "seg")), bytes).unwrap();
    let files: Arc<dyn Files> = Arc::new(Disk);
    let w = Writer::open(&files, dir, known, 0, None, 1 << 20).map_err(|e| e.to_string())?;
    Ok(w.records.read(1, u64::MAX).unwrap())
}

/// openraft 0.10.2 does not look whether what it gets begins where it asked.
#[test]
fn records_that_are_gone_are_an_error_and_no_gap() {
    let (bytes, records, _) = little_log();
    let dir = Dir::new("gone");
    std::fs::write(dir.join(name(1, "seg")), bytes).unwrap();
    let files: Arc<dyn Files> = Arc::new(Disk);
    let w = Writer::open(&files, &dir, 0, 0, None, 1 << 20).unwrap();
    w.records.purge((1, 3));
    assert!(w.records.read(3, 6).unwrap_err().to_string().contains("gone"));
    assert_eq!(w.records.read(4, 6).unwrap(), records[3..5]);
}

#[test]
fn log_cut_at_every_byte() {
    let (bytes, records, ends) = little_log();
    let dir = Dir::new("cut");
    for n in 0..=bytes.len() {
        let whole = ends.iter().filter(|e| **e <= n).count() - 1;
        assert_eq!(reopen(&dir, &bytes[..n], 0).unwrap(), records[..whole], "cut at {n}");
        // The state knows that six records were confirmed.
        let r = reopen(&dir, &bytes[..n], 6);
        assert_eq!(r.is_ok(), whole >= 6, "cut at {n}: {r:?}");
    }
}
#[test]
fn log_damaged_at_every_byte() {
    let (bytes, records, ends) = little_log();
    let dir = Dir::new("flip");
    for i in 0..bytes.len() {
        for mask in [0x01, 0x80, 0xff] {
            let mut b = bytes.clone();
            b[i] ^= mask;
            let hit = ends.iter().filter(|e| **e <= i).count() - 1;
            let r = reopen(&dir, &b, 0);
            if hit < 6 {
                let e = r.unwrap_err();
                assert!(e.contains(&format!("record {}", hit + 1)), "byte {i}: {e}");
            } else {
                // Only the last group may be an unfinished write.
                assert_eq!(r.unwrap(), records[..hit], "byte {i}");
                assert!(reopen(&dir, &b, 8).unwrap_err().contains("confirmed"));
            }
        }
    }
    // A hole of zeros in the last group, as a power cut leaves it when later pages reached the disk.
    let mut b = bytes.clone();
    b[ends[6]..ends[6] + 20].fill(0);
    assert_eq!(reopen(&dir, &b, 0).unwrap(), records[..6]);
}

#[tokio::test]
async fn damage_stops_the_start_with_an_explanation() {
    let dir = Dir::new("damage");
    let s = DiskStore::open(&dir, roomy()).await.unwrap();
    for i in 0..20 {
        s.commit(batch(vec![put("a", &i.to_string(), b"some value")])).await.unwrap();
    }
    assert!(matches!(DiskStore::open(&dir, roomy()).await, Err(OpenError::Busy(_))));
    s.close().await;
    let file = numbered(&dir.join("log"), "seg").unwrap()[0].1.clone();
    let good = std::fs::read(&file).unwrap();
    let mut b = good.clone();
    b[good.len() / 2] ^= 4;
    std::fs::write(&file, &b).unwrap();
    for _ in 0..2 {
        let e = DiskStore::open(&dir, roomy()).await.err().unwrap().to_string();
        assert!(e.contains("damaged at byte") && e.contains("restore the whole folder"), "{e}");
        let _ = std::fs::remove_file(dir.join("state.redb"));
    }
    assert_eq!(std::fs::read(&file).unwrap(), b, "a damaged log must stay as it is");
    std::fs::write(&file, &good).unwrap();
    let s = DiskStore::open(&dir, roomy()).await.unwrap();
    assert_eq!(s.snapshot().scan("a", "", None, 99).len(), 20);
    s.close().await;
    // A log that vanished is no empty store.
    std::fs::remove_file(&file).unwrap();
    assert!(DiskStore::open(&dir, roomy()).await.is_err());
}

/// The real disk, except that flushing a log file fails when told so.
struct Failing(Arc<AtomicBool>);
#[derive(Debug)]
struct FailingFile(Arc<dyn Handle>, Arc<AtomicBool>);
impl Handle for FailingFile {
    fn len(&self) -> io::Result<u64> {
        self.0.len()
    }
    fn read_at(&self, at: u64, out: &mut [u8]) -> io::Result<()> {
        self.0.read_at(at, out)
    }
    fn write_at(&self, at: u64, data: &[u8]) -> io::Result<()> {
        self.0.write_at(at, data)
    }
    fn set_len(&self, len: u64) -> io::Result<()> {
        self.0.set_len(len)
    }
    fn sync(&self) -> io::Result<()> {
        match self.1.load(Ordering::SeqCst) {
            true => Err(io::Error::other("the disk cannot flush")),
            false => self.0.sync(),
        }
    }
}
impl Failing {
    fn wrap(&self, p: &Path, h: Arc<dyn Handle>) -> Arc<dyn Handle> {
        match p.extension().is_some_and(|x| x == "seg") {
            true => Arc::new(FailingFile(h, self.0.clone())),
            false => h,
        }
    }
}
impl Files for Failing {
    fn make_dir(&self, p: &Path) -> io::Result<()> {
        Disk.make_dir(p)
    }
    fn list(&self, p: &Path) -> io::Result<Vec<PathBuf>> {
        Disk.list(p)
    }
    fn exists(&self, p: &Path) -> bool {
        Disk.exists(p)
    }
    fn open(&self, p: &Path) -> io::Result<Arc<dyn Handle>> {
        Disk.open(p).map(|h| self.wrap(p, h))
    }
    fn create(&self, p: &Path) -> io::Result<Arc<dyn Handle>> {
        Disk.create(p).map(|h| self.wrap(p, h))
    }
    fn rename(&self, a: &Path, b: &Path) -> io::Result<()> {
        Disk.rename(a, b)
    }
    fn remove(&self, p: &Path) -> io::Result<()> {
        Disk.remove(p)
    }
    fn sync_dir(&self, p: &Path) -> io::Result<()> {
        Disk.sync_dir(p)
    }
    fn lock(&self, p: &Path) -> io::Result<Box<dyn std::any::Any + Send + Sync>> {
        Disk.lock(p)
    }
    fn free(&self, p: &Path) -> Option<f64> {
        Disk.free(p)
    }
}
#[tokio::test]
async fn a_failed_flush_stops_for_good() {
    let dir = Dir::new("fsync");
    let fail = Arc::new(AtomicBool::new(false));
    let o = Options { files: Arc::new(Failing(fail.clone())), ..roomy() };
    let s = DiskStore::open(&dir, o).await.unwrap();
    let mut w = s.watch(s.snapshot().revision()).unwrap();
    let first = s.commit(batch(vec![put("a", "1", b"x")])).await.unwrap();
    fail.store(true, Ordering::SeqCst);
    assert!(matches!(s.commit(batch(vec![put("a", "2", b"x")])).await, Err(CommitError::Stopped(_))));
    fail.store(false, Ordering::SeqCst);
    assert!(matches!(s.commit(batch(vec![put("a", "3", b"x")])).await, Err(CommitError::Stopped(_))));
    assert!(s.stopped().unwrap().contains("flush"), "{:?}", s.stopped());
    assert!(s.snapshot().get("a", "1").is_some() && s.snapshot().get("a", "2").is_none());
    assert_eq!(w.recv().await.unwrap().revision, first);
    assert!(w.recv().await.is_none(), "watchers are told by closing");
}

#[tokio::test]
async fn a_full_disk_still_takes_deletes_and_status() {
    let dir = Dir::new("full");
    let free = Arc::new(AtomicU64::new(50));
    let f = free.clone();
    let o = Options {
        free: Arc::new(move |_| Some(f.load(Ordering::SeqCst) as f64 / 100.0)),
        ..Options::default()
    };
    let s = DiskStore::open(&dir, o).await.unwrap();
    s.commit(batch(vec![put("objects", "old", b"1")])).await.unwrap();
    let set = |n| {
        free.store(n, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(1100));
    };
    // A full disk gets room again, a batch that is too large never fits. So they are told apart.
    let huge = vec![0; crate::record::MAX_RECORD + 1];
    let large = s.commit(batch(vec![put("objects", "old", &huge)])).await;
    assert!(matches!(large, Err(CommitError::TooLarge(_))), "{large:?}");
    set(8);
    assert_eq!(s.commit(batch(vec![put("objects", "new", b"1")])).await, Err(CommitError::Full));
    assert!(s.commit(batch(vec![put("objects", "old", b"2")])).await.is_ok());
    set(3);
    assert_eq!(s.commit(batch(vec![put("objects", "old", b"3")])).await, Err(CommitError::Full));
    let urgent = Batch { urgent: true, ..batch(vec![put("objects", "old", b"3")]) };
    assert!(s.commit(urgent).await.is_ok());
    assert!(s.commit(batch(vec![Write::Delete(Key::new("objects", "old"))])).await.is_ok());
    assert!(s.snapshot().get("objects", "old").is_none());
    set(50);
    assert!(s.commit(batch(vec![put("objects", "new", b"1")])).await.is_ok());
}

#[tokio::test]
async fn slow_watchers_are_cut_off() {
    let dir = Dir::new("slow");
    let o = Options { history: 100, history_bytes: 50_000, ..roomy() };
    let s = DiskStore::open(&dir, o).await.unwrap();
    let first = s.snapshot().revision();
    let (mut slow, mut quick) = (s.watch(first).unwrap(), s.watch(first).unwrap());
    for _ in 1..=300u64 {
        let n = s.commit(batch(vec![put("a", "k", &[0; 10])])).await.unwrap();
        assert_eq!(quick.recv().await.unwrap().revision, n);
    }
    let mut n = 0;
    while slow.recv().await.is_some() {
        n += 1;
    }
    assert!((90..=101).contains(&n), "{n}");
    assert_eq!(s.watch(10).err().unwrap(), TooOld { oldest: first + 200 });
    // The same by bytes.
    let mut slow = s.watch(s.snapshot().revision()).unwrap();
    for i in 0..20 {
        let k = format!("{i}{}", "k".repeat(10_000));
        s.commit(batch(vec![put("a", &k, &[0; 10])])).await.unwrap();
        quick.recv().await.unwrap();
    }
    let mut n = 0;
    while slow.recv().await.is_some() {
        n += 1;
    }
    assert!(n < 10, "{n}");
    // After a new start everybody looks at everything again.
    drop((slow, quick));
    s.close().await;
    let s = DiskStore::open(&dir, roomy()).await.unwrap();
    assert!(s.watch(5).is_err());
    assert!(s.watch(s.snapshot().revision()).is_ok());
}

#[tokio::test]
async fn snapshots_clean_up_and_keep_the_audit() {
    let dir = Dir::new("snap");
    let mut s = DiskStore::open(&dir, small()).await.unwrap();
    for i in 0..1500 {
        let k = i.to_string();
        s.commit(batch(vec![put("a", &(i % 50).to_string(), &[7; 60]), put("audit", &k, b"who")]))
            .await
            .unwrap();
        if i % 100 == 99 {
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    }
    let entry = s.snapshot().scan("audit", "", None, 9999).into_iter().map(|(_, e)| e.revision);
    s.close().await;
    let snaps = numbered(&dir.join("snapshots"), "snap").unwrap();
    let files = numbered(&dir.join("log"), "seg").unwrap();
    assert_eq!(snaps.len(), 2, "{snaps:?}");
    assert!(files[0].0 > 1 && files[0].0 <= snaps[0].0 + 1, "{files:?} {snaps:?}");
    let mut exported: Vec<u64> = numbered(&dir.join("audit"), "audit")
        .unwrap()
        .iter()
        .flat_map(|(_, p)| log::read_file(&Disk, p).unwrap())
        .map(|r| r.number)
        .collect();
    // Everything that is no longer in the log, except the few records that were no batch.
    let mut want: Vec<u64> = entry.filter(|r| *r < files[0].0).collect();
    want.sort();
    // Closing may come between copying the entries and removing the file.
    exported.retain(|r| *r < files[0].0);
    assert_eq!(exported, want);
    // The newest snapshot is damaged: the older one and the log are enough.
    std::fs::remove_file(dir.join("state.redb")).unwrap();
    let mut b = std::fs::read(&snaps[1].1).unwrap();
    let mid = b.len() / 2;
    b[mid] ^= 1;
    std::fs::write(&snaps[1].1, b).unwrap();
    s = DiskStore::open(&dir, small()).await.unwrap();
    assert_eq!(s.snapshot().scan("audit", "", None, 9999).len(), 1500);
    s.close().await;
    // All are damaged and the beginning of the log is gone: that must not become a half-empty store.
    std::fs::remove_file(dir.join("state.redb")).unwrap();
    for (_, p) in numbered(&dir.join("snapshots"), "snap").unwrap() {
        std::fs::write(&p, b"x").unwrap();
    }
    let e = DiskStore::open(&dir, small()).await.err().unwrap();
    assert!(matches!(e, OpenError::Damaged { .. }), "{e}");
}

/// Nothing was written yet, so only the state and one snapshot say who the members are.
#[tokio::test]
async fn a_young_member_that_lost_both_copies_says_so() {
    let dir = Dir::new("young");
    DiskStore::open(&dir, small()).await.unwrap().close().await;
    let snaps = numbered(&dir.join("snapshots"), "snap").unwrap();
    assert_eq!(snaps.iter().map(|s| s.0).collect::<Vec<_>>(), [0]);
    // The power went before the state file was safe: it is whole, and nothing is in it.
    std::fs::remove_file(dir.join("state.redb")).unwrap();
    drop(crate::state::Redb::open(&Disk, &dir.join("state.redb"), 1 << 20).unwrap());
    DiskStore::open(&dir, small()).await.unwrap().close().await;
    // One of the two is enough.
    std::fs::remove_file(dir.join("state.redb")).unwrap();
    DiskStore::open(&dir, small()).await.unwrap().close().await;
    std::fs::write(&snaps[0].1, b"x").unwrap();
    DiskStore::open(&dir, small()).await.unwrap().close().await;
    std::fs::remove_file(dir.join("state.redb")).unwrap();
    for (_, p) in numbered(&dir.join("snapshots"), "snap").unwrap() {
        std::fs::write(&p, b"x").unwrap();
    }
    let e = DiskStore::open(&dir, small()).await.err().unwrap();
    assert!(matches!(e, OpenError::Damaged { .. }), "{e}");
    assert!(e.to_string().contains("remove this one, empty its folder and add it again"), "{e}");
}
#[tokio::test]
async fn a_state_that_differs_is_found_and_built_again() {
    let dir = Dir::new("sums");
    let s = DiskStore::open(&dir, roomy()).await.unwrap();
    for i in 0..10 {
        s.commit(batch(vec![put("a", &i.to_string(), b"good")])).await.unwrap();
    }
    s.close().await;
    let r = { crate::state::Redb::open(&Disk, &dir.join("state.redb"), 0).unwrap().revision() };
    crate::state::tamper(&dir.join("state.redb"), r);
    let o = Options { check_every: Duration::from_millis(100), ..roomy() };
    let s = DiskStore::open(&dir, o).await.unwrap();
    assert_eq!(&*s.snapshot().get("a", "3").unwrap().value, b"evil");
    let end = Instant::now() + Duration::from_secs(5);
    while s.stopped().is_none() && Instant::now() < end {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(s.stopped().unwrap().contains("`a` differs"), "{:?}", s.stopped());
    s.close().await;
    let s = DiskStore::open(&dir, roomy()).await.unwrap();
    assert_eq!(&*s.snapshot().get("a", "3").unwrap().value, b"good");
}

#[tokio::test]
async fn an_old_leader_writes_nothing() {
    let dir = Dir::new("term");
    let s = DiskStore::open(&dir, roomy()).await.unwrap();
    let term = s.leading().borrow().me.unwrap();
    let of = |term, v: &[u8]| Batch { term: Some(term), ..batch(vec![put("a", "x", v)]) };
    s.commit(of(term, b"first")).await.unwrap();
    s.close().await;
    // Every start is a new term.
    let s = DiskStore::open(&dir, roomy()).await.unwrap();
    let new = s.leading().borrow().me.unwrap();
    assert!(new > term);
    assert_eq!(s.commit(of(term, b"late")).await, Err(CommitError::OldTerm));
    assert_eq!(&*s.snapshot().get("a", "x").unwrap().value, b"first");
    s.commit(of(new, b"second")).await.unwrap();
}

#[tokio::test]
async fn leaves_out_one_record() {
    let dir = Dir::new("skip");
    // The state file stays behind, so the record is applied once more at the next start.
    let o = || Options { state_every: Duration::from_secs(3600), ..roomy() };
    let s = DiskStore::open(&dir, o()).await.unwrap();
    s.commit(batch(vec![put("a", "x", b"good")])).await.unwrap();
    let bad = s.commit(batch(vec![put("a", "x", b"bad")])).await.unwrap();
    assert!(skip(&dir, &o(), bad).is_err(), "not while it runs");
    std::mem::forget(s.snapshot());
    s.close().await;
    skip(&dir, &o(), bad).unwrap();
    skip(&dir, &o(), bad).unwrap();
    std::fs::remove_file(dir.join("state.redb")).unwrap();
    let s = DiskStore::open(&dir, o()).await.unwrap();
    assert_eq!(&*s.snapshot().get("a", "x").unwrap().value, b"good");
    s.commit(batch(vec![put("a", "y", b"on")])).await.unwrap();
}

#[tokio::test]
async fn one_goes_on_alone_under_another_history() {
    let dir = Dir::new("recover");
    let s = DiskStore::open(&dir, small()).await.unwrap();
    for i in 0..400 {
        s.commit(batch(vec![put("a", &i.to_string(), b"v")])).await.unwrap();
    }
    let (id, history, last) = (s.id(), s.history(), s.snapshot().revision());
    assert!(recover(&dir, &small()).is_err(), "not while it runs");
    s.close().await;
    let r = recover(&dir, &small()).unwrap();
    assert!(r.last >= last && r.gone.is_empty() && r.time > 0, "{r:?}");
    let all = content(&dir, &small(), |s| (s.scan("a", "", None, usize::MAX).len(), s.get("a", "7")));
    let (many, one) = all.unwrap();
    assert!(many == 400 && &*one.unwrap().value == b"v", "read without starting it");
    let s = DiskStore::open(&dir, small()).await.unwrap();
    assert!(s.id() != id && s.history() != history);
    assert_eq!(s.snapshot().scan("a", "", None, usize::MAX).len(), 400);
    s.commit(batch(vec![put("a", "new", b"v")])).await.unwrap();
    s.content().unwrap();
    s.close().await;
    let empty = Dir::new("recover-nothing");
    assert!(recover(&empty, &small()).is_err());
}

#[tokio::test]
async fn a_snapshot_becomes_another_store() {
    let dir = Dir::new("refill-from");
    let s = DiskStore::open(&dir, small()).await.unwrap();
    for i in 0..400 {
        s.commit(batch(vec![put("a", &i.to_string(), b"v")])).await.unwrap();
    }
    let (path, revision) = s.save().await.unwrap();
    assert_eq!(revision, s.snapshot().revision());
    let (new, test) = (Dir::new("refill-to"), Dir::new("refill-prove"));
    assert!(prove(&path, &test).unwrap().1 >= 400);
    assert_eq!(refill(&new, &small(), &path).unwrap(), revision);
    assert!(refill(&new, &small(), &path).is_err(), "never over a store");
    let n = DiskStore::open(&new, small()).await.unwrap();
    assert!(n.id() != s.id() && n.history() != s.history());
    assert_eq!(n.snapshot().scan("a", "", None, usize::MAX).len(), 400);
    assert!(n.snapshot().revision() >= revision);
    for i in 0..400 {
        n.commit(batch(vec![put("a", &format!("n{i}"), b"v")])).await.unwrap();
    }
    n.content().unwrap();
    n.close().await;
    let n = DiskStore::open(&new, small()).await.unwrap();
    assert_eq!(n.snapshot().scan("a", "", None, usize::MAX).len(), 800);
    // Any damage is found before it is needed.
    let mut b = std::fs::read(&path).unwrap();
    let at = b.len() / 2;
    b[at] ^= 1;
    let bad = test.join("bad.snap");
    std::fs::write(&bad, b).unwrap();
    assert!(prove(&bad, &Dir::new("refill-bad")).is_err());
}

/// A member took over the state of another one and ended before it gave up its own log, and then the snapshot of that
/// state cannot be read. An older one is still there. It does not reach the state, so a new one has to be made.
#[tokio::test]
async fn an_older_snapshot_is_not_taken_for_one_of_the_state() {
    let dir = Dir::new("older-snapshot");
    let o = || Options { snapshot_records: 1 << 40, ..small() };
    let s = DiskStore::open(&dir, o()).await.unwrap();
    for i in 0..100 {
        s.commit(batch(vec![put("a", &i.to_string(), b"v")])).await.unwrap();
    }
    let revision = s.snapshot().revision();
    s.close().await;
    let snapshots = || numbered(&dir.join("snapshots"), "snap").unwrap();
    assert_eq!(snapshots().iter().map(|x| x.0).collect::<Vec<_>>(), [0]);
    for (_, path) in numbered(&dir.join("log"), "seg").unwrap() {
        std::fs::remove_file(path).unwrap();
    }
    let files: Arc<dyn Files> = Arc::new(Disk);
    let mut m = crate::member::MemberFile::load(&files, &dir).unwrap().unwrap();
    m.save(crate::member::Member { installed: revision, ..m.now.clone() }).unwrap();
    for n in 0..2 {
        let s = DiskStore::open(&dir, o()).await.unwrap();
        assert!(snapshots().last().unwrap().0 >= revision, "{:?}", snapshots());
        assert_eq!(s.snapshot().scan("a", "", None, usize::MAX).len(), 100 + n);
        s.commit(batch(vec![put("a", &format!("new{n}"), b"v")])).await.unwrap();
        s.content().unwrap();
        s.close().await;
    }
}

/// Backups save by themselves, so the store never has many records that are in no snapshot.
#[tokio::test]
async fn saving_for_a_backup_shortens_the_log() {
    let dir = Dir::new("often");
    let o = || Options { snapshot_records: 1 << 40, keep_records: 5, file_bytes: 500, ..small() };
    let s = DiskStore::open(&dir, o()).await.unwrap();
    let first = || numbered(&dir.join("log"), "seg").unwrap()[0].0;
    let (mut last, end) = (0, Instant::now() + Duration::from_secs(60));
    while first() < 100 {
        assert!(Instant::now() < end, "the log still begins with {}", first());
        for i in 0..20 {
            last = s.commit(batch(vec![put("a", &i.to_string(), &[7; 100])])).await.unwrap();
        }
        s.save().await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    s.close().await;
    // Such a short log is enough to go on alone.
    let from = first();
    assert!(from > last.saturating_sub(100), "{from} {last}");
    let r = recover(&dir, &o()).unwrap();
    assert!(r.last >= last && r.time > 0, "{r:?}");
    let s = DiskStore::open(&dir, o()).await.unwrap();
    assert_eq!(s.snapshot().scan("a", "", None, usize::MAX).len(), 20);
}

/// Like a disk that others have filled: what is there can be read, and deletes still go through.
#[tokio::test]
async fn a_snapshot_that_cannot_be_written_stops_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Dir::new("nosnap");
    let s = DiskStore::open(&dir, small()).await.unwrap();
    let folder = dir.join("snapshots");
    let allow = |mode| std::fs::set_permissions(&folder, PermissionsExt::from_mode(mode)).unwrap();
    allow(0o500);
    for i in 0..600 {
        s.commit(batch(vec![put("a", &(i % 9).to_string(), &[7; 60])])).await.unwrap();
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(s.save().await.is_err());
    s.commit(Batch {
        writes: vec![Write::Delete(Key { table: "a".into(), key: "1".into() })],
        ..Batch::default()
    })
    .await
    .unwrap();
    assert_eq!(s.stopped(), None);
    allow(0o700);
    assert!(s.save().await.unwrap().0.exists());
    s.commit(batch(vec![put("a", "x", b"on")])).await.unwrap();
}

/// The log loses its beginning only when a snapshot is complete. A store that is killed every 0.2 seconds hardly gets
/// there while its state grows. With files of 8 KB it then had more than the 1024 that a test may open. The real ones
/// have 64 MiB, and the core may open 65536.
fn often_killed() -> Options {
    Options { file_bytes: 200_000, ..small() }
}
/// Not a test of its own: `killed_at_random_moments` runs it as another process and kills it.
#[test]
#[ignore]
fn child_that_writes() {
    let Some(dir) = std::env::var_os("KERM_STORE_CHILD") else { return };
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let s = DiskStore::open(Path::new(&dir), often_killed()).await.unwrap();
        println!("\nopen {}", s.snapshot().revision());
        for task in 0..8 {
            let s = s.clone();
            tokio::spawn(async move {
                let k = format!("t{task}");
                loop {
                    let old = s.snapshot().get("a", &k);
                    let n =
                        old.as_ref().map_or(0, |e| u64::from_le_bytes(e.value[..8].try_into().unwrap())) + 1;
                    let key = Key::new("a", &k);
                    let c =
                        old.map_or(Condition::Absent(key), |e| Condition::Is(Key::new("a", &k), e.revision));
                    // Two keys that must always be equal, and one that stays for ever.
                    let v = n.to_le_bytes().repeat(1 + n as usize % 40);
                    let writes =
                        vec![put("a", &k, &v), put("ab", &k, &v), put("objects", &format!("{k}-{n}"), b"")];
                    let r =
                        s.commit(Batch { conditions: vec![c], writes, ..Batch::default() }).await.unwrap();
                    println!("ok {task} {n} {r}");
                }
            });
        }
        std::future::pending::<()>().await
    });
}

#[test]
fn killed_at_random_moments() {
    let dir = Dir::new("kill");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let rounds = std::env::var("KERM_STORE_KILLS").map_or(40, |v| v.parse().unwrap());
    let (mut confirmed, mut last, mut total) = ([0u64; 8], 0, 0);
    for round in 0..rounds {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::child_that_writes", "--ignored", "--nocapture"])
            .env("KERM_STORE_CHILD", &*dir)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let reader =
            std::thread::spawn(move || BufReader::new(out).lines().map_while(Result::ok).collect::<Vec<_>>());
        std::thread::sleep(Duration::from_millis(fastrand::u64(20..400)));
        child.kill().unwrap();
        child.wait().unwrap();
        for l in reader.join().unwrap() {
            let w: Vec<&str> = l.split(' ').collect();
            if let ["ok", t, n, r] = w[..]
                && let (Ok(t), Ok(n), Ok(r)) = (t.parse::<usize>(), n.parse::<u64>(), r.parse::<u64>())
            {
                (confirmed[t], last, total) = (confirmed[t].max(n), last.max(r), total + 1);
            }
        }
        if round % 5 == 4 {
            let _ = std::fs::remove_file(dir.join("state.redb"));
        }
        let s = rt.block_on(DiskStore::open(&dir, often_killed())).unwrap();
        let v = s.snapshot();
        assert!(v.revision() >= last);
        for (t, want) in confirmed.iter().enumerate() {
            let k = format!("t{t}");
            let (a, b) = (v.get("a", &k), v.get("ab", &k));
            assert_eq!(a, b);
            let n = a.map_or(0, |e| u64::from_le_bytes(e.value[..8].try_into().unwrap()));
            assert!(n >= *want, "round {round}: task {t} lost {n}..{want}");
            assert_eq!(v.scan("objects", &format!("{k}-"), None, usize::MAX).len() as u64, n);
        }
        rt.block_on(s.close());
    }
    assert!(total > 100, "the children did nearly nothing: {total}");
    println!("{rounds} kills, {total} confirmed batches, none lost");
}

/// While the same things are written again and again, the store has the same few files open.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_store_that_writes_has_few_files_open() {
    let dir = Dir::new("few-files");
    let s = DiskStore::open(&dir, small()).await.unwrap();
    let open = || {
        let all = std::fs::read_dir("/proc/self/fd").unwrap().flatten();
        all.filter(|f| std::fs::read_link(f.path()).is_ok_and(|to| to.starts_with(&*dir))).count()
    };
    let mut most = 0;
    for n in 0..20_000 {
        s.commit(batch(vec![put("a", &(n % 100).to_string(), &[7; 50])])).await.unwrap();
        if n % 100 == 0 {
            most = most.max(open());
        }
    }
    // The log alone was written in more than 200 files.
    assert!(most < 60, "{most} files are open");
    s.close().await;
}
/// Not a test of its own: `without_a_file_to_write_the_store_stops_and_loses_nothing` runs it with few files.
#[test]
#[ignore]
fn child_that_runs_out() {
    let Some(dir) = std::env::var_os("KERM_STORE_CHILD") else { return };
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        println!();
        // Without snapshots the log takes one file after the other.
        let o = Options { snapshot_records: 1 << 40, snapshot_bytes: 1 << 40, ..small() };
        let s = match DiskStore::open(Path::new(&dir), o).await {
            Ok(s) => s,
            Err(e) => return println!("closed {e}"),
        };
        for n in s.snapshot().scan("a", "", None, usize::MAX).len().. {
            if let Err(e) = s.commit(batch(vec![put("a", &format!("{n:08}"), &[7; 200])])).await {
                assert!(s.commit(batch(vec![put("a", "later", b"")])).await.is_err());
                assert!(s.stopped().is_some(), "the core has to see it and end");
                return println!("stopped {e}");
            }
            println!("ok {n}");
        }
    });
}
#[cfg(target_os = "linux")]
#[test]
fn without_a_file_to_write_the_store_stops_and_loses_nothing() {
    let dir = Dir::new("no-files");
    let mut sure = 0;
    for (limit, end) in [(60, "stopped"), (60, "closed"), (100, "stopped")] {
        let run = format!(
            "ulimit -n {limit}; exec \"$0\" --exact tests::child_that_runs_out --ignored --nocapture"
        );
        let out = std::process::Command::new("sh")
            .args(["-c", &run])
            .arg(std::env::current_exe().unwrap())
            .env("KERM_STORE_CHILD", &*dir)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let said =
            text.lines().find(|l| l.starts_with(end)).unwrap_or_else(|| panic!("limit {limit}: {text}"));
        assert!(said.contains("Too many open files"), "{said}");
        sure += text.lines().filter(|l| l.starts_with("ok ")).count();
    }
    assert!(sure > 1000, "{sure}");
    // With enough files it is all there, and it goes on.
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let s = DiskStore::open(&dir, small()).await.unwrap();
        assert_eq!(s.snapshot().scan("a", "", None, usize::MAX).len(), sure);
        s.content().unwrap();
        s.commit(batch(vec![put("a", "more", b"")])).await.unwrap();
        s.close().await;
    });
}

/// Everything in a folder, to see that nothing was touched.
fn all_files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut all = BTreeMap::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        match p.is_dir() {
            true => all.extend(all_files(&p)),
            false => _ = all.insert(p.clone(), std::fs::read(p).unwrap()),
        }
    }
    all
}
#[tokio::test]
async fn a_newer_format_stops_a_program_that_cannot_read_it() {
    use kermanich_proto::version::{FORMAT, Program};
    let dir = Dir::new("format");
    let s = DiskStore::open(&dir, small()).await.unwrap();
    s.commit(batch(vec![put("a", "x", b"1")])).await.unwrap();
    let member = dir.join("member");
    assert_eq!((s.format(), &std::fs::read(&member).unwrap()[..8]), (1, &b"KERMMEM1"[..]));
    // Nobody can read a format that does not exist yet, this program neither.
    assert!(s.raise_format(FORMAT + 1).await.is_err());
    assert_eq!(s.raise_format(FORMAT).await.unwrap(), FORMAT);
    assert_eq!(s.raise_format(1).await.unwrap(), FORMAT, "it never goes down");
    s.commit(batch(vec![put("a", "x", b"2")])).await.unwrap();
    assert_eq!(&std::fs::read(&member).unwrap()[..8], b"KERMMEM2");
    s.close().await;
    let s = DiskStore::open(&dir, small()).await.unwrap();
    assert_eq!(s.format(), FORMAT);
    // A machine with an old program cannot join any more.
    let place = Place {
        name: "old".into(),
        address: "127.0.0.1:1".into(),
        key: kermanich_proto::tls::PublicKey([1; 32]),
    };
    let no = s.add_member(7, place, &Program::default()).await.unwrap_err();
    assert!(no.to_string().contains(&format!("format {FORMAT}")), "{no}");
    s.close().await;

    // The same folder, as if a later release had allowed the next format.
    let files: Arc<dyn Files> = Arc::new(Disk);
    let mut f = crate::member::MemberFile::load(&files, &dir).unwrap().unwrap();
    let mut new = f.now.clone();
    new.format = FORMAT + 1;
    f.save(new).unwrap();
    let before = all_files(&dir);
    match DiskStore::open(&dir, small()).await.map(drop) {
        Err(OpenError::Newer { format, .. }) => assert_eq!(format, FORMAT + 1),
        r => panic!("{r:?}"),
    }
    assert!(all_files(&dir) == before, "it has changed something");
}

/// Redb writes once more when its last user lets go. By then the file may belong to somebody else.
#[tokio::test]
async fn closing_lets_go_of_the_file() {
    let dir = Dir::new("close");
    let s = DiskStore::open(&dir, small()).await.unwrap();
    for i in 0..300 {
        s.commit(batch(vec![put("a", &i.to_string(), &[7; 500])])).await.unwrap();
    }
    let (other, view) = (s.clone(), s.snapshot());
    s.close().await;
    let b = DiskStore::open(&dir, small()).await.unwrap();
    for i in 0..300 {
        b.commit(batch(vec![put("ab", &i.to_string(), &[8; 900])])).await.unwrap();
    }
    b.close().await;
    let file = dir.join("state.redb");
    let before = std::fs::read(&file).unwrap();
    drop((s, other, view));
    assert!(std::fs::read(&file).unwrap() == before, "an old user has written into the file of a new one");
}

/// Looks for damage on which redb panics instead of giving an error. Such a file goes to the test of the core.
#[tokio::test]
#[ignore = "a search, for a new version of redb"]
async fn files_that_redb_panics_on() {
    let dir = Dir::new("panics");
    let s = DiskStore::open(&dir, small()).await.unwrap();
    for i in 0..300 {
        s.commit(batch(vec![put("a", &i.to_string(), &[7; 500])])).await.unwrap();
    }
    s.close().await;
    let good = std::fs::read(dir.join("state.redb")).unwrap();
    let path = dir.join("bad.redb");
    let mut found = vec![];
    let mut look = |what: String, b: &[u8]| {
        std::fs::write(&path, b).unwrap();
        if crate::state::Redb::open(&Disk, &path, 1 << 20).err().as_deref() == Some("it cannot be read") {
            found.push(what);
        }
    };
    for n in [512, 4096, good.len() / 2, good.len() - 4096, good.len() - 1] {
        look(format!("cut to {n} of {}", good.len()), &good[..n]);
    }
    look("one page more".into(), &[&good[..], &[0; 4096]].concat());
    for at in (0..400).chain((4096..4700).step_by(7)).chain((400..good.len()).step_by(997)) {
        for mask in [1, 0x80, 0xff] {
            let mut b = good.clone();
            b[at] ^= mask;
            look(format!("byte {at} ^ {mask}"), &b);
        }
    }
    eprintln!("{} of them, such as {:?}", found.len(), &found[..found.len().min(60)]);
}

/// Redb 5.0.1 asks for the length of the file twice and panics if it is another one (page_manager.rs:973).
/// A program that reads a file in use by another one gets there within seconds.
#[test]
fn a_panic_in_redb_is_a_reason_and_no_end() {
    #[derive(Debug)]
    struct Odd(Arc<dyn Handle>, AtomicU64);
    impl Handle for Odd {
        fn len(&self) -> io::Result<u64> {
            let more = if self.1.fetch_sub(1, Ordering::SeqCst) == 1 { 4096 } else { 0 };
            self.0.len().map(|n| n + more)
        }
        fn read_at(&self, at: u64, out: &mut [u8]) -> io::Result<()> {
            self.0.read_at(at, out)
        }
        fn write_at(&self, at: u64, data: &[u8]) -> io::Result<()> {
            self.0.write_at(at, data)
        }
        fn set_len(&self, len: u64) -> io::Result<()> {
            self.0.set_len(len)
        }
        fn sync(&self) -> io::Result<()> {
            self.0.sync()
        }
    }
    let dir = Dir::new("odd");
    let path = dir.join("state.redb");
    let mut said = vec![];
    for n in 1..8 {
        let _ = std::fs::remove_file(&path);
        drop(crate::state::Redb::open(&Disk, &path, 1 << 20).unwrap());
        let file: Arc<dyn Handle> = Arc::new(Odd(Disk.open(&path).unwrap(), AtomicU64::new(n)));
        assert!(!catches());
        said.push(crate::state::Redb::open_backend(file, 1 << 20).err());
        assert!(!catches(), "the end of a panic in another place must end the program again");
    }
    assert!(said.contains(&Some("it cannot be read".into())), "nothing panicked: {said:?}");
}

/// `cargo test --release -p kermanich-store -- --ignored --nocapture speed`, with
/// `KERM_STORE_DIR` for a folder on the disk to measure.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn speed() {
    let base = std::env::var_os("KERM_STORE_DIR").map_or_else(std::env::temp_dir, PathBuf::from);
    for (callers, size) in [(1, 1000), (50, 1000), (200, 1000), (50, 4000)] {
        let dir = base.join(format!("kerm-speed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let s = DiskStore::open(&dir, roomy()).await.unwrap();
        let (start, n) = (Instant::now(), Arc::new(AtomicU64::new(0)));
        let slowest = Arc::new(AtomicU64::new(0));
        let tasks: Vec<_> = (0..callers)
            .map(|c| {
                let (s, n, slowest) = (s.clone(), n.clone(), slowest.clone());
                tokio::spawn(async move {
                    let mut i = 0;
                    while start.elapsed() < Duration::from_secs(8) {
                        let t = Instant::now();
                        s.commit(batch(vec![put("objects", &format!("{c}-{}", i % 500), &vec![7; size])]))
                            .await
                            .unwrap();
                        slowest.fetch_max(t.elapsed().as_micros() as u64, Ordering::Relaxed);
                        i += 1;
                    }
                    n.fetch_add(i, Ordering::Relaxed);
                })
            })
            .collect();
        for t in tasks {
            t.await.unwrap();
        }
        let n = n.load(Ordering::Relaxed);
        let per = n as f64 / start.elapsed().as_secs_f64();
        let slow = slowest.load(Ordering::Relaxed) as f64 / 1000.0;
        println!(
            "{callers} callers, {size} bytes: {per:.0} confirmed batches a second, slowest {slow:.1} ms"
        );
        s.close().await;
        let t = Instant::now();
        let s = DiskStore::open(&dir, roomy()).await.unwrap();
        println!("  opened again in {} ms at revision {}", t.elapsed().as_millis(), s.snapshot().revision());
        s.close().await;
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// A store of build 1: one machine, records without conditions, and no file that says who it is.
#[tokio::test]
async fn a_store_of_build_1_goes_on() {
    let dir = Dir::new("old");
    std::fs::create_dir_all(dir.join("log")).unwrap();
    let mut b = vec![];
    for n in 1..=30u64 {
        encode_alone(n, n, &[put("a", &(n % 7).to_string(), &[n as u8])], &mut b);
    }
    std::fs::write(dir.join("log").join(name(1, "seg")), b).unwrap();
    for round in 0..3 {
        let s = DiskStore::open(&dir, roomy()).await.unwrap();
        let v = s.snapshot();
        assert_eq!(v.get("a", "2").unwrap(), Entry { revision: 30, value: [30u8].as_slice().into() });
        assert_eq!(v.scan("a", "", None, 99).len(), 7);
        let w = put("b", &round.to_string(), b"new");
        assert!(s.commit(batch(vec![w])).await.unwrap() > 30);
        s.close().await;
    }
    // Without the member file it is not taken for an old store again.
    std::fs::remove_file(dir.join("member")).unwrap();
    let e = DiskStore::open(&dir, roomy()).await.err().unwrap().to_string();
    assert!(e.contains("which member this is"), "{e}");
}
