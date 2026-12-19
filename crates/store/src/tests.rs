use crate::disk::*;
use crate::log::{self, Log, Record, numbered};
use crate::*;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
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
/// The disk of the test machine must not decide.
fn roomy() -> Options {
    Options { free: Arc::new(|_| Some(0.5)), ..Options::default() }
}
fn small() -> Options {
    Options { snapshot_records: 150, file_bytes: 8_000, state_every: Duration::from_millis(50), ..roomy() }
}
fn put(t: &str, k: &str, v: &[u8]) -> Write {
    Write::Put(Key { table: t.into(), key: k.into() }, v.to_vec())
}
fn batch(writes: Vec<Write>) -> Batch {
    Batch { writes, ..Batch::default() }
}
const TABLES: [&str; 3] = ["a", "ab", "objects"];
fn all(s: &dyn Snapshot) -> Vec<(&'static str, String, Entry)> {
    TABLES.iter().flat_map(|t| s.scan(t, "", None, usize::MAX).into_iter().map(|(k, e)| (*t, k, e))).collect()
}

#[tokio::test]
async fn behaves_like_the_store_in_memory() {
    for seed in 0..4 {
        let dir = Dir::new("same");
        let mut r = fastrand::Rng::with_seed(seed);
        let (mem, mut disk) = (MemoryStore::default(), DiskStore::open(&dir, small()).unwrap());
        for step in 0..600 {
            let mut key = || Key { table: TABLES[r.usize(..3)].into(), key: format!("{:x}", r.u32(..40)) };
            let mut writes: BTreeMap<Key, Write> = BTreeMap::new();
            for n in 0..3 {
                let k = key();
                let w = if n == 2 {
                    Write::Delete(k.clone())
                } else {
                    Write::Put(k.clone(), vec![step as u8; n * 70])
                };
                writes.insert(k, w);
            }
            let k = key();
            let seen = mem.snapshot().get(TABLES.iter().find(|t| **t == k.table).unwrap(), &k.key);
            let condition = match seen {
                Some(e) if r.u8(..5) > 0 => Condition::Is(k, e.revision),
                _ => Condition::Absent(k),
            };
            let b =
                Batch { conditions: vec![condition], writes: writes.into_values().collect(), urgent: false };
            assert_eq!(mem.commit(b.clone()).await, disk.commit(b).await, "seed {seed} step {step}");
            if r.u32(..150) == 0 {
                drop(disk);
                disk = DiskStore::open(&dir, small()).unwrap();
            }
            let (m, d) = (mem.snapshot(), disk.snapshot());
            assert_eq!(m.revision(), d.revision());
            let (t, p, a) =
                (TABLES[r.usize(..3)], format!("{:x}", r.u32(..16)), format!("{:x}", r.u32(..40)));
            assert_eq!(m.scan(t, &p, None, 5), d.scan(t, &p, None, 5));
            assert_eq!(m.scan(t, "", Some(&a), 5), d.scan(t, "", Some(&a), 5));
        }
        assert_eq!(all(&*mem.snapshot()), all(&*disk.snapshot()));
        drop(disk);
        // Without the state file and with a damaged one the result is the same.
        std::fs::remove_file(dir.join("state.redb")).unwrap();
        let disk = DiskStore::open(&dir, small()).unwrap();
        assert_eq!(all(&*mem.snapshot()), all(&*disk.snapshot()));
        drop(disk);
        let mut bytes = std::fs::read(dir.join("state.redb")).unwrap();
        for _ in 0..200 {
            let i = r.usize(..bytes.len());
            bytes[i] ^= 1 << r.u8(..8);
        }
        std::fs::write(dir.join("state.redb"), bytes).unwrap();
        let disk = DiskStore::open(&dir, small()).unwrap();
        assert_eq!(all(&*mem.snapshot()), all(&*disk.snapshot()));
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
            let r = Record { number: n, group, term: 1, time: 1_700_000_000_000 + n, writes: writes.into() };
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
    std::fs::write(dir.join(log::name(1, "seg")), bytes).unwrap();
    let mut got = vec![];
    let r = Log::open(dir, known, |r| {
        got.push(r);
        Ok(())
    });
    r.map(|(_, last)| assert_eq!(last, got.len() as u64)).map_err(|e| e.to_string())?;
    Ok(got)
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
    let s = DiskStore::open(&dir, roomy()).unwrap();
    for i in 0..20 {
        s.commit(batch(vec![put("a", &i.to_string(), b"some value")])).await.unwrap();
    }
    assert!(matches!(DiskStore::open(&dir, roomy()), Err(OpenError::Busy(_))));
    drop(s);
    let file = numbered(&dir.join("log"), "seg").unwrap()[0].1.clone();
    let good = std::fs::read(&file).unwrap();
    let mut b = good.clone();
    b[good.len() / 2] ^= 4;
    std::fs::write(&file, &b).unwrap();
    for _ in 0..2 {
        let e = DiskStore::open(&dir, roomy()).err().unwrap().to_string();
        assert!(e.contains("damaged at byte") && e.contains("Restore the whole folder"), "{e}");
        let _ = std::fs::remove_file(dir.join("state.redb"));
    }
    assert_eq!(std::fs::read(&file).unwrap(), b, "a damaged log must stay as it is");
    std::fs::write(&file, &good).unwrap();
    assert_eq!(DiskStore::open(&dir, roomy()).unwrap().snapshot().revision(), 20);
    // A log that vanished is no empty store.
    std::fs::remove_file(&file).unwrap();
    assert!(DiskStore::open(&dir, roomy()).is_err());
}

#[tokio::test]
async fn a_failed_flush_stops_for_good() {
    let dir = Dir::new("fsync");
    let (s, fail) = DiskStore::start(&dir, roomy()).unwrap();
    let mut w = s.watch(0).unwrap();
    assert_eq!(s.commit(batch(vec![put("a", "1", b"x")])).await, Ok(1));
    fail.store(true, Ordering::SeqCst);
    assert!(matches!(s.commit(batch(vec![put("a", "2", b"x")])).await, Err(CommitError::Stopped(_))));
    fail.store(false, Ordering::SeqCst);
    assert!(matches!(s.commit(batch(vec![put("a", "3", b"x")])).await, Err(CommitError::Stopped(_))));
    assert!(s.stopped().unwrap().contains("flush"));
    assert!(s.snapshot().get("a", "1").is_some() && s.snapshot().get("a", "2").is_none());
    assert_eq!(w.recv().await.unwrap().revision, 1);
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
    let s = DiskStore::open(&dir, o).unwrap();
    s.commit(batch(vec![put("objects", "old", b"1")])).await.unwrap();
    let set = |n| {
        free.store(n, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(1100));
    };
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
    let s = DiskStore::open(&dir, o).unwrap();
    let (mut slow, mut quick) = (s.watch(0).unwrap(), s.watch(0).unwrap());
    for i in 1..=300u64 {
        s.commit(batch(vec![put("a", "k", &[0; 10])])).await.unwrap();
        assert_eq!(quick.recv().await.unwrap().revision, i);
    }
    let mut n = 0;
    while slow.recv().await.is_some() {
        n += 1;
    }
    assert!((90..=101).contains(&n), "{n}");
    assert_eq!(s.watch(10).err().unwrap(), TooOld { oldest: 200 });
    // The same by bytes.
    let mut slow = s.watch(300).unwrap();
    for _ in 0..20 {
        s.commit(batch(vec![put("a", "k", &[0; 10_000])])).await.unwrap();
        quick.recv().await.unwrap();
    }
    let mut n = 0;
    while slow.recv().await.is_some() {
        n += 1;
    }
    assert!(n < 10, "{n}");
    // A new start remembers what the log still has.
    drop((slow, quick, s));
    let s = DiskStore::open(&dir, roomy()).unwrap();
    assert_eq!(s.watch(5).unwrap().recv().await.unwrap().revision, 6);
}

#[tokio::test]
async fn snapshots_clean_up_and_keep_the_audit() {
    let dir = Dir::new("snap");
    let mut s = DiskStore::open(&dir, small()).unwrap();
    for i in 0..1500 {
        let k = i.to_string();
        s.commit(batch(vec![put("a", &(i % 50).to_string(), &[7; 60]), put("audit", &k, b"who")]))
            .await
            .unwrap();
        if i % 100 == 99 {
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    }
    drop(s);
    let snaps = numbered(&dir.join("snapshots"), "snap").unwrap();
    let files = numbered(&dir.join("log"), "seg").unwrap();
    assert_eq!(snaps.len(), 2, "{snaps:?}");
    assert!(files[0].0 > 1 && files[0].0 <= snaps[0].0 + 1, "{files:?} {snaps:?}");
    let exported: Vec<u64> = numbered(&dir.join("audit"), "audit")
        .unwrap()
        .iter()
        .flat_map(|(_, p)| log::read_file(p).unwrap())
        .map(|r| r.number)
        .collect();
    assert_eq!(exported, (1..files[0].0).collect::<Vec<_>>());
    // The newest snapshot is damaged: the older one and the log are enough.
    std::fs::remove_file(dir.join("state.redb")).unwrap();
    let mut b = std::fs::read(&snaps[1].1).unwrap();
    let mid = b.len() / 2;
    b[mid] ^= 1;
    std::fs::write(&snaps[1].1, b).unwrap();
    s = DiskStore::open(&dir, small()).unwrap();
    assert_eq!(s.snapshot().revision(), 1500);
    assert_eq!(s.snapshot().scan("audit", "", None, 9999).len(), 1500);
    drop(s);
    // Both are damaged and the beginning of the log is gone: that must not become a half-empty store.
    std::fs::remove_file(dir.join("state.redb")).unwrap();
    std::fs::write(&snaps[0].1, b"x").unwrap();
    let e = DiskStore::open(&dir, small()).err().unwrap();
    assert!(matches!(e, OpenError::Damaged { .. }), "{e}");
}

#[tokio::test]
async fn a_state_that_differs_is_found_and_built_again() {
    let dir = Dir::new("sums");
    let s = DiskStore::open(&dir, roomy()).unwrap();
    for i in 0..10 {
        s.commit(batch(vec![put("a", &i.to_string(), b"good")])).await.unwrap();
    }
    drop(s);
    crate::state::tamper(&dir.join("state.redb"));
    let o = Options { check_every: Duration::from_millis(100), ..roomy() };
    let s = DiskStore::open(&dir, o).unwrap();
    assert_eq!(&*s.snapshot().get("a", "3").unwrap().value, b"evil");
    let end = Instant::now() + Duration::from_secs(5);
    while s.stopped().is_none() && Instant::now() < end {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(s.stopped().unwrap().contains("`a` differs"), "{:?}", s.stopped());
    drop(s);
    let s = DiskStore::open(&dir, roomy()).unwrap();
    assert_eq!(&*s.snapshot().get("a", "3").unwrap().value, b"good");
}

/// Not a test of its own: `killed_at_random_moments` runs it as another process and kills it.
#[test]
#[ignore]
fn child_that_writes() {
    let Some(dir) = std::env::var_os("KERM_STORE_CHILD") else { return };
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let s = DiskStore::open(Path::new(&dir), small()).unwrap();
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
                    let r = s.commit(Batch { conditions: vec![c], writes, urgent: false }).await.unwrap();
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
        let s = DiskStore::open(&dir, small()).unwrap();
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
    }
    assert!(total > 100, "the children did nearly nothing: {total}");
    println!("{rounds} kills, {total} confirmed batches, none lost");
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
        let s = DiskStore::open(&dir, roomy()).unwrap();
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
        drop(s);
        let t = Instant::now();
        let s = DiskStore::open(&dir, roomy()).unwrap();
        println!("  opened again in {} ms at revision {}", t.elapsed().as_millis(), s.snapshot().revision());
        drop(s);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
