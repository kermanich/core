//! Many objects. Run with `--release -- --ignored --nocapture` to see times.
use super::*;

fn configs(n: usize, changed: usize) -> Tree {
    let mut t = Tree::from([(
        "big/target.yaml".into(),
        format!("target: {TARGET}\ninstallation: e2e\nnamespace: /big\n").into(),
    )]);
    for part in 0..n.div_ceil(500) {
        let docs: Vec<String> = (part * 500..((part + 1) * 500).min(n))
            .map(|i| {
                let x = if i < changed { "b" } else { "a" };
                format!("kind: Config\nname: c{i}\nspec:\n  values: {{x: \"{x}\"}}\n")
            })
            .collect();
        t.insert(format!("big/c{part}.yaml"), docs.join("---\n").into());
    }
    t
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
            core.apply(&configs(n, changed), "big").await.unwrap();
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
