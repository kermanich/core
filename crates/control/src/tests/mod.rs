//! The whole core in one thread with a simulated clock: a store that survives, and a program
//! around it that can be killed between any two writes.
mod cloud;
mod console;
mod contract;
mod jobs;
mod node;
mod shop;

use crate::{
    api::Api,
    builtin::{self, Context},
    courier::{Courier, PlacementFile},
    db::Db,
    driver::{Driver, Protection},
    engines::Engines,
    link::{Links, Nodes},
    plan::{From, Planner, Refusal},
    sources::{Applied, Look, Sources},
    sync::Syncer,
    world::World,
};
use kermanich_model::{Id, Value};
use kermanich_proto::{
    BoxFuture, Fault,
    client::{Plan, Reply, Request},
    engine::Engine,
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
    store: MemoryStore,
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
    fn watch(&self, from: u64) -> Result<mpsc::Receiver<kermanich_store::Change>, TooOld> {
        self.store.watch(from)
    }
}

#[derive(Default)]
pub struct FakeCourier {
    pub there: Mutex<BTreeSet<secrets::VersionRef>>,
    pub values: Mutex<Vec<Vec<u8>>>,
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
                secrets::Request::Exists { what } => secrets::Reply::Exists(there.contains(&what)),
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

/// What survives a crash.
#[derive(Clone)]
pub struct Machine {
    pub store: MemoryStore,
    pub world: World,
    pub engines: Vec<(&'static str, Arc<dyn Engine>)>,
    /// Folder with the sockets of others.
    pub remote: Option<std::path::PathBuf>,
    pub courier: Arc<FakeCourier>,
    pub sources: Arc<FakeSources>,
    pub off: Vec<Protection>,
    pub commits: Arc<AtomicU64>,
}
/// One life of the program.
pub struct Core {
    pub api: Arc<Api>,
    pub db: Db,
    pub planner: Arc<Planner>,
    pub links: Links,
    pub fuse: Arc<Fuse>,
    _tasks: JoinSet<()>,
}
impl Machine {
    pub fn new(seed: u64) -> Machine {
        Machine {
            store: MemoryStore::default(),
            world: World::simulated(START, seed),
            engines: vec![],
            remote: None,
            courier: Arc::default(),
            sources: Arc::default(),
            off: vec![],
            commits: Arc::default(),
        }
    }
    /// Starts the program. It dies at write number `fuse`.
    pub fn start(&self, fuse: i64, after: bool) -> Core {
        let fuse = Arc::new(Fuse {
            store: self.store.clone(),
            left: AtomicI64::new(fuse),
            after: AtomicBool::new(after),
            blown: AtomicBool::new(false),
            commits: self.commits.clone(),
        });
        let db = Db::new(fuse.clone(), self.world.clone());
        let (nodes, wakes) = Nodes::new();
        let c = Context {
            db: db.clone(),
            installation: "e2e".into(),
            nodes: nodes.clone(),
            courier: self.courier.clone(),
            up_since: self.world.now(),
        };
        let mut engines = Engines::default();
        builtin::install(&mut engines, &c);
        self.engines.iter().for_each(|(p, e)| engines.add(p, e.clone()));
        self.remote.iter().for_each(|p| engines.remote(p));
        let engines = Arc::new(engines);
        let placements = Arc::new(PlacementFile::new(None));
        let planner = Arc::new(Planner::new(db.clone(), engines.clone(), "e2e"));
        let syncer = Arc::new(Syncer::new(db.clone(), planner.clone(), self.sources.clone()));
        let mut driver = Driver::new(db.clone(), engines, "e2e", placements.clone());
        driver.off = self.off.clone();
        let mut tasks = JoinSet::new();
        tasks.spawn(async move { drop(Arc::new(driver).run(wakes).await) });
        let links = Links { db: db.clone(), nodes, placements, installation: "e2e".into() };
        Core {
            api: Arc::new(Api { c, planner: planner.clone(), syncer }),
            db,
            planner,
            links,
            fuse,
            _tasks: tasks,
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
pub fn from(target: &str) -> From {
    From { repository: String::new(), folder: target.into(), commit: "c".into(), by: String::new() }
}
pub const TARGET: &str = "01k9x3m7q2v8r4t6w0y1z5abcd";
pub fn target_id() -> Id {
    Id::parse(TARGET).unwrap()
}
