//! The whole core in one thread with a simulated clock: a store that survives, and a program
//! around it that can be killed between any two writes.
mod again;
mod alerts;
mod archive;
mod backups;
pub(crate) mod before;
mod capture;
mod ceph;
mod changes;
mod ci;
mod cloud;
mod cluster;
mod console;
mod contract;
mod entry;
mod jobs;
mod leaders;
mod limits;
mod live;
mod locked;
mod look;
mod mode;
mod moving;
mod names;
mod newcomers;
mod newer;
mod node;
mod origin;
mod own;
mod patch;
mod people;
mod pool;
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
mod unfinished;
mod updates;
mod upkeep;
mod ups;
mod waits;
mod words;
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

/// Of the store of a test. `compat/run.sh` lets all of them run on one that programs from before may still get back.
pub fn format() -> u32 {
    let said = std::env::var("KERM_TEST_FORMAT").ok().map(|f| f.parse().unwrap());
    said.unwrap_or(kermanich_proto::version::FORMAT)
}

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
    /// It cannot make or use keys.
    pub shut: AtomicBool,
    /// For certificates.
    pub clock: Option<World>,
    /// Real ones, because an authority checks what they sign.
    pub pairs: Mutex<BTreeMap<secrets::VersionRef, secrets::Hidden>>,
    pub values: Mutex<Vec<Vec<u8>>>,
    /// What a person has stored.
    pub stored: Mutex<BTreeMap<secrets::VersionRef, Vec<(String, secrets::Hidden)>>>,
    /// Which version was made from which.
    pub copied: Mutex<BTreeMap<secrets::VersionRef, secrets::VersionRef>>,
    /// What `Use` answers, by secret.
    pub used: Mutex<BTreeMap<Id, Vec<(String, secrets::Hidden)>>>,
    /// What OpenBao says about tests. `None`: it does not answer.
    pub mode: Mutex<Option<Says>>,
    /// OpenBao is not the active one here, so it never says for sure that something is gone.
    pub standby: AtomicBool,
    /// The store, for the table from which the real one decides.
    pub store: Mutex<Option<Db>>,
}
impl Default for FakeCourier {
    fn default() -> FakeCourier {
        let keys = Mutex::new(vec![(1, 0)]);
        FakeCourier {
            there: Mutex::default(),
            values: Mutex::default(),
            stored: Mutex::default(),
            used: Mutex::default(),
            copied: Mutex::default(),
            keys,
            now: AtomicU64::new(0),
            shut: AtomicBool::new(false),
            clock: None,
            pairs: Mutex::default(),
            mode: Mutex::new(Some(Says::Production)),
            standby: AtomicBool::new(false),
            store: Mutex::default(),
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
                    there.insert(what.clone());
                    self.values.lock().unwrap().extend(keys.iter().map(|k| k.1.reveal().to_vec()));
                    self.stored.lock().unwrap().insert(what, keys);
                    secrets::Reply::Ok
                }
                secrets::Request::Copy { from, to } => {
                    if !there.contains(&from) {
                        return Err(Fault::new("NotStored", "it has no value"));
                    }
                    there.insert(to.clone());
                    self.copied.lock().unwrap().insert(to, from);
                    secrets::Reply::Ok
                }
                secrets::Request::Forget { what, permit } => {
                    if permit.is_empty() {
                        return Err(Fault::new("Refused", "deleting a version needs a permit"));
                    }
                    // As the real one does it: nothing goes that somebody may still have.
                    if let Some(db) = &*self.store.lock().unwrap() {
                        let p = crate::courier::placements(&db.view());
                        let of_copies = p.copies.iter().flat_map(|c| &c.secrets);
                        if let Some(v) =
                            of_copies.chain(p.uses.iter().map(|u| &u.1)).find(|v| what.contains(v))
                        {
                            let text = format!("version {} of {} is still in use", v.version, v.secret);
                            return Err(Fault::new("InUse", text));
                        }
                    }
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
                // The value says which one it is.
                secrets::Request::Show { what } => match there.contains(&what) {
                    true => secrets::Reply::Values(vec![(
                        "word".into(),
                        secrets::Hidden::new(what.secret.to_string().into_bytes()),
                    )]),
                    false => return Err(Fault::new("NotStored", "it has no value")),
                },
                secrets::Request::Use { what, .. } => {
                    let used = self.used.lock().unwrap();
                    let stored = || self.stored.lock().unwrap().get(&what).cloned();
                    secrets::Reply::Values(
                        used.get(&what.secret).cloned().or_else(stored).unwrap_or_default(),
                    )
                }
                secrets::Request::DropTokenKeys { before } => {
                    self.keys.lock().unwrap().retain(|k| k.0 >= before);
                    self.keys()
                }
                _ if self.shut.load(Relaxed) => return Err(Fault::new("Sealed", "OpenBao is sealed")),
                secrets::Request::KeyPair { what, purpose } => {
                    let mut pairs = self.pairs.lock().unwrap();
                    let new = || kermanich_courier::keys::fresh(purpose).unwrap().remove(0).1;
                    let key = pairs.entry(what.clone()).or_insert_with(new);
                    there.insert(what);
                    secrets::Reply::Public(kermanich_courier::keys::public(key)?)
                }
                secrets::Request::CheckPage { what, name, .. } => {
                    let now = std::time::Duration::from_millis(self.clock.as_ref().map_or(0, World::now));
                    let stored = self.stored.lock().unwrap();
                    secrets::Reply::Page(kermanich_courier::brought::check(&stored[&what], &name, now)?)
                }
                secrets::Request::Mac { what, algorithm, text, .. } => {
                    let stored = self.stored.lock().unwrap();
                    secrets::Reply::Mac(kermanich_courier::keys::mac(&stored[&what], &algorithm, &text)?)
                }
                secrets::Request::SignAs { what, text } => {
                    let pairs = self.pairs.lock().unwrap();
                    secrets::Reply::Signature(kermanich_courier::keys::sign(&pairs[&what], &text)?)
                }
                secrets::Request::SigningRequest { what, name } => {
                    let pairs = self.pairs.lock().unwrap();
                    secrets::Reply::SigningRequest(kermanich_courier::keys::request(&pairs[&what], &name)?)
                }
                secrets::Request::PageAuthority { what, only, .. } => {
                    let root = format!("root {}\n", what.version);
                    there.insert(what);
                    secrets::Reply::PageAuthority { root, only }
                }
                secrets::Request::SignPage { authority, what, hosts, days } => {
                    assert!(there.contains(&authority) && there.contains(&what), "a key is missing");
                    let from = self.clock.as_ref().map_or(0, World::now);
                    let chain = format!("{} by {}", hosts.join(" "), authority.version);
                    let until = from + u64::from(days) * 86_400_000;
                    secrets::Reply::Issued(secrets::Issued { chain, from, until })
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
    pub authorities: crate::builtin::certificate::Authorities,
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
        let world = World::simulated(START, seed);
        let courier = FakeCourier { clock: Some(world.clone()), ..FakeCourier::default() };
        Machine {
            store: MemoryStore::of_format(format()),
            world,
            engines: vec![],
            remote: None,
            courier: Arc::new(courier),
            published: Arc::default(),
            outward: Arc::default(),
            crew: Arc::default(),
            provider: Arc::default(),
            controllers: Arc::default(),
            sources: Arc::default(),
            installation: "e2e".into(),
            authorities: Default::default(),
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
        *self.courier.store.lock().unwrap() =
            Some(Db::new(fuse.store.clone(), self.world.clone()).with_mode(self.says.clone()));
        let c = Context {
            db: db.clone(),
            installation: self.installation.clone(),
            nodes: nodes.clone(),
            courier: self.courier.clone(),
            authorities: self.authorities.clone(),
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
        tasks.spawn(crate::histories::run(c.clone()));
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
