//! Many objects. Run with `--release -- --ignored --nocapture` to see times.
use super::*;

fn configs(to: &str, n: usize, changed: usize) -> Tree {
    let mut t = Tree::from([(
        format!("{to}/target.yaml"),
        format!("target: {TARGET}\ninstallation: e2e\nnamespace: /{to}\n").into(),
    )]);
    for part in 0..n.div_ceil(500) {
        let docs: Vec<String> = (part * 500..((part + 1) * 500).min(n))
            .map(|i| {
                let x = if i < changed { "b" } else { "a" };
                format!("kind: Config\nname: c{i}\nspec:\n  values: {{x: \"{x}\"}}\n")
            })
            .collect();
        t.insert(format!("{to}/c{part}.yaml"), docs.join("---\n").into());
    }
    t
}

/// Bytes that the program has taken from the allocator and not given back.
fn live() -> u64 {
    #[cfg(target_os = "macos")]
    // SAFETY: only fills the struct given. A null zone means all of them.
    unsafe {
        let mut s: libc::malloc_statistics_t = std::mem::zeroed();
        libc::malloc_zone_statistics(std::ptr::null_mut(), &mut s);
        s.size_in_use as u64
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: takes nothing and returns plain numbers.
    unsafe {
        let m = libc::mallinfo2();
        (m.uordblks + m.hblkhd) as u64
    }
}
/// Looks all the time, because what matters is the most that was needed at once.
struct Peak(Arc<AtomicU64>);
impl Peak {
    fn watch() -> Peak {
        let most = Arc::new(AtomicU64::new(0));
        let p = Peak(most.clone());
        std::thread::spawn(move || {
            while Arc::strong_count(&most) > 1 {
                most.fetch_max(live(), Relaxed);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        });
        p
    }
    fn take(&self) -> u64 {
        self.0.swap(live(), Relaxed)
    }
}
/// `N=50000 cargo test --release -p kermanich-control --lib -- --ignored bytes_for_each --nocapture`
#[test]
#[ignore]
fn bytes_for_each_object() {
    let n: usize = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(10_000);
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
    rt.block_on(async {
        let dir = std::env::temp_dir().join(format!("kermanich-bytes-{}", std::process::id()));
        let open = async || kermanich_store::DiskStore::open(&dir, Default::default()).await.unwrap();
        let store = open().await;
        let begin = live();
        let peak = Peak::watch();
        let say = |what: &str, since: std::time::Instant| {
            let each = |b: u64| b.saturating_sub(begin) / n as u64;
            let now = live();
            println!(
                "{what:28} {:8.1?}: {:6} bytes each, most {:6}",
                since.elapsed(),
                each(now),
                each(peak.take())
            );
        };
        let machine = |store: &kermanich_store::DiskStore| Machine {
            world: World::real(),
            disk: Some(Arc::new(store.clone())),
            ..Machine::new(1)
        };
        let settled = async |core: &Core| {
            while !core.settled().await {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        };
        let core = machine(&store).run();
        for changed in [0, n * 9 / 10] {
            let t = std::time::Instant::now();
            // One change has at most 48 MiB, which is room for a few ten thousand of these.
            for i in 0..n.div_ceil(10_000) {
                let (from, to) = (i * 10_000, format!("big{i}"));
                let files = configs(&to, (n - from).min(10_000), changed.saturating_sub(from).min(10_000));
                core.apply(&files, &to).await.unwrap();
            }
            say(&format!("{changed} changed, applied"), t);
            settled(&core).await;
            say("  settled", t);
            core.status().await;
            say("  after `status`", t);
        }
        let t = std::time::Instant::now();
        drop(core);
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        say("only the store", t);
        store.close().await;
        drop(store);
        say("nothing", t);
        let t = std::time::Instant::now();
        let store = open().await;
        say("opened again", t);
        let core = machine(&store).run();
        settled(&core).await;
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        say("  running", t);
        drop(core);
        store.close().await;
        std::fs::remove_dir_all(&dir).unwrap();
    });
}

/// Real time, because the question is how much work there is.
#[test]
#[ignore]
fn a_thousand_changes_among_ten_thousand() {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
    rt.block_on(async {
        let dir = std::env::temp_dir().join(format!("kermanich-scale-{}", std::process::id()));
        let disk: Arc<dyn Store> =
            Arc::new(kermanich_store::DiskStore::open(&dir, Default::default()).await.unwrap());
        let m = Machine { world: World::real(), disk: Some(disk), ..Machine::new(1) };
        let core = m.run();
        for (n, changed) in [(10_000, 0), (10_000, 1000)] {
            let t = std::time::Instant::now();
            core.apply(&configs("big", n, changed), "big").await.unwrap();
            let planned = t.elapsed();
            while !core.settled().await {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
            assert!(changed == 0 || t.elapsed().as_secs() < 60);
            println!("{n} objects, {changed} changed: applied {planned:?}, settled {:?}", t.elapsed());
        }
        drop(core);
        std::fs::remove_dir_all(&dir).unwrap();
    });
}
