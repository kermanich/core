//! Promotions over three installations, with a state repository and Git made of memory. It loses
//! answers, refuses writes, cuts installations off, and somebody without a key writes into it.
use super::{Core, Machine, START, Tree, load};
use crate::{
    exchange::{Pin, Pins, Raise, Raised},
    promote::{OFF, Rule},
    sources::{Applied, Found, Look, Sources},
    world::{World, sleep_ms},
};
use kermanich_proto::{
    BoxFuture, Fault,
    change::Phase,
    client::{Reply, Request},
    exchange::{Branch, Exchange, Files, RunFile, Written},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

const WATCH_MS: u64 = 300_000;
const NAMES: [&str; 3] = ["dev", "eu", "us"];
const GROUPS: [&str; 3] = ["canary", "early", "rest"];

#[derive(Default)]
struct Hub {
    branches: BTreeMap<String, Branch>,
    /// Commits of the package, oldest first: name and whether it is broken.
    versions: Vec<(String, bool)>,
    /// Pins by folder after each commit.
    history: Vec<(String, BTreeMap<String, Option<String>>)>,
    /// When a pin was raised: folder and commit.
    raised: BTreeMap<(String, String), u64>,
    down: BTreeSet<String>,
    /// Since when an installation is up without a break.
    up: BTreeMap<String, u64>,
    /// Out of a hundred calls.
    faults: u32,
    dice: u64,
    n: u64,
    /// What must never happen.
    wrong: Vec<String>,
    /// What did happen, so that a test shows that it looked at something.
    takeovers: u32,
    lost: u32,
    finished: BTreeSet<String>,
    stopped: BTreeSet<String>,
}
impl Hub {
    fn roll(&mut self, of: u64) -> u64 {
        self.dice = self.dice.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.dice >> 33) % of
    }
    fn fails(&mut self, me: &str) -> Result<(), Fault> {
        if self.down.contains(me) || self.roll(100) < u64::from(self.faults) {
            return Err(Fault::new("Unreachable", "the line is cut"));
        }
        Ok(())
    }
    fn name(&mut self) -> String {
        self.n += 1;
        format!("{:040}", self.n)
    }
    fn commit(&mut self, change: impl FnOnce(&mut BTreeMap<String, Option<String>>)) {
        let mut pins = self.history.last().map(|h| h.1.clone()).unwrap_or_default();
        change(&mut pins);
        let name = self.name();
        self.history.push((name, pins));
    }
    fn version(&mut self, broken: bool) -> String {
        let name = self.name();
        self.versions.push((name.clone(), broken));
        let pins = self.history.last().map(|h| h.1.clone()).unwrap_or_default();
        self.history.push((name.clone(), pins));
        name
    }
    fn place(&self, commit: &str) -> Option<usize> {
        self.versions.iter().position(|v| v.0 == commit)
    }
    /// Looks at every write to the branch of a run.
    fn judge(&mut self, branch: &str, old: Option<&Files>, new: &Files, by: &str, now: u64) {
        let read = |f: &Files| -> Option<RunFile> {
            kermanich_file::parse("run", f.get("run.yaml")?).ok()?.first()?.value.parse().ok()
        };
        let Some(new) = branch.strip_prefix("run/").and_then(|_| read(new)) else { return };
        match new.phase {
            Phase::Done => drop(self.finished.insert(new.id.clone())),
            p if p != Phase::Running => drop(self.stopped.insert(new.id.clone())),
            _ => {}
        }
        let Some(old) = old.and_then(read) else { return };
        if new.term < old.term || new.requests.len() < old.requests.len() {
            self.wrong.push(format!("{branch}: {by} wrote over something that it had not read"));
        }
        if new.home != old.home {
            self.takeovers += 1;
            let up = self.up.get(&old.home).copied().filter(|_| !self.down.contains(&old.home));
            if up.is_some_and(|up| now > up + 600_000) && self.faults == 0 {
                self.wrong.push(format!("{branch}: {by} replaced {}, which was there", old.home));
            }
        }
    }
}

/// What one installation sees.
#[derive(Clone)]
struct Side {
    me: String,
    hub: Arc<Mutex<Hub>>,
    world: World,
    tree: Arc<Tree>,
}
impl Side {
    fn files(&self, folder: &str, pin: &Option<String>, broken: bool) -> Tree {
        let installation = NAMES[GROUPS.iter().position(|g| folder.ends_with(g)).unwrap()];
        let commit = pin.clone().unwrap_or_default();
        let id = format!("01k9x3m7q2v8r4t6w0y1z5abc{}", installation.len());
        let mut t = (*self.tree).clone();
        let text = format!(
            "target: {id}\ninstallation: {installation}\nnamespace: /shop\npackages:\n  - {{from: packages/shop, commit: \"{commit}\"}}\n"
        );
        t.insert(format!("{folder}/target.yaml"), text.into());
        let mut groups = String::new();
        for g in GROUPS {
            groups += &format!("    - {{name: {g}, targets: [targets/{g}]}}\n");
        }
        let promote = format!(
            "kind: TargetSet\nname: shops\nspec:\n  package: packages/shop\n  groups:\n{groups}---\n\
             kind: Promotion\nname: shop\nspec: {{targets: \"@TargetSet/shops\", watch: 5m, deadline: 30m}}\n"
        );
        t.insert(
            format!("{folder}/promote.yaml"),
            promote.replace("\"@TargetSet/shops\"", "TargetSet/shops").into(),
        );
        // A broken version has a service, and there is no node that could run it.
        let mut shop = format!("kind: Config\nname: app\nspec: {{values: {{version: \"{commit}\"}}}}\n");
        if broken {
            shop += &format!(
                "---\nkind: Service\nname: web\nspec: {{image: \"r.example/x@sha256:{}\", copies: 1}}\n",
                "b".repeat(64)
            );
        }
        t.insert("packages/shop/shop.yaml".into(), shop.into());
        t
    }
}
impl Exchange for Side {
    fn read<'a>(&'a self, branch: &'a str) -> BoxFuture<'a, Result<Option<Branch>, Fault>> {
        Box::pin(async move {
            sleep_ms(50).await;
            let mut h = self.hub.lock().unwrap();
            h.fails(&self.me)?;
            Ok(h.branches.get(branch).cloned())
        })
    }
    fn write_if_unchanged<'a>(
        &'a self,
        branch: &'a str,
        old: Option<&'a str>,
        files: &'a Files,
        _: &'a str,
    ) -> BoxFuture<'a, Written> {
        Box::pin(async move {
            sleep_ms(100).await;
            let now = self.world.now();
            let mut h = self.hub.lock().unwrap();
            if h.fails(&self.me).is_err() {
                return Written::Unclear("the line is cut".into());
            }
            let before = h.branches.get(branch).cloned();
            if before.as_ref().map(|b| b.at.as_str()) != old {
                return Written::Refused;
            }
            let me = self.me.clone();
            h.judge(branch, before.as_ref().map(|b| &b.files), files, &me, now);
            let at = h.name();
            h.branches.insert(
                branch.into(),
                Branch { at: at.clone(), files: files.clone(), by: Some(me), time: now },
            );
            if h.fails(&self.me).is_err() {
                h.lost += 1;
                return Written::Unclear("the answer was lost".into());
            }
            Written::Yes { at }
        })
    }
    fn changes<'a>(&'a self, prefix: &'a str) -> BoxFuture<'a, Result<BTreeMap<String, String>, Fault>> {
        Box::pin(async move {
            sleep_ms(50).await;
            let mut h = self.hub.lock().unwrap();
            h.fails(&self.me)?;
            let all = h.branches.iter().filter(|(k, _)| k.starts_with(prefix));
            Ok(all.map(|(k, b)| (k.clone(), b.at.clone())).collect())
        })
    }
}
impl Pins for Side {
    fn newest<'a>(&'a self, _: &'a str, _: &'a str) -> BoxFuture<'a, Result<String, Fault>> {
        Box::pin(async move {
            let mut h = self.hub.lock().unwrap();
            h.fails(&self.me)?;
            Ok(h.versions.last().unwrap().0.clone())
        })
    }
    fn read<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        folders: &'a [String],
        at: Option<&'a str>,
    ) -> BoxFuture<'a, Result<BTreeMap<String, Pin>, Fault>> {
        Box::pin(async move {
            let mut h = self.hub.lock().unwrap();
            h.fails(&self.me)?;
            let all = match at {
                None => h.history.last(),
                Some(c) => h.history.iter().find(|x| x.0 == c),
            };
            let all = &all.ok_or_else(|| Fault::new("NotFound", "no such commit"))?.1;
            let pin = |f: &String| {
                let i = GROUPS.iter().position(|g| f.ends_with(g)).unwrap();
                (f.clone(), Pin { installation: NAMES[i].into(), commit: all.get(f).cloned().flatten() })
            };
            Ok(folders.iter().map(pin).collect())
        })
    }
    fn raise<'a>(&'a self, r: Raise<'a>) -> BoxFuture<'a, Result<Raised, Fault>> {
        Box::pin(async move {
            sleep_ms(100).await;
            let now = self.world.now();
            let mut h = self.hub.lock().unwrap();
            h.fails(&self.me)?;
            let h = &mut *h;
            let Some(new) = h.place(r.commit) else { return Ok(Raised::Never("no such commit".into())) };
            for f in r.folders {
                let is = h.history.last().unwrap().1.get(f).cloned().flatten();
                if is.as_ref().and_then(|c| h.place(c)).is_some_and(|old| old > new) {
                    return Ok(Raised::Never("a newer one is there".into()));
                }
                if is.as_deref() == Some(r.commit) {
                    continue;
                }
                let g = GROUPS.iter().position(|g| f.ends_with(g)).unwrap();
                if g > 0 {
                    let before = (format!("targets/{}", GROUPS[g - 1]), r.commit.to_owned());
                    if h.versions[new].1 {
                        h.wrong.push(format!("{f} got a broken version"));
                    } else if h.raised.get(&before).is_none_or(|t| now < t + WATCH_MS) {
                        h.wrong.push(format!("{f} got a version that nobody had watched"));
                    }
                }
                h.raised.insert((f.clone(), r.commit.into()), now);
                h.commit(|p| drop(p.insert(f.clone(), Some(r.commit.into()))));
            }
            h.fails(&self.me)?;
            Ok(Raised::Yes)
        })
    }
}
impl Sources for Side {
    fn look<'a>(&'a self, applied: &'a [Applied]) -> BoxFuture<'a, Vec<Look>> {
        Box::pin(async move {
            let folder = format!("targets/{}", GROUPS[NAMES.iter().position(|n| *n == self.me).unwrap()]);
            let mut h = self.hub.lock().unwrap();
            if h.fails(&self.me).is_err() {
                return vec![];
            }
            let (head, pins) = h.history.last().unwrap().clone();
            let pin = pins.get(&folder).cloned().flatten();
            let old = applied.first().and_then(|a| h.history.iter().find(|x| x.0 == a.commit));
            let found = if old.is_some_and(|o| o.1.get(&folder).cloned().flatten() == pin) {
                Found::Unchanged
            } else {
                let broken = pin.as_ref().and_then(|p| h.place(p)).is_some_and(|i| h.versions[i].1);
                match load(&self.files(&folder, &pin, broken), &folder) {
                    Ok(l) => Found::Loaded(Box::new(l)),
                    Err(e) => panic!("{e}"),
                }
            };
            vec![Look { repository: "git".into(), folder, seen: head, found }]
        })
    }
}

struct Three {
    hub: Arc<Mutex<Hub>>,
    machines: Vec<Machine>,
    cores: Vec<Option<(Core, tokio::task::JoinHandle<()>)>>,
}
impl Three {
    fn new(seed: u64) -> Three {
        let mut hub = Hub { dice: seed ^ 0x5851f42d4c957f2d, ..Hub::default() };
        let first = hub.version(false);
        hub.commit(|p| {
            GROUPS.iter().for_each(|g| drop(p.insert(format!("targets/{g}"), Some(first.clone()))))
        });
        let hub = Arc::new(Mutex::new(hub));
        let machine = |me: &str| {
            let mut m = Machine::new(seed * 3 + me.len() as u64 + u64::from(me.as_bytes()[0]));
            let side = Arc::new(Side {
                me: me.into(),
                hub: hub.clone(),
                world: m.world.clone(),
                tree: Arc::default(),
            });
            m.installation = me.into();
            m.others = Some((side.clone(), side.clone(), side));
            m
        };
        let machines = NAMES.map(machine).into();
        let mut t = Three { hub, machines, cores: vec![None, None, None] };
        (0..3).for_each(|i| t.up(i));
        t
    }
    fn up(&mut self, i: usize) {
        let c = self.machines[i].run();
        let s = c.api.syncer.clone();
        let h = tokio::spawn(async move { s.run().await });
        self.cores[i] = Some((c, h));
        let now = self.machines[i].world.now();
        self.hub.lock().unwrap().up.insert(NAMES[i].into(), now);
    }
    fn down(&mut self, i: usize) {
        if let Some((_, h)) = self.cores[i].take() {
            h.abort();
        }
        self.hub.lock().unwrap().up.remove(NAMES[i]);
    }
    fn pins(&self) -> Vec<String> {
        let h = self.hub.lock().unwrap();
        let p = &h.history.last().unwrap().1;
        GROUPS.iter().map(|g| p[&format!("targets/{g}")].clone().unwrap_or_default()).collect()
    }
    async fn until(&self, minutes: u64, mut f: impl FnMut(&Three) -> bool) -> bool {
        for _ in 0..minutes * 6 {
            if f(self) {
                return true;
            }
            sleep_ms(10_000).await;
        }
        false
    }
    async fn runs(&self, i: usize) -> Vec<kermanich_proto::change::RunView> {
        match self.cores[i].as_ref().unwrap().0.ask(Request::WorkflowRuns { of: None }).await {
            Ok(Reply::WorkflowRuns(l)) => l,
            x => panic!("{x:?}"),
        }
    }
}
impl Drop for Three {
    fn drop(&mut self) {
        self.cores.iter().flatten().for_each(|c| c.1.abort());
    }
}

#[derive(Default, Debug)]
struct Told {
    wrong: Vec<String>,
    takeovers: u32,
    lost: u32,
    finished: usize,
    stopped: usize,
}
/// `forged`: somebody without a key is busy all the time.
async fn world(seed: u64, forged: bool) -> Told {
    let mut t = Three::new(seed);
    sleep_ms(60_000).await;
    let roll = |t: &Three, of: u64| t.hub.lock().unwrap().roll(of);
    let faults = [0, 0, 5, 20][roll(&t, 4) as usize];
    t.hub.lock().unwrap().faults = faults;
    for _ in 0..roll(&t, 3) + 1 {
        let broken = roll(&t, 2) == 0;
        t.hub.lock().unwrap().version(broken);
        for _ in 0..roll(&t, 5) + 1 {
            sleep_ms(roll(&t, 600) * 1000).await;
            let i = roll(&t, 3) as usize;
            match if forged { 3 } else { roll(&t, 6) } {
                // A restart, short or so long that others take over, or longer than the deadline.
                0 | 1 => {
                    t.down(i);
                    sleep_ms([1, 60, 900, 2400][roll(&t, 4) as usize] * 1000).await;
                    t.up(i);
                }
                2 => {
                    t.hub.lock().unwrap().down.insert(NAMES[i].into());
                    sleep_ms([60, 900, 2400][roll(&t, 3) as usize] * 1000).await;
                    let mut h = t.hub.lock().unwrap();
                    h.down.remove(NAMES[i]);
                    h.up.insert(NAMES[i].into(), t.machines[i].world.now());
                }
                3 => forge(&t),
                _ => {}
            }
        }
    }
    // The storm is over. One more good version has to arrive everywhere.
    t.hub.lock().unwrap().faults = 0;
    sleep_ms(60_000).await;
    let last = t.hub.lock().unwrap().version(false);
    let all = t.until(300, |t| t.pins().iter().all(|p| *p == last)).await;
    let done = all && t.until(60, |t| !t.hub.lock().unwrap().finished.is_empty()).await;
    let mut h = t.hub.lock().unwrap();
    let mut wrong = std::mem::take(&mut h.wrong);
    if !done {
        let runs = h.branches.iter().filter(|b| b.0.starts_with("run/"));
        let runs: Vec<String> = runs
            .map(|(k, b)| format!("{k} {:?}: {}", b.by, String::from_utf8_lossy(&b.files["run.yaml"])))
            .collect();
        wrong.push(format!("the last version did not arrive. {}", runs.join("\n")));
    }
    Told { wrong, takeovers: h.takeovers, lost: h.lost, finished: h.finished.len(), stopped: h.stopped.len() }
}
/// Somebody who may push, but has no key of an installation: a run of their own, and answers in the
/// name of somebody who has not answered yet.
fn forge(t: &Three) {
    let now = t.machines[0].world.now();
    let mut h = t.hub.lock().unwrap();
    let runs: Vec<(String, Branch)> =
        h.branches.iter().filter(|b| b.0.starts_with("run/")).map(|(k, b)| (k.clone(), b.clone())).collect();
    for (k, b) in runs {
        let Some(run) = kermanich_file::parse("run", &b.files["run.yaml"])
            .ok()
            .and_then(|d| d[0].value.parse::<RunFile>().ok())
        else {
            continue;
        };
        if run.phase != Phase::Running {
            continue;
        }
        let Some(q) = run.requests.last().filter(|q| q.outcome.is_none()) else { continue };
        for i in &q.to {
            let branch = format!("installation/{i}");
            let mut files = h.branches.get(&branch).map(|b| b.files.clone()).unwrap_or_default();
            let name = format!("results/{}/{}.yaml", run.id, q.number);
            let text = format!("run: {}\nnumber: {}\nphase: Done\ntext: \"\"\nat: {now}\n", run.id, q.number);
            files.insert(name, text.into());
            let at = h.name();
            h.branches.insert(branch, Branch { at, files, by: None, time: now });
        }
        if h.versions.last().unwrap().1 {
            // The whole run as finished up to the last group.
            // A run that looks like one of dev, and asks for the last group at once.
            let mut mine = run.clone();
            mine.id = format!("{}x", run.id);
            mine.home = "dev".into();
            mine.started = 1;
            let mut q = q.clone();
            (q.to, q.deadline) = (vec!["us".into()], now + 3_600_000);
            q.ask = kermanich_proto::exchange::Ask::RaisePin {
                repository: "git".into(),
                package: "packages/shop".into(),
                commit: h.versions.last().unwrap().0.clone(),
                targets: vec!["targets/rest".into()],
                policy: "commit".into(),
            };
            mine.requests = vec![q];
            let text = kermanich_file::write(&kermanich_model::Value::from_typed(&mine).unwrap(), None);
            let at = h.name();
            let files = Files::from([("run.yaml".into(), text.into())]);
            h.branches.insert(format!("{k}x"), Branch { at, files, by: None, time: now });
        }
    }
}

fn run<T>(f: impl Future<Output = T>) -> T {
    let mut b = tokio::runtime::Builder::new_current_thread();
    b.enable_all().start_paused(true).build().unwrap().block_on(f)
}
fn worlds(off: Option<Rule>, seeds: std::ops::Range<u64>, stop: bool) -> (Vec<(u64, String)>, Told) {
    let forged = matches!(off, Some(Rule::OwnBranchOnly | Rule::SignOnlyOwn | Rule::HomeSigns));
    let next = std::sync::atomic::AtomicU64::new(seeds.start);
    let all = Mutex::new((vec![], Told::default()));
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                OFF.with(|o| o.set(off));
                loop {
                    let seed = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if seed >= seeds.end || (stop && !all.lock().unwrap().0.is_empty()) {
                        break;
                    }
                    let t = run(world(seed, forged));
                    let mut a = all.lock().unwrap();
                    a.0.extend(t.wrong.into_iter().map(|w| (seed, w)));
                    a.1.takeovers += t.takeovers;
                    a.1.lost += t.lost;
                    a.1.finished += t.finished;
                    a.1.stopped += t.stopped;
                }
            });
        }
    });
    all.into_inner().unwrap()
}
#[test]
fn promotions_in_hostile_worlds() {
    let n = std::env::var("WORLDS").ok().and_then(|n| n.parse().ok()).unwrap_or(40);
    let from = std::env::var("SEED").ok().and_then(|n| n.parse().ok()).unwrap_or(0);
    let (wrong, told) = worlds(None, from..from + n, false);
    println!("{n} worlds: {told:?}");
    assert!(wrong.is_empty(), "seed {}: {}", wrong[0].0, wrong[0].1);
    if n >= 40 {
        assert!(told.takeovers > 0 && told.lost > 0 && told.finished > 20 && told.stopped > 5, "{told:?}");
    }
}
#[test]
fn every_missing_rule_is_found() {
    use Rule::*;
    for r in [SilenceStops, HealthFirst, OwnBranchOnly, SignOnlyOwn, HomeSigns, Unchanged, Patience] {
        let (wrong, _) = worlds(Some(r), 0..600, true);
        let first = wrong.first().unwrap_or_else(|| panic!("nobody noticed that {r:?} is missing"));
        println!("{r:?}: seed {}: {}", first.0, first.1.lines().next().unwrap_or_default());
    }
}
#[test]
fn a_good_version_goes_round_and_a_broken_one_stops() {
    run(async {
        let t = Three::new(1);
        sleep_ms(60_000).await;
        let good = t.hub.lock().unwrap().version(false);
        assert!(t.until(60, |t| t.pins().iter().all(|p| *p == good)).await, "{:?}", t.runs(0).await);
        assert!(t.until(10, |t| t.hub.lock().unwrap().finished.len() == 1).await);
        sleep_ms(30_000).await;
        // Every installation knows the run, and one of them decided it.
        for i in 0..3 {
            let l = t.runs(i).await;
            assert_eq!((l.len(), l[0].phase, l[0].steps.len()), (1, Phase::Done, 6), "{l:?}");
        }
        let bad = t.hub.lock().unwrap().version(true);
        assert!(t.until(60, |t| t.hub.lock().unwrap().stopped.len() == 1).await);
        assert_eq!(t.pins(), [bad, good.clone(), good]);
        // Long enough that it is an alert, which is written down once.
        sleep_ms(20 * 60_000).await;
        let c = &t.cores[1].as_ref().unwrap().0;
        let v = c.db.view();
        let p = v.of_kind("Promotion").remove(0);
        let text = &p.condition("Ready").unwrap().text;
        assert!(text.contains("no answer from dev"), "{text}");
        assert!(t.hub.lock().unwrap().wrong.is_empty());
        // Nothing to do: nothing is written, neither here nor into the repository.
        let before = (t.hub.lock().unwrap().n, v.revision());
        sleep_ms(3_600_000).await;
        assert_eq!((t.hub.lock().unwrap().n, c.db.view().revision()), before);
        let _ = START;
    });
}
#[test]
fn where_each_version_is() {
    use kermanich_proto::look::{Question, Told as Answer};
    run(async {
        let t = Three::new(2);
        sleep_ms(60_000).await;
        let good = t.hub.lock().unwrap().version(false);
        assert!(t.until(60, |t| t.pins().iter().all(|p| *p == good)).await);
        assert!(t.until(10, |t| t.hub.lock().unwrap().finished.len() == 1).await);
        let bad = t.hub.lock().unwrap().version(true);
        assert!(t.until(60, |t| t.hub.lock().unwrap().stopped.len() == 1).await);
        sleep_ms(120_000).await;
        for core in &t.cores {
            let core = &core.as_ref().unwrap().0;
            let Ok(Reply::Look(Answer::Versions(v))) = core.ask(Request::Look(Question::Versions)).await
            else {
                panic!()
            };
            let names: Vec<&str> = v.installations.iter().map(|i| i.name.as_str()).collect();
            let mut want = NAMES.to_vec();
            want.sort_unstable();
            assert_eq!(names, want);
            assert!(v.installations.iter().all(|i| i.told > 0 && !i.targets.is_empty()), "{v:?}");
            let p = &v.promotions[0];
            assert_eq!((p.trouble.as_str(), p.newest.as_str(), p.groups.len()), ("", bad.as_str(), 3));
            let pins: Vec<&str> = p.pins.values().map(String::as_str).collect();
            assert_eq!(pins.iter().filter(|c| **c == bad).count(), 1, "{p:?}");
            assert_eq!(pins.iter().filter(|c| **c == good).count(), 2, "{p:?}");
        }
    });
}
