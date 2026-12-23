//! Cores of the release before and of this one, on the same files and in the same cluster.
//!
//! `files_of_release_1` runs always, on files that the old program has written. The others need that program:
//! `KERM_OLD=<folder> cargo test -p kermanich-core --test upgrade -- --ignored`, see `compat/README.md`.
mod cores;
use cores::*;
use kermanich_proto::{
    cluster::{ClusterReply, ClusterRequest},
    version::{FORMAT, Program},
};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};
use tokio::time::sleep;

fn old() -> PathBuf {
    let p = PathBuf::from(std::env::var_os("KERM_OLD").expect("KERM_OLD=<folder>")).join("kermanich-core");
    assert!(p.is_file(), "{} is missing", p.display());
    p
}
fn tar(args: &[&str], folder: &Path) {
    assert!(Command::new("tar").args(args).current_dir(folder).status().unwrap().success());
}
fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../compat/release-1")
}
/// Everything in the folder of the store, by name.
fn files(c: &Core) -> BTreeMap<PathBuf, Vec<u8>> {
    let (mut all, mut open) = (BTreeMap::new(), vec![c.dir.join("data")]);
    while let Some(d) = open.pop() {
        for e in fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() { open.push(p) } else { drop(all.insert(p.clone(), fs::read(p).unwrap())) }
        }
    }
    all
}
async fn format(c: &Core) -> Option<u32> {
    match c.cluster(ClusterRequest::Format).await {
        Ok(ClusterReply::Format { now, .. }) => Some(now),
        _ => None,
    }
}
async fn contents(all: &[Core]) -> Vec<(u64, String)> {
    let mut found = vec![];
    for c in all {
        if let Ok(ClusterReply::Content { revision, hash, .. }) = c.cluster(ClusterRequest::Content).await {
            found.push((revision, hash));
        }
    }
    found
}
async fn same(all: &[Core]) {
    until("the same content everywhere", 40, async || {
        let f = contents(all).await;
        f.len() == all.len() && f.windows(2).all(|w| w[0] == w[1])
    })
    .await;
}
async fn whole(all: &[Core]) {
    until("all members are up to date", 40, async || {
        for c in all {
            let m = c.members().await;
            let newest = m.iter().filter_map(|m| m.applied).map(|a| a.0).max().unwrap_or_default();
            let fit = |a: (u64, u64)| a.1 < 2000 && a.0 + 100 >= newest;
            if m.len() != all.len() || !m.iter().all(|m| m.votes && m.applied.is_some_and(fit)) {
                return false;
            }
        }
        true
    })
    .await;
}

/// Three members: one ended in order, one was killed, and the third had got a snapshot.
#[tokio::test(flavor = "multi_thread")]
async fn files_of_release_1() {
    let mut all: Vec<Core> = (1..=3).map(|i| Core::new("kfx", i)).collect();
    for (i, c) in all.iter().enumerate() {
        let from = fixtures().join(format!("member-{}.tar.gz", i + 1));
        tar(&["-xzf", from.to_str().unwrap()], &c.dir);
        // Their addresses are part of the store.
        assert!(c.dir.join("data/member").is_file());
    }
    let expected = fs::read_to_string(fixtures().join("expected")).unwrap();
    let [last, hash] = expected.split_whitespace().collect::<Vec<_>>()[..] else { panic!("{expected}") };
    all.iter_mut().for_each(Core::start);
    // Their ports are part of the store too, and Linux may have given one to an outgoing connection of another
    // test. A core ends then, and systemd starts it again.
    let mut calm = 0;
    while calm < 10 {
        sleep(Duration::from_millis(200)).await;
        calm += 1;
        for c in &mut all {
            if c.child.as_mut().unwrap().try_wait().unwrap().is_some() {
                c.start();
                calm = 0;
            }
        }
    }
    until("a leader", 40, async || all[0].read().await.is_ok_and(|n| n.to_string() == last)).await;
    whole(&all).await;
    same(&all).await;
    // Not the hash of the whole state: a new leader writes its term and its members there.
    assert_eq!(hash, "labels");
    for c in &all {
        assert_eq!(c.read().await.unwrap().to_string(), last);
        assert_eq!(format(c).await, Some(1), "nothing new may be written yet");
    }
    all[1].write(1_000_001).await.unwrap();
    all[2].cluster(ClusterRequest::RaiseFormat { to: FORMAT }).await.unwrap();
    until("the new format everywhere", 10, async || {
        for c in &all {
            if format(c).await != Some(FORMAT) {
                return false;
            }
        }
        true
    })
    .await;
    all[0].kill();
    all[0].start();
    until("it comes back", 30, async || all[0].read().await.is_ok_and(|n| n == 1_000_001)).await;
}

/// Writes without a pause, and knows what was confirmed.
struct Load {
    over: Arc<AtomicBool>,
    confirmed: Arc<AtomicU64>,
    /// Milliseconds: the longest time without a confirmed write.
    gap: Arc<AtomicU64>,
    task: tokio::task::JoinHandle<()>,
}
impl Load {
    fn on(all: &[Core]) -> Load {
        let (over, confirmed, gap) = <(Arc<AtomicBool>, Arc<AtomicU64>, Arc<AtomicU64>)>::default();
        let (o, c, g) = (over.clone(), confirmed.clone(), gap.clone());
        let doors: Vec<Core> = all.iter().map(Core::door).collect();
        let task = tokio::spawn(async move {
            let (mut n, mut last) = (1000, Instant::now());
            while !o.load(SeqCst) {
                n += 1;
                let d = &doors[n as usize % doors.len()];
                if d.write(n).await.is_ok() {
                    c.store(n, SeqCst);
                    g.fetch_max(last.elapsed().as_millis() as u64, SeqCst);
                    last = Instant::now();
                }
                let known = c.load(SeqCst);
                if let Some(got) = doors[(n as usize + 1) % doors.len()].confirmed().await {
                    assert!(got >= known, "{got} after {known} was confirmed");
                }
            }
        });
        Load { over, confirmed, gap, task }
    }
    async fn end(self) -> (u64, u64) {
        self.over.store(true, SeqCst);
        self.task.await.unwrap();
        (self.confirmed.load(SeqCst), self.gap.load(SeqCst))
    }
}
/// Another program for one member.
async fn swap(all: &mut [Core], i: usize, program: Option<PathBuf>, gently: bool) {
    if gently {
        all[i].signal("-TERM");
        let mut c = all[i].child.take().unwrap();
        tokio::task::spawn_blocking(move || c.wait()).await.unwrap().unwrap();
    } else {
        all[i].kill();
    }
    all[i].program = program;
    all[i].start();
    whole(all).await;
}
async fn leader(all: &[Core]) -> usize {
    loop {
        for c in all {
            if let Some(i) = c.members().await.iter().position(|m| m.leads) {
                return i;
            }
        }
        sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs KERM_OLD"]
async fn there_and_back_and_there_for_good() {
    let old = old();
    let mut all = three_of("kup", Some(&old)).await;
    let load = Load::on(&all);
    // Forward with the leader last, as `kermanich upgrade` does it.
    let l = leader(&all).await;
    let mut order = vec![(l + 1) % 3, (l + 2) % 3];
    for i in order.clone() {
        swap(&mut all, i, None, true).await;
        // With old and new ones together, each of them leads once.
        let now = leader(&all).await;
        all[now].cluster(ClusterRequest::HandOver).await.unwrap();
        whole(&all).await;
        let f = all[i].cluster(ClusterRequest::RaiseFormat { to: FORMAT }).await;
        assert!(f.is_err(), "an old member would not read it");
    }
    order.push(l);
    swap(&mut all, l, None, true).await;
    assert_eq!(format(&all[0]).await, Some(1));
    // Back, in another order and without asking politely. The leader is the first one.
    for k in 0..3 {
        let i = (leader(&all).await + k) % 3;
        let i =
            if all[i].program.is_some() { (0..3).find(|i| all[*i].program.is_none()).unwrap() } else { i };
        swap(&mut all, i, Some(old.clone()), false).await;
    }
    assert_eq!(format(&all[0]).await, None, "the old program does not know the question");
    // And again, the leader first this time.
    for _ in 0..3 {
        let l = leader(&all).await;
        let i =
            if all[l].program.is_some() { l } else { (0..3).find(|i| all[*i].program.is_some()).unwrap() };
        swap(&mut all, i, None, false).await;
    }
    let raised = async || all[0].cluster(ClusterRequest::RaiseFormat { to: FORMAT }).await;
    until("the new format", 20, async || raised().await.is_ok()).await;
    let (confirmed, gap) = load.end().await;
    same(&all).await;
    for c in &all {
        assert!(c.read().await.unwrap() >= confirmed);
        assert_eq!(format(c).await, Some(FORMAT));
    }
    eprintln!("{confirmed} is the last confirmed write, at most {gap} ms without one");

    // Now the way back is closed. The old program says so, and touches nothing.
    all[1].kill();
    let before = files(&all[1]);
    all[1].program = Some(old);
    all[1].start();
    let mut c = all[1].child.take().unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    let code = loop {
        if let Some(s) = c.try_wait().unwrap() {
            break s;
        }
        assert!(Instant::now() < end, "the old program runs on files that it cannot read");
        sleep(Duration::from_millis(50)).await;
    };
    assert!(!code.success());
    let after = files(&all[1]);
    let touched: Vec<_> = before.iter().filter(|(p, b)| after.get(*p) != Some(*b)).map(|x| x.0).collect();
    assert!(touched.is_empty(), "{touched:?}");
    eprintln!("the old program said: {}", all[1].log().lines().last().unwrap_or_default());
    all[1].program = None;
    all[1].start();
    whole(&all).await;
    same(&all).await;
    assert_eq!(Program::this().format, FORMAT);
}

/// The program from before does not show that it has the keys, so a person lets it in with its code.
async fn let_in(a: &Core, name: &str) {
    until("it asks", 20, async || {
        let ClusterReply::Asking(l) = a.cluster(ClusterRequest::Asking).await.unwrap() else { panic!() };
        let Some(q) = l.iter().find(|q| q.is.name == name) else { return false };
        let code = q.is.code(&q.installation, &q.token);
        a.cluster(ClusterRequest::AcceptMember { name: name.into(), code, keys: None }).await.is_ok()
    })
    .await;
}

/// A member that joins with the program from before, while both are allowed, and is refused later.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs KERM_OLD"]
async fn an_old_member_joins_only_before_the_new_format() {
    let old = old();
    let mut all = vec![one("kjo").await];
    all.push(grow_of(&all[0], 2, "kjo", Some(&old)).await);
    let_in(&all[0], "m2").await;
    all.push(grow_of(&all[0], 3, "kjo", None).await);
    until("three voters", 90, async || all[0].members().await.iter().filter(|m| m.votes).count() == 3).await;
    let f = all[0].cluster(ClusterRequest::RaiseFormat { to: FORMAT }).await.unwrap_err();
    assert!(f.text.contains("m2"), "{f:?}");
    swap(&mut all, 1, None, true).await;
    let raise = async || all[0].cluster(ClusterRequest::RaiseFormat { to: FORMAT }).await.is_ok();
    until("the new format", 20, raise).await;
    let d = grow_of(&all[0], 4, "kjo", Some(&old)).await;
    let_in(&all[0], "m4").await;
    sleep(Duration::from_secs(5)).await;
    let m = all[0].members().await;
    assert!(m.iter().all(|m| m.name != "m4"), "{m:?}");
    eprintln!("the old one said: {}", d.log().lines().last().unwrap_or_default());
}

/// An installation that began on one machine without an address. With the program from before, the second member
/// never got a copy of the store. The new program repairs that, also for one that is stuck.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs KERM_OLD"]
async fn a_member_that_got_nothing_gets_everything_with_this_release() {
    let old = old();
    let mut a = Core::new("kst", 1);
    a.program = Some(old.clone());
    let yaml = a.dir.join("etc/member.yaml");
    let text = fs::read(&yaml).unwrap();
    fs::remove_file(&yaml).unwrap();
    a.start();
    until("a leader", 20, async || a.members().await.iter().any(|m| m.leads)).await;
    a.kill();
    fs::write(&yaml, text).unwrap();
    a.start();
    until("its place", 20, async || a.members().await.iter().any(|m| m.name == "m1" && m.leads)).await;
    let b = grow_of(&a, 2, "kst", Some(&old)).await;
    let mut all = vec![a, b];
    sleep(Duration::from_secs(10)).await;
    let heard = async |all: &[Core]| {
        let m = all[0].members().await;
        m.iter().any(|m| m.name == "m2" && m.applied.is_some_and(|a| a.1 < 3000))
    };
    assert!(!heard(&all).await, "the program from before does not have this fault");
    // Only the program of the one that is stuck.
    all[1].kill();
    all[1].program = None;
    all[1].start();
    until("m2 is heard", 30, async || heard(&all).await).await;
    until("the same content", 30, async || {
        let c = contents(&all).await;
        c.len() == 2 && c[0] == c[1]
    })
    .await;
}

/// Makes the files for `files_of_release_1`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "writes compat/release-1, needs KERM_OLD"]
async fn write_files() {
    let old = old();
    let mut all = three_of("kfx", Some(&old)).await;
    let snapshots = |c: &Core| fs::read_dir(c.dir.join("data/snapshots")).map_or(0, Iterator::count);
    let (mut n, end) = (1, Instant::now() + Duration::from_secs(600));
    while snapshots(&all[0]) == 0 || n < 3000 {
        n += 1;
        all[0].write(n).await.unwrap();
        assert!(Instant::now() < end, "no snapshot after {n} writes");
    }
    same(&all).await;
    all[1].kill();
    for i in [2, 0] {
        all[i].signal("-TERM");
        all[i].child.take().unwrap().wait().unwrap();
    }
    fs::create_dir_all(fixtures()).unwrap();
    for (i, c) in all.iter().enumerate() {
        let to = fixtures().join(format!("member-{}.tar.gz", i + 1));
        tar(&["--no-xattrs", "-czf", to.to_str().unwrap(), "data", "etc"], &c.dir);
    }
    fs::write(fixtures().join("expected"), format!("{n} labels\n")).unwrap();
}
