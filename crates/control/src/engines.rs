//! Who works on which kind. Built-in controllers and engines in other programs look the same here.
use crate::{remote::Remote, world::World};
use kermanich_model::{Object, PlanLine};
use kermanich_proto::{
    Fault,
    engine::{Engine, Manifest, Next, PlanInput, Reading, Subject, TypeInfo},
};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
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
}
impl Backend {
    fn new(engine: Arc<dyn Engine>, remote: Option<Arc<Remote>>, local: bool) -> Backend {
        Backend {
            engine,
            remote,
            local,
            manifest: Mutex::default(),
            slots: Semaphore::new(10),
            quiet_until: AtomicU64::new(0),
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
        self.engine.read(s).await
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
}
impl Engines {
    pub fn local(&mut self, kind: &str, e: Arc<dyn Engine>) {
        self.by_kind.insert(kind.into(), Arc::new(Backend::new(e, None, true)));
    }
    /// An engine in this process that acts outside.
    pub fn add(&mut self, publisher: &str, e: Arc<dyn Engine>) {
        self.by_publisher.insert(publisher.into(), Arc::new(Backend::new(e, None, false)));
    }
    /// Engines that listen at `<folder>/<publisher>.sock`.
    pub fn remote(&mut self, folder: &Path) {
        for d in kermanich_types::all().values() {
            let Some((publisher, _)) = d.name.split_once('/').filter(|(p, _)| *p != "core") else { continue };
            if !self.by_publisher.contains_key(publisher) {
                let r = Arc::new(Remote::new(folder.join(format!("{publisher}.sock"))));
                self.by_publisher.insert(publisher.into(), Arc::new(Backend::new(r.clone(), Some(r), false)));
            }
        }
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
