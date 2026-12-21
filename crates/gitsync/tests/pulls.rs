//! Pull requests from the branch to the comment: real git, three installations, and a GitHub that
//! behaves as its documentation says.
use ed25519_dalek::SigningKey;
use kermanich_control::{
    builtin::{self, Context},
    courier::{Courier, PlacementFile},
    db::{Db, OpKind, OpRow},
    driver::Driver,
    engines::Engines,
    exchange::NoPins,
    link::Nodes,
    plan::Planner,
    promote::Promoter,
    pulls::{PullRow, Pulls, Repository},
    sync::Syncer,
    world::World,
};
use kermanich_github::{
    Client, Options,
    sim::{APP, Faults, Sim, Time},
};
use kermanich_gitsync::{
    GitSources,
    state::{GitExchange, read_config},
};
use kermanich_proto::{BoxFuture, Fault, secrets};
use kermanich_sign::Public;
use kermanich_store::MemoryStore;
use std::{path::PathBuf, process::Command, sync::Arc, time::Duration};

const NAMES: [&str; 3] = ["dev", "eu", "us"];
const REPO: &str = "acme/shop";

struct NoCourier;
impl Courier for NoCourier {
    fn ask(&self, _: secrets::Request) -> BoxFuture<'_, Result<secrets::Reply, Fault>> {
        Box::pin(async { Err(Fault::new("NotHere", "no secrets in this test")) })
    }
}
struct One {
    db: Db,
    syncer: Arc<Syncer>,
    promoter: Arc<Promoter>,
    pulls: Arc<Pulls>,
    _driver: tokio::task::JoinHandle<()>,
}
struct Place {
    root: PathBuf,
    sim: Sim,
    time: Arc<Time>,
}
impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn key(name: &str) -> SigningKey {
    SigningKey::from_bytes(&[name.as_bytes()[0]; 32])
}
/// Time jumps, and programs that run meanwhile notice nothing.
async fn skip(ms: u64) {
    tokio::time::pause();
    tokio::time::advance(Duration::from_millis(ms)).await;
    tokio::time::resume();
}
impl Place {
    async fn new(name: &str) -> Place {
        let root = std::env::temp_dir().join(format!("kerm-pulls-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("work")).unwrap();
        let time = Arc::new(Time::default());
        let sim = Sim::start(1, time.clone()).await;
        sim.repository(REPO, true);
        let p = Place { root, sim, time };
        p.git(".", &["init", "-q", "--bare", "state.git"]);
        p.git(".", &["init", "-q", "--bare", "-b", "main", "shop.git"]);
        p.git("work", &["init", "-q", "-b", "main"]);
        p.git("work", &["remote", "add", "origin", "../shop.git"]);
        for (i, n) in NAMES.iter().enumerate() {
            p.write(
                &format!("targets/{n}/target.yaml"),
                &format!(
                    "target: 01k9x3m7q2v8r4t6w0y1z5abc{}\ninstallation: {n}\nnamespace: /{n}\n",
                    ["d", "e", "f"][i]
                ),
            );
            p.write(&format!("targets/{n}/a.yaml"), &config("first", "1"));
            p.write(&format!("targets/{n}/b.yaml"), &config("second", "1"));
            // One of two would be so large a share that the gate asks for that reason alone.
            let many: Vec<String> = (0..18).map(|i| config(&format!("more{i}"), "1")).collect();
            p.write(&format!("targets/{n}/c.yaml"), &many.join("---\n"));
        }
        p.commit("start");
        p.git("work", &["push", "-q", "origin", "main"]);
        p
    }
    fn git(&self, at: &str, args: &[&str]) -> String {
        let o = Command::new("git")
            .current_dir(self.root.join(at))
            .args(["-c", "user.name=ann", "-c", "user.email=ann@example.com", "-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    }
    fn address(&self, name: &str) -> String {
        format!("file://{}/{name}.git", self.root.display())
    }
    fn write(&self, file: &str, text: &str) {
        let p = self.root.join("work").join(file);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    fn commit(&self, what: &str) -> String {
        self.git("work", &["add", "-A"]);
        self.git("work", &["commit", "-qm", what]);
        self.git("work", &["rev-parse", "HEAD"])
    }
    /// A branch with these files, and a pull request for it.
    fn propose(&self, branch: &str, files: &[(&str, &str)], fork: bool) -> u64 {
        self.git("work", &["checkout", "-q", "-B", branch, "main"]);
        files.iter().for_each(|(f, t)| self.write(f, t));
        let c = self.commit(branch);
        self.git("work", &["push", "-q", "-f", "origin", branch]);
        self.git("work", &["checkout", "-q", "main"]);
        let n = self.sim.pull(REPO, branch, branch, fork);
        self.sim.top(REPO, n, &c);
        n
    }
    /// What the button on GitHub does. `more` changes the merge itself.
    fn merge(&self, branch: &str, number: u64, more: impl Fn()) -> String {
        self.git("work", &["merge", "-q", "--no-ff", "--no-commit", branch]);
        more();
        let c = self.commit("merge");
        self.git("work", &["push", "-q", "origin", "main"]);
        self.sim.merge_as(REPO, number, &c);
        c
    }
    async fn start(&self, me: &str) -> One {
        let world = World::simulated(1_780_000_000_000, u64::from(me.as_bytes()[0]));
        let db = Db::new(Arc::new(MemoryStore::default()), world.clone());
        let (nodes, wakes) = Nodes::new();
        let c = Context {
            db: db.clone(),
            installation: me.into(),
            nodes,
            courier: Arc::new(NoCourier),
            authorities: Default::default(),
            up_since: world.now(),
        };
        let mut engines = Engines::default();
        builtin::install(&mut engines, &c);
        let engines = Arc::new(engines);
        let planner = Arc::new(Planner::new(db.clone(), engines.clone(), me));
        let list = self.root.join(format!("sources-{me}.yaml"));
        let text =
            format!("sources:\n  - repository: {}\n    folders: [targets/{me}]\n", self.address("shop"));
        std::fs::write(&list, text).unwrap();
        let sources = GitSources::new(list, self.root.join(format!("git-{me}")));
        let syncer = Arc::new(Syncer::new(db.clone(), planner, Arc::new(sources)));

        let mut t = format!("repository: {}\ninstallations:\n", self.address("state"));
        for n in NAMES {
            t += &format!("  {n}: {}\n", Public::from_key(&key(n)).line());
        }
        let s = read_config("state.yaml", t.as_bytes()).unwrap();
        let state = self.root.join(format!("state-{me}"));
        let exchange = GitExchange::new(&state, s.state.as_ref().unwrap(), me, key(me), s.installations);
        let promoter =
            Arc::new(Promoter::new(c.clone(), syncer.clone(), Arc::new(exchange), Arc::new(NoPins), false));
        let options = Options {
            base: Some(self.sim.base.clone()),
            settle_at_start: false,
            writes_per_hour: 133,
            ..Options::default()
        };
        let client = Client::new(APP, self.sim.signer(), self.time.clone(), options).unwrap();
        let repository = Repository {
            name: REPO.parse().unwrap(),
            address: self.address("shop"),
            branch: "main".into(),
            names: true,
        };
        let expected = NAMES.map(str::to_owned).to_vec();
        let pulls =
            Pulls::new(c, syncer.clone(), promoter.clone(), Arc::new(client), vec![repository], expected);
        let pulls = Arc::new(pulls);
        syncer.ask(pulls.clone());
        let driver = Arc::new(Driver::new(db.clone(), engines, me, Arc::new(PlacementFile::new(None))));
        let _driver = tokio::spawn(async move { drop(driver.run(wakes).await) });
        One { db, syncer, promoter, pulls, _driver }
    }
}
fn config(name: &str, value: &str) -> String {
    format!("kind: Config\nname: {name}\nspec: {{values: {{a: \"{value}\"}}}}\n")
}
impl One {
    async fn tick(&self) {
        self.pulls.tick().await;
        self.promoter.tick().await;
    }
    fn fine(&self) {
        assert!(self.pulls.trouble.lock().unwrap().is_empty(), "{:?}", self.pulls.trouble);
        assert_eq!(*self.promoter.trouble.lock().unwrap(), None);
    }
    fn has(&self, label: &str) -> bool {
        self.db.view().all_objects().iter().any(|o| o.label() == label)
    }
    fn waits(&self) -> usize {
        let all = self.db.view().rows::<OpRow>("");
        all.iter().filter(|o| o.kind == OpKind::Permit { at: None }).count()
    }
}
async fn all(p: &Place) -> Vec<One> {
    let mut out = vec![];
    for n in NAMES {
        let o = p.start(n).await;
        o.syncer.look().await;
        assert!(o.has("Config/first"), "{n}: {:?}", o.syncer.state());
        out.push(o);
    }
    out
}

#[tokio::test]
async fn one_check_with_three_plans_and_what_came_of_them() {
    let p = Place::new("three").await;
    let a = all(&p).await;
    let files = NAMES.map(|n| (format!("targets/{n}/a.yaml"), config("first", "2")));
    let files: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let n = p.propose("change", &files, false);
    let stranger = p.propose("stranger", &files, true);

    a[0].tick().await;
    a[0].fine();
    let check = &p.sim.checks(REPO)[0];
    assert_eq!(check["status"], "in_progress", "{check}");
    // One look writes a plan, and the next one of somebody else reads it.
    for _ in 0..3 {
        for o in &a {
            o.tick().await;
            o.fine();
        }
    }
    let checks = p.sim.checks(REPO);
    assert_eq!(checks.len(), 1);
    assert_eq!((&checks[0]["status"], &checks[0]["conclusion"]), (&"completed".into(), &"success".into()));
    let comments = p.sim.comments(REPO, n);
    assert_eq!(comments.len(), 1);
    for i in NAMES {
        assert!(comments[0].contains(i), "{}", comments[0]);
    }
    assert!(comments[0].contains("Config/first"), "{}", comments[0]);
    // A fork is never planned, and nobody writes to it.
    assert!(p.sim.comments(REPO, stranger).is_empty());
    assert!(a.iter().all(|o| o.db.view().rows::<PullRow>("").len() == 1));
    // Without news nobody writes.
    let writes = p.sim.writes().len();
    for o in &a {
        o.tick().await;
    }
    assert_eq!(p.sim.writes().len(), writes);

    p.merge("change", n, || {});
    for _ in 0..5 {
        for o in &a {
            o.syncer.look().await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            o.tick().await;
            o.fine();
        }
        skip(61_000).await;
    }
    let comments = p.sim.comments(REPO, n);
    assert_eq!(comments.len(), 1, "the same comment, changed");
    assert!(comments[0].contains("Done as planned: 3. Planned, not done so far: 0."), "{}", comments[0]);
    for o in &a {
        let row = o.db.view().rows::<PullRow>("").remove(0);
        assert_eq!(row.targets[0].happened, row.targets[0].lines, "{row:?}");
    }
    assert_eq!(p.sim.damage(), Vec::<String>::new());
}

#[tokio::test]
async fn what_the_review_did_not_show_waits_for_a_person() {
    let p = Place::new("unseen").await;
    let a = all(&p).await;
    let o = &a[0];
    let n = p.propose("change", &[("targets/dev/a.yaml", &config("first", "2"))], false);
    o.tick().await;
    o.fine();
    // The merge also takes away something that no plan showed.
    p.merge("change", n, || std::fs::remove_file(p.root.join("work/targets/dev/b.yaml")).unwrap());
    o.syncer.look().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(o.has("Config/second") && o.waits() == 1, "{:?}", o.syncer.state());
    let op = o.db.view().rows::<OpRow>("").remove(0);
    assert!(op.reason.contains("did not contain this delete"), "{op:?}");
}

/// From a fork, or opened and merged while this core was down.
#[tokio::test]
async fn a_pull_request_that_nobody_planned_waits_with_its_deletes() {
    for fork in [true, false] {
        let p = Place::new(if fork { "fork" } else { "down" }).await;
        let a = all(&p).await;
        let o = &a[0];
        let n = p.propose("change", &[("targets/dev/a.yaml", &config("first", "2"))], fork);
        if fork {
            o.tick().await;
        }
        p.merge("change", n, || std::fs::remove_file(p.root.join("work/targets/dev/b.yaml")).unwrap());
        o.syncer.look().await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(o.has("Config/second") && o.waits() == 1, "fork {fork}: {:?}", o.syncer.state());
    }
}
/// Who may push without a pull request has decided.
#[tokio::test]
async fn a_delete_without_a_pull_request_is_applied() {
    let p = Place::new("pushed").await;
    let a = all(&p).await;
    let o = &a[0];
    std::fs::remove_file(p.root.join("work/targets/dev/b.yaml")).unwrap();
    p.commit("away");
    p.git("work", &["push", "-q", "origin", "main"]);
    o.syncer.look().await;
    for _ in 0..40 {
        assert_eq!(o.waits(), 0);
        if !o.has("Config/second") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    panic!("it is still there: {:?}", o.syncer.state());
}

#[tokio::test]
async fn a_delete_that_everybody_saw_goes_through() {
    let p = Place::new("seen").await;
    let a = all(&p).await;
    let o = &a[0];
    p.git("work", &["checkout", "-q", "-B", "away", "main"]);
    std::fs::remove_file(p.root.join("work/targets/dev/b.yaml")).unwrap();
    let c = p.commit("away");
    p.git("work", &["push", "-q", "origin", "away"]);
    p.git("work", &["checkout", "-q", "main"]);
    let n = p.sim.pull(REPO, "away", "away", false);
    p.sim.top(REPO, n, &c);
    o.tick().await;
    o.fine();
    p.merge("away", n, || {});
    o.syncer.look().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    for _ in 0..40 {
        assert_eq!(o.waits(), 0, "{:#?}", o.db.view().rows::<OpRow>(""));
        if !o.has("Config/second") {
            return;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    panic!("it is still there: {:?}", o.syncer.state());
}

#[tokio::test]
async fn without_github_a_merge_waits_and_then_goes_on() {
    let p = Place::new("away").await;
    let a = all(&p).await;
    let o = &a[0];
    let n = p.propose("change", &[("targets/dev/a.yaml", &config("first", "2"))], false);
    o.tick().await;
    o.fine();
    let before = o.db.view().rows::<kermanich_control::db::SourceRow>("").remove(0).commit;
    p.merge("change", n, || {});
    p.sim.faults(Faults { broken: 1.0, ..Faults::default() });
    o.syncer.look().await;
    let s = o.syncer.state().into_values().next().unwrap();
    assert_eq!(s.state, "Waits", "{s:?}");
    assert_eq!(o.db.view().rows::<kermanich_control::db::SourceRow>("").remove(0).commit, before);
    p.sim.faults(Faults::default());
    o.syncer.look().await;
    let s = o.syncer.state().into_values().next().unwrap();
    assert_eq!(s.state, "Applied", "{s:?}");
}

#[tokio::test]
async fn files_that_cannot_be_used_fail_the_check() {
    let p = Place::new("broken").await;
    let a = all(&p).await;
    let n = p.propose("bad", &[("targets/dev/a.yaml", "kind: Nonsense\nname: x\nspec: {}\n")], false);
    for o in [&a[0], &a[1], &a[2], &a[0]] {
        o.tick().await;
        o.fine();
    }
    let checks = p.sim.checks(REPO);
    assert_eq!((checks.len(), &checks[0]["conclusion"]), (1, &"failure".into()));
    assert!(p.sim.comments(REPO, n)[0].contains("Nonsense"));
}

/// A fix must not wait for the end of somebody else's trouble. What loses something waits for a person.
#[tokio::test]
async fn when_github_stays_away_commits_are_applied_with_care() {
    let p = Place::new("long").await;
    let a = all(&p).await;
    let o = &a[0];
    let n = p.propose("change", &[("targets/dev/a.yaml", &config("first", "2"))], false);
    o.tick().await;
    o.fine();
    p.merge("change", n, || {});
    p.sim.faults(Faults { broken: 1.0, ..Faults::default() });
    let state = || o.syncer.state().into_values().next().unwrap();
    o.syncer.look().await;
    assert_eq!(state().state, "Waits", "{:?}", state());
    skip(601_000).await;
    o.syncer.look().await;
    assert_eq!(state().state, "Applied", "{:?}", state());
    // The next commit has ten minutes of its own, and its delete asks.
    std::fs::remove_file(p.root.join("work/targets/dev/b.yaml")).unwrap();
    p.commit("away");
    p.git("work", &["push", "-q", "origin", "main"]);
    o.syncer.look().await;
    assert_eq!(state().state, "Waits", "{:?}", state());
    skip(601_000).await;
    o.syncer.look().await;
    assert_eq!(state().state, "Applied", "{:?}", state());
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(o.waits() > 0 && o.has("Config/second"), "{:#?}", o.db.view().rows::<OpRow>(""));
}
