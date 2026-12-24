//! Who works on which kind. Built-in controllers and engines in other programs look the same here.
use crate::{
    cloud::{budget::Budgets, lend::Lend},
    gate::Pass,
    remote::Remote,
    world::World,
};
use kermanich_model::{Id, Object, PlanLine};
use kermanich_proto::{
    Fault,
    cloud::{AdoptResult, Place, Role},
    engine::{Engine, Found, Manifest, Next, Outcome, Perform, PlanInput, Reading, Subject, TypeInfo},
};
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};
use tokio::sync::Semaphore;

pub struct Backend {
    pub engine: Arc<dyn Engine>,
    remote: Option<Arc<Remote>>,
    /// Works on our own store: never throttled, and always read afresh.
    pub local: bool,
    manifest: Mutex<Option<Arc<Manifest>>>,
    /// Calls at once.
    pub slots: Semaphore,
    /// Nothing is called before this time.
    quiet_until: AtomicU64,
    lend: Lend,
}
impl Backend {
    fn new(engine: Arc<dyn Engine>, remote: Option<Arc<Remote>>, local: bool, lend: Lend) -> Backend {
        Backend {
            engine,
            remote,
            local,
            manifest: Mutex::default(),
            slots: Semaphore::new(10),
            quiet_until: AtomicU64::new(0),
            lend,
        }
    }
    pub async fn manifest(&self) -> Result<Arc<Manifest>, Fault> {
        if let Some(m) = &*self.manifest.lock().unwrap() {
            return Ok(m.clone());
        }
        let m = Arc::new(match &self.remote {
            Some(r) => r.manifest().await?,
            None => self.engine.describe(),
        });
        *self.manifest.lock().unwrap() = Some(m.clone());
        Ok(m)
    }
    pub async fn info(&self, kind: &str) -> Result<TypeInfo, Fault> {
        let m = self.manifest().await?;
        m.types.iter().find(|t| t.kind == kind).cloned().ok_or_else(|| {
            Fault::new("KindNotServed", format!("the engine {} does not know {kind}", m.name))
                .fix("install a version of the engine that does")
        })
    }
    /// The calls without network. An engine in another program may keep the thread waiting.
    async fn aside<T: Send + 'static>(&self, f: impl FnOnce(&dyn Engine) -> T + Send + 'static) -> T {
        if self.remote.is_none() {
            return f(&*self.engine);
        }
        let e = self.engine.clone();
        tokio::task::spawn_blocking(move || f(&*e)).await.expect("an engine call panicked")
    }
    /// An error is an engine that did not decide, so it has seen neither answers nor operations.
    pub async fn next(&self, s: Subject) -> Result<Next, Fault> {
        match &self.remote {
            Some(r) => r.decide(&s).await,
            None => Ok(self.engine.next(&s)),
        }
    }
    pub async fn check(&self, o: Object) -> Vec<Fault> {
        self.aside(move |e| e.check(&o)).await
    }
    pub async fn read(&self, s: &Subject) -> Reading {
        let _slot = if self.local { None } else { self.slots.acquire().await.ok() };
        match self.with_rights(s, Role::Reader, "").await {
            Ok(Some(s)) => self.engine.read(&s).await,
            Ok(None) => self.engine.read(s).await,
            Err(f) => Reading::CannotTell { why: f.text },
        }
    }
    /// The same subject with a credential, if its object lives in a cloud.
    async fn with_rights(&self, s: &Subject, role: Role, reason: &str) -> Result<Option<Subject>, Fault> {
        if s.cloud.is_none() {
            return Ok(None);
        }
        let mut s = s.clone();
        if let Some(c) = &mut s.cloud {
            self.lend.fill(c, role, reason).await?;
        }
        Ok(Some(s))
    }
    /// Needs a pass, which only the gate can give.
    pub async fn carry_out(&self, p: &Perform, _: &Pass) -> Outcome {
        let s = match self.with_rights(&p.subject, Role::Writer, &p.token).await {
            Ok(None) => return Engine::perform(&*self.engine, p).await,
            Ok(Some(s)) => s,
            // Nothing has left, and that is certain.
            Err(fault) => return Outcome::Refused { fault, permanent: false },
        };
        Engine::perform(&*self.engine, &Perform { subject: s, ..p.clone() }).await
    }
    pub async fn find(&self, p: &Perform) -> Result<Vec<Found>, Fault> {
        match self.with_rights(&p.subject, Role::Reader, "").await? {
            Some(s) => self.engine.find(&Perform { subject: s, ..p.clone() }).await,
            None => self.engine.find(p).await,
        }
    }
    pub async fn plan(&self, i: &PlanInput) -> Result<Vec<PlanLine>, Fault> {
        self.engine.plan(i).await
    }
    pub fn slow_down(&self, world: &World, seconds: u32) {
        self.quiet_until.fetch_max(world.now() + u64::from(seconds) * 1000, Ordering::Relaxed);
    }
    pub fn quiet_for(&self, world: &World) -> u64 {
        self.quiet_until.load(Ordering::Relaxed).saturating_sub(world.now())
    }
}

/// By the publisher in the name of the definition: `postgres/Postgres` belongs to `postgres`.
#[derive(Default)]
pub struct Engines {
    by_kind: BTreeMap<String, Arc<Backend>>,
    by_publisher: BTreeMap<String, Arc<Backend>>,
    pub lend: Lend,
    budgets: OnceLock<Budgets>,
    /// When each object of a cloud was last read. In memory only.
    pub looks: Mutex<HashMap<Id, u64>>,
    /// What an import has read so far, so that one that was cut off can go on.
    pub adopted: Mutex<Adopted>,
    /// Who the members of the core are now. The gate asks before a machine goes.
    pub nodes: OnceLock<Arc<crate::link::Nodes>>,
    /// The gate asks with it whether this is an installation for tests.
    pub context: OnceLock<crate::builtin::Context>,
}
type Adopted = BTreeMap<(Place, String, String), (AdoptResult, Instant)>;
impl Engines {
    /// Empty: nobody can tell.
    pub fn cores(&self) -> Vec<kermanich_proto::node::CoreAt> {
        self.nodes.get().map(|n| n.cores()).unwrap_or_default()
    }
    pub fn local(&mut self, kind: &str, e: Arc<dyn Engine>) {
        self.by_kind.insert(kind.into(), Arc::new(Backend::new(e, None, true, self.lend.clone())));
    }
    /// An engine in this process that acts outside.
    pub fn add(&mut self, publisher: &str, e: Arc<dyn Engine>) {
        self.by_publisher.insert(publisher.into(), Arc::new(Backend::new(e, None, false, self.lend.clone())));
    }
    /// Engines that listen at `<folder>/<publisher>.sock`.
    pub fn remote(&mut self, folder: &Path) {
        let packages = kermanich_types::packages();
        let own = kermanich_types::all().values().filter_map(|d| d.name.split_once('/')).map(|x| x.0);
        let all = own.filter(|p| *p != "core").chain(packages.iter().map(|p| p.head.publisher.as_str()));
        for publisher in all {
            if !self.by_publisher.contains_key(publisher) {
                let r = Arc::new(Remote::new(folder.join(format!("{publisher}.sock"))));
                self.by_publisher.insert(
                    publisher.into(),
                    Arc::new(Backend::new(r.clone(), Some(r), false, self.lend.clone())),
                );
            }
        }
    }
    /// Engines in programs of their own that run here, or did: a socket is there.
    pub fn installed(&self) -> impl Iterator<Item = (&String, &Arc<Remote>)> {
        let all = self.by_publisher.iter().filter_map(|(p, b)| Some((p, b.remote.as_ref()?)));
        all.filter(|(_, r)| r.is_there())
    }
    pub fn set_budgets(&self, b: Budgets) {
        let _ = self.budgets.set(b);
    }
    pub fn budgets(&self) -> Option<&Budgets> {
        self.budgets.get()
    }
    pub fn of_cloud(&self, cloud: &str) -> Option<&Arc<Backend>> {
        self.by_publisher.get(cloud)
    }
    /// Engines that act outside.
    pub fn outside(&self) -> impl Iterator<Item = &Arc<Backend>> {
        self.by_publisher.values()
    }
    pub fn of(&self, kind: &str) -> Result<&Arc<Backend>, Fault> {
        let publisher = kermanich_types::get(kind).and_then(|d| d.name.split_once('/')).map(|x| x.0);
        self.by_kind
            .get(kind)
            .or_else(|| self.by_publisher.get(publisher?))
            .ok_or_else(|| Fault::new("NoEngine", format!("no engine is installed for {kind}")))
    }
}
