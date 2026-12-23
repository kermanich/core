//! The whole core in one thread with a simulated clock: a store that survives, and a program
//! around it that can be killed between any two writes.
mod alerts;
mod archive;
mod before;
mod ceph;
mod changes;
mod ci;
mod cloud;
mod cluster;
mod console;
mod contract;
mod entry;
mod jobs;
mod limits;
mod live;
mod locked;
mod look;
mod mode;
mod moving;
mod newcomers;
mod node;
mod patch;
mod people;
pub mod power;
mod promotion;
mod quiet;
mod saved;
mod scale;
mod serves;
mod shop;
pub mod signin;
mod starter;
mod tokens;
mod updates;
mod upkeep;
mod ups;
mod waits;
mod zones;

use crate::{
    api::Api,
    builtin::{self, Context},
    courier::{Courier, PlacementFile},
    db::Db,
    driver::{Driver, Protection},
    engines::Engines,
    exchange::{NoPins, OwnStore, Pins},
    link::{Links, Nodes},
    plan::{From, Planner, Refusal},
    promote::Promoter,
    sources::{Applied, Look, Sources},
    sync::Syncer,
    world::World,
};
use kermanich_model::{Id, Value};
use kermanich_proto::{
    BoxFuture, Fault,
    approval::Approver,
    client::{Plan, Reply, Request},
    engine::Engine,
    exchange::Exchange,
    mode::Says,
    secrets,
};
use kermanich_store::{Batch, Commit, MemoryStore, Snapshot, Store, TooOld};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::Relaxed},
    },
};
use tokio::{sync::mpsc, task::JoinSet};

pub const START: u64 = 1_770_000_000_000;

pub fn paused<F: Future>(f: F) -> F::Output {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().unwrap();
    rt.block_on(f)
}

/// A store that stops working at one chosen write, just before or just after it.
pub struct Fuse {
    store: Arc<dyn Store>,
    /// Writes left before the end.
    left: AtomicI64,
    /// The last write still lands, but nobody hears so.
    after: AtomicBool,
    pub blown: AtomicBool,
    pub commits: Arc<AtomicU64>,
}
impl Store for Fuse {
    fn commit(&self, b: Batch) -> Commit<'_> {
        Box::pin(async move {
            if self.blown.load(Relaxed) {
                return std::future::pending().await;
            }
            let last = self.left.fetch_sub(1, Relaxed) == 1;
            if !last || self.after.load(Relaxed) {
                let r = self.store.commit(b).await;
                if !last {
                    self.commits.fetch_add(u64::from(r.is_ok()), Relaxed);
                    return r;
                }
            }
            self.blown.store(true, Relaxed);
            std::future::pending().await
        })
    }
    fn snapshot(&self) -> Arc<dyn Snapshot> {
        self.store.snapshot()
    }
    fn confirmed(&self) -> kermanich_store::Confirmed<'_> {
        match self.blown.load(Relaxed) {
            true => Box::pin(std::future::pending()),
            false => self.store.confirmed(),
        }
    }
    fn watch(&self, from: u64) -> Result<mpsc::Receiver<kermanich_store::Change>, TooOld> {
        self.store.watch(from)
    }
}

pub struct FakeCourier {
    pub there: Mutex<BTreeSet<secrets::VersionRef>>,
    /// Keys for tokens: version, and when it was made.
    pub keys: Mutex<Vec<(u32, u64)>>,
    pub now: AtomicU64,
    pub values: Mutex<Vec<Vec<u8>>>,
    /// What `Use` answers, by secret.
    pub used: Mutex<BTreeMap<Id, Vec<(String, secrets::Hidden)>>>,
    /// What OpenBao says about tests. `None`: it does not answer.
    pub mode: Mutex<Option<Says>>,
    /// OpenBao is not the active one here, so it never says for sure that something is gone.
    pub standby: std::sync::atomic::AtomicBool,
}
impl Default for FakeCourier {
    fn default() -> FakeCourier {
        let keys = Mutex::new(vec![(1, 0)]);
        FakeCourier {
            there: Mutex::default(),
            values: Mutex::default(),
            used: Mutex::default(),
            keys,
            now: AtomicU64::new(0),
            mode: Mutex::new(Some(Says::Production)),
            standby: Default::default(),
        }
    }
}
impl FakeCourier {
    fn keys(&self) -> secrets::Reply {
        let one = |&(version, made): &(u32, u64)| secrets::TokenKey {
            version,
            made,
            id: format!("id{version}"),
            n: "n".into(),
            e: "AQAB".into(),
        };
        secrets::Reply::TokenKeys(self.keys.lock().unwrap().iter().map(one).collect())
    }
}
/// What outsiders can read.
#[derive(Default)]
pub struct Published(pub Mutex<BTreeMap<String, String>>);
impl crate::issuer::Reader for Published {
    fn read<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Vec<u8>, String>> {
        let r = self.0.lock().unwrap().get(url).map(|t| t.clone().into_bytes());
        Box::pin(async { r.ok_or_else(|| "answers 404".into()) })
    }
}
impl Courier for FakeCourier {
    fn ask(&self, r: secrets::Request) -> BoxFuture<'_, Result<secrets::Reply, Fault>> {
        Box::pin(async move {
            let mut there = self.there.lock().unwrap();
            Ok(match r {
                secrets::Request::Generate { what, .. } => {
                    there.insert(what);
                    secrets::Reply::Ok
                }
                secrets::Request::Store { what, keys } => {
                    there.insert(what);
                    self.values.lock().unwrap().extend(keys.iter().map(|k| k.1.reveal().to_vec()));
                    secrets::Reply::Ok
                }
                secrets::Request::Forget { what, .. } => {
                    there.retain(|x| !what.contains(x));
                    secrets::Reply::Ok
                }
                secrets::Request::Exists { what } => match there.contains(&what) {
                    false if self.standby.load(std::sync::atomic::Ordering::SeqCst) => {
                        return Err(Fault::new("NotSure", "only the active OpenBao can say it"));
                    }
                    is => secrets::Reply::Exists(is),
                },
                secrets::Request::TokenKeys => self.keys(),
                secrets::Request::NewTokenKey => {
                    let mut k = self.keys.lock().unwrap();
                    let (version, made) =
                        (k.last().map_or(1, |k| k.0) + 1, self.now.load(std::sync::atomic::Ordering::SeqCst));
                    k.push((version, made));
                    drop(k);
                    self.keys()
                }
                secrets::Request::Use { what, .. } => {
                    let used = self.used.lock().unwrap();
                    secrets::Reply::Values(used.get(&what.secret).cloned().unwrap_or_default())
                }
                secrets::Request::DropTokenKeys { before } => {
                    self.keys.lock().unwrap().retain(|k| k.0 >= before);
                    self.keys()
                }
                secrets::Request::Mode => match self.mode.lock().unwrap().clone() {
                    Some(s) => secrets::Reply::Mode(s),
                    None => return Err(Fault::new("Unreachable", "OpenBao does not answer")),
                },
                _ => return Err(Fault::new("Forbidden", "not for the core")),
            })
        })
    }
}

/// What Git would find. Tests put looks into it.
#[derive(Default)]
pub struct FakeSources(pub Mutex<Vec<Look>>);
impl Sources for FakeSources {
    fn look<'a>(&'a self, _: &'a [Applied]) -> BoxFuture<'a, Vec<Look>> {
        Box::pin(async { std::mem::take(&mut *self.0.lock().unwrap()) })
    }
}

type Others = (Arc<dyn Exchange>, Arc<dyn Pins>, Arc<dyn Sources>);
/// What survives a crash.
#[derive(Clone)]
pub struct Machine {
    pub store: MemoryStore,
    pub world: World,
    pub engines: Vec<(&'static str, Arc<dyn Engine>)>,
    /// Folder with the sockets of others.
    pub remote: Option<std::path::PathBuf>,
    pub courier: Arc<FakeCourier>,
    pub published: Arc<Published>,
    pub outward: Arc<alerts::Outside>,
    pub crew: Arc<upkeep::Crew3>,
    pub provider: Arc<signin::Outside>,
    pub controllers: Arc<power::Controllers>,
    pub sources: Arc<FakeSources>,
    pub installation: String,
    /// State repository and the repositories with pins.
    pub others: Option<Others>,
    pub off: Vec<Protection>,
    pub commits: Arc<AtomicU64>,
    /// Instead of `store`, for measurements.
    pub disk: Option<Arc<dyn Store>>,
    /// What `installation.yaml` and the machines say about tests.
    pub says: Says,
}
/// One life of the program.
pub struct Core {
    pub api: Arc<Api>,
    pub db: Db,
    pub driver: Arc<Driver>,
    pub planner: Arc<Planner>,
    pub links: Links,
    pub fuse: Arc<Fuse>,
    pub tasks: JoinSet<()>,
}
impl Core {
    /// As in an installation from before networks began closed.
    pub async fn open_network(&self) {
        let mut tx = self.db.tx("test");
        tx.begin_open();
        self.db.commit(tx).await.unwrap();
    }
}
impl Machine {
    pub fn new(seed: u64) -> Machine {
        Machine {
            store: MemoryStore::of_format(kermanich_proto::version::FORMAT),
            world: World::simulated(START, seed),
            engines: vec![],
            remote: None,
            courier: Arc::default(),
            published: Arc::default(),
            outward: Arc::default(),
            crew: Arc::default(),
            provider: Arc::default(),
            controllers: Arc::default(),
            sources: Arc::default(),
            installation: "e2e".into(),
            others: None,
            off: vec![],
            commits: Arc::default(),
            disk: None,
            says: Says::Production,
        }
    }
    /// An installation for tests, as `kermanich setup --test` makes one.
    pub async fn for_tests(seed: u64) -> Machine {
        let m = Machine { says: Says::Test, ..Machine::new(seed) };
        *m.courier.mode.lock().unwrap() = Some(Says::Test);
        m.identity("test-01-02").await;
        m
    }
    pub async fn identity(&self, i: &str) {
        let db = Db::new(Arc::new(self.store.clone()), self.world.clone());
        db.upgrade().await.unwrap();
        let mut tx = db.tx("core");
        tx.identity(i);
        db.commit(tx).await.unwrap();
    }
    /// Starts the program. It dies at write number `fuse`.
    pub fn start(&self, fuse: i64, after: bool) -> Core {
        let fuse = Arc::new(Fuse {
            store: self.disk.clone().unwrap_or_else(|| Arc::new(self.store.clone())),
            left: AtomicI64::new(fuse),
            after: AtomicBool::new(after),
            blown: AtomicBool::new(false),
            commits: self.commits.clone(),
        });
        let db = Db::new(fuse.clone(), self.world.clone()).with_mode(self.says.clone());
        let (nodes, wakes) = Nodes::new();
        let c = Context {
            db: db.clone(),
            installation: self.installation.clone(),
            nodes: nodes.clone(),
            courier: self.courier.clone(),
            authorities: Default::default(),
            up_since: self.world.now(),
        };
        let mut engines = Engines::default();
        builtin::install(&mut engines, &c);
        self.engines.iter().for_each(|(p, e)| engines.add(p, e.clone()));
        self.remote.iter().for_each(|p| engines.remote(p));
        let engines = Arc::new(engines);
        let placements = Arc::new(PlacementFile::new(None));
        let planner = Arc::new(Planner::new(db.clone(), engines.clone(), &self.installation));
        let own = OwnStore { db: db.clone(), me: self.installation.clone() };
        let (exchange, pins, sources) =
            self.others.clone().unwrap_or_else(|| (Arc::new(own), Arc::new(NoPins), self.sources.clone()));
        let syncer = Arc::new(Syncer::new(db.clone(), planner.clone(), sources));
        let mut driver = Driver::new(db.clone(), engines.clone(), &self.installation, placements.clone());
        driver.off = self.off.clone();
        let mut tasks = JoinSet::new();
        let driver = Arc::new(driver);
        let d = driver.clone();
        tasks.spawn(async move { drop(d.run(wakes).await) });
        tasks.spawn(crate::clock::run(c.clone()));
        tasks.spawn(crate::patch::run(planner.clone()));
        let alone = self.others.is_none();
        let promoter = Arc::new(Promoter::new(c.clone(), syncer.clone(), exchange, pins, alone));
        tasks.spawn(crate::clock::run_workflows(c.clone(), Some(promoter.clone())));
        tasks.spawn(crate::clock::promote(promoter.clone()));
        let signin = crate::signin::SignIn::new(c.clone(), self.provider.clone());
        let alerts = crate::alerts::Alerts::new(c.clone(), self.outward.clone());
        let upkeep = crate::upkeep::Upkeep::new(c.clone(), self.crew.clone());
        let u = upkeep.clone();
        tasks.spawn(async move { u.run().await });
        let a = alerts.clone();
        tasks.spawn(async move { a.run().await });
        let power = crate::power::Power::new(c.clone(), self.controllers.clone());
        let p = power.clone();
        tasks.spawn(async move { p.run().await });
        let links = Links {
            db: db.clone(),
            nodes,
            engines,
            placements,
            installation: self.installation.clone(),
            history: String::new(),
        };
        Core {
            driver,
            api: Arc::new(Api {
                c: c.clone(),
                planner: planner.clone(),
                syncer,
                promoter: Some(promoter),
                archive: None,
                reader: self.published.clone(),
                alerts,
                upkeep,
                signin,
                power,
            }),
            db,
            planner,
            links,
            fuse,
            tasks,
        }
    }
    pub fn run(&self) -> Core {
        self.start(i64::MAX, false)
    }
}
pub type Tree = BTreeMap<String, Vec<u8>>;
pub fn load(files: &Tree, target: &str) -> Result<kermanich_file::Loaded, String> {
    let files: kermanich_file::Files = files.clone().into_iter().collect();
    match kermanich_file::load(target, &mut |_: Option<&str>| Ok(files.clone())) {
        kermanich_file::Read::Complete(l) => Ok(l),
        kermanich_file::Read::Broken(e) => Err(format!("{e:?}")),
        kermanich_file::Read::Unreadable(e) => Err(e),
    }
}
impl Core {
    pub async fn apply(&self, files: &Tree, target: &str) -> Result<Plan, Refusal> {
        self.planner.apply(&load(files, target).expect("the test files are valid"), &from(target), None).await
    }
    pub async fn ask(&self, r: Request) -> Result<Reply, Fault> {
        let (tx, _rx) = mpsc::channel(100);
        self.api.answer("test", r, &tx).await
    }
    /// Signs with a software key, as a person would with `kermanich approve`.
    pub async fn approve(&self, id: &str) -> Result<Reply, Fault> {
        let key = approver_key();
        if self.db.view().rows::<crate::db::ApproverRow>("").is_empty() {
            let a = Approver {
                name: "ann".into(),
                key: kermanich_sign::Public::from_key(&key).line(),
                namespaces: vec!["/".into()],
                hardware: false,
            };
            self.api.add_approver("root", a).await?;
        }
        let Reply::Approval(content) = self.ask(Request::Approval { id: id.into() }).await? else { panic!() };
        let signature = kermanich_sign::sign(&content, kermanich_proto::approval::NAMESPACE, &key);
        self.ask(Request::Approve { content, signature }).await
    }
    pub async fn status(&self) -> Value {
        match self.ask(Request::Status).await {
            Ok(Reply::Status(v)) => v,
            x => panic!("{x:?}"),
        }
    }
    pub async fn settled(&self) -> bool {
        self.status().await.get("settled") == Some(&Value::Bool(true))
    }
}
pub fn approver_key() -> ed25519_dalek::SigningKey {
    ed25519_dalek::SigningKey::from_bytes(&[9; 32])
}
pub fn from(target: &str) -> From {
    From { repository: String::new(), folder: target.into(), commit: "c".into(), by: String::new() }
}
pub const TARGET: &str = "01k9x3m7q2v8r4t6w0y1z5abcd";
pub fn target_id() -> Id {
    Id::parse(TARGET).unwrap()
}
