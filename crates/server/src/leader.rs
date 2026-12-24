//! Everything that only the leader does: the driver, Git, the conversations with nodes and people.
//!
//! All of it is made anew for each term and dropped with it, so nothing that an earlier leader
//! remembered can act later. Its writes carry the term, and the store refuses them from then on.
use crate::{files::Watch, github, members, others};
use kermanich_control::{
    alerts::{self, Alerts},
    api::Api,
    archive::{self, Archive},
    builtin::{self, Context},
    clock,
    cloud::{budget::Budgets, lend, sweep},
    courier::{PlacementFile, Socket},
    db::Db,
    driver::Driver,
    engines::Engines,
    link::{Links, Nodes},
    loss,
    plan::Planner,
    power,
    promote::Promoter,
    sync::Syncer,
    upkeep,
    world::World,
};
use kermanich_gitsync::GitSources;
use kermanich_proto::{BoxFuture, secrets::Sealed};
use kermanich_store::DiskStore;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;

#[derive(Clone)]
pub struct Places {
    pub run: PathBuf,
    pub data: PathBuf,
    pub etc: PathBuf,
    pub installation: String,
    /// What the file of the installation says about tests.
    pub mode: kermanich_proto::mode::Says,
    /// Of this member.
    pub name: String,
    /// What the courier of this machine decides from. One for the whole program, so that an older picture
    /// never replaces a newer one.
    pub placements: Arc<PlacementFile>,
    pub budgets: Budgets,
    /// The old part of the audit log.
    pub archive: Arc<Archive>,
}
/// What the doors need of the one who leads.
pub struct Crown {
    pub api: Arc<Api>,
    pub links: Links,
    /// Keys on their way to new members, by the hash of the token, and until when. Only here: they are encrypted
    /// for one machine, and must not be found in a backup later all the same.
    pub given: Mutex<BTreeMap<String, (u64, Box<Sealed>)>>,
}
struct Parts {
    crown: Arc<Crown>,
    driver: Arc<Driver>,
    engines: Arc<Engines>,
    syncer: Arc<Syncer>,
    context: Context,
    /// Only the leader speaks to other installations.
    promoter: Option<Arc<Promoter>>,
    github: Option<github::Work>,
    files: Option<Watch>,
    wakes: tokio::sync::mpsc::UnboundedReceiver<kermanich_model::Id>,
}

/// What `state.yaml` asks for. Without it no commit may be applied, because it may ask for reviews.
pub fn outside(at: &Places, db: &Db) -> Result<(Option<github::GitHub>, others::Others), String> {
    let hub = github::read(&at.etc, db, &at.installation)?;
    let opens = hub.as_ref().map(|h| h.opens());
    Ok((hub, others::others(&at.etc, &at.data, &at.installation, db, opens)?))
}
fn build(store: &DiskStore, at: &Places, term: Option<u64>) -> Result<Parts, String> {
    let world = World::real();
    let db = Db::new(Arc::new(store.clone()), world.clone()).with_mode(at.mode.clone());
    let db = term.map_or(db.clone(), |t| db.at_term(t));
    let (nodes, wakes) = Nodes::new();
    let c = Context {
        db: db.clone(),
        installation: at.installation.clone(),
        nodes: nodes.clone(),
        courier: Arc::new(Socket(at.run.join("courier.sock"))),
        authorities: Default::default(),
        up_since: world.now(),
    };
    let mut engines = Engines::default();
    builtin::install(&mut engines, &c);
    engines.remote(&at.run.join("engines"));
    engines.lend.from(Arc::new(lend::Socket(at.run.join("broker.sock"))), world.clone());
    engines.set_budgets(at.budgets.clone());
    let engines = Arc::new(engines);
    let placements = at.placements.clone();
    placements.update(&db.view()).map_err(|e| format!("cannot write the placement table: {e}"))?;
    let planner = Arc::new(Planner::new(db.clone(), engines.clone(), &at.installation));
    let sources = GitSources::new(at.etc.join("sources.yaml"), at.data.join("git"));
    let syncer = Arc::new(Syncer::new(db.clone(), planner.clone(), Arc::new(sources)));
    let (mut hub_work, mut promoter, mut files) = (None, None, None);
    if term.is_some() {
        let trouble = match outside(at, &db) {
            Ok((hub, (alone, exchange, pins))) => {
                let p = Arc::new(Promoter::new(c.clone(), syncer.clone(), exchange, pins, alone));
                hub_work = hub.map(|h| h.join(&c, &syncer, &p));
                promoter = Some(p);
                None
            }
            Err(why) => Some(why),
        };
        let mut w = Watch::new(db.clone(), syncer.clone(), at, trouble);
        w.look();
        files = Some(w);
    }
    let context = c.clone();
    let crew = Public(Some(store.clone()), std::time::Instant::now());
    let upkeep = upkeep::Upkeep::new(c.clone(), Arc::new(crew));
    let alerts = Alerts::new(c.clone(), Arc::new(Public(Some(store.clone()), std::time::Instant::now())));
    let web = Arc::new(Public(None, std::time::Instant::now()));
    let api = Arc::new(Api {
        signin: kermanich_control::signin::SignIn::new(c.clone(), web),
        power: power::Power::new(c.clone(), Arc::new(Public(Some(store.clone()), std::time::Instant::now()))),
        c,
        planner,
        syncer: syncer.clone(),
        promoter: promoter.clone(),
        archive: Some(at.archive.clone()),
        reader: Arc::new(Public(None, std::time::Instant::now())),
        alerts,
        upkeep,
    });
    let driver = Arc::new(Driver::new(db.clone(), engines.clone(), &at.installation, placements.clone()));
    let history = store.history().map_or_else(String::new, |h| h.to_string());
    let links = Links {
        db,
        nodes,
        engines: engines.clone(),
        placements,
        installation: at.installation.clone(),
        history,
    };
    let crown = Arc::new(Crown { api, links, given: Mutex::default() });
    Ok(Parts { crown, driver, engines, syncer, context, promoter, github: hub_work, files, wakes })
}
/// Everybody outside. With the store it also knows which members are silent, seen from this moment on.
struct Public(Option<DiskStore>, std::time::Instant);
impl kermanich_control::signin::Outward for Public {
    fn call<'a>(
        &'a self,
        method: &'a str,
        url: &'a str,
        headers: Vec<(&'static str, kermanich_proto::secrets::Hidden)>,
        body: kermanich_proto::secrets::Hidden,
    ) -> BoxFuture<'a, Result<(u16, Vec<u8>), String>> {
        Box::pin(async move {
            let headers: Vec<(&str, &str)> = headers
                .iter()
                .map(|h| (h.0, std::str::from_utf8(h.1.reveal()).unwrap_or_default()))
                .collect();
            kermanich_github::call(method, url, &headers, body.reveal().to_vec(), 1 << 20).await
        })
    }
}
impl alerts::Outward for Public {
    fn call<'a>(
        &'a self,
        method: &'a str,
        url: &'a str,
        id: &'a str,
        body: Vec<u8>,
    ) -> BoxFuture<'a, Result<u16, String>> {
        Box::pin(async move {
            let mut headers = vec![];
            if !body.is_empty() {
                headers.extend([("content-type", "application/json"), ("idempotency-key", id)]);
            }
            // Nobody needs the answer, and a small one is no mistake.
            kermanich_github::call(method, url, &headers, body, 1 << 20).await.map(|a| a.0)
        })
    }
    fn mail<'a>(&'a self, m: &'a kermanich_github::mail::Mail) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(kermanich_github::mail::send(m))
    }
    fn silent(&self) -> Vec<alerts::Silent> {
        let Some(store) = &self.0 else { return vec![] };
        let since = self.1.elapsed().as_millis() as u64;
        let ago = |a: Option<(u64, Duration)>| a.map_or(since, |a| a.1.as_millis() as u64);
        let all = store.members().into_iter().filter(|m| m.id != store.id());
        all.map(|m| (m.place.name, ago(m.applied))).filter(|m| m.1 > 30_000).collect()
    }
}
impl upkeep::Crew for Public {
    fn members(&self) -> Vec<upkeep::Member> {
        let Some(store) = &self.0 else { return vec![] };
        let since = self.1.elapsed().as_millis() as u64;
        let one = |m: kermanich_store::MemberState| upkeep::Member {
            name: m.place.name,
            votes: m.voter,
            leads: m.leads,
            silent_ms: m.applied.map_or(since, |a| a.1.as_millis() as u64),
        };
        store.members().into_iter().map(one).collect()
    }
    fn hand_over(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let Some(store) = &self.0 else { return };
            if let Err(e) = store.hand_over().await {
                eprintln!("no other member takes the lead: {e:?}");
            }
        })
    }
}
impl power::Outward for Public {
    fn call<'a>(
        &'a self,
        method: &'a str,
        url: &'a str,
        pin: Option<&'a str>,
        headers: Vec<(&'static str, kermanich_proto::secrets::Hidden)>,
        body: Vec<u8>,
    ) -> BoxFuture<'a, Result<(u16, Vec<u8>), String>> {
        Box::pin(async move {
            let headers: Vec<(&str, &str)> = headers
                .iter()
                .map(|h| (h.0, std::str::from_utf8(h.1.reveal()).unwrap_or_default()))
                .collect();
            kermanich_github::controller(method, url, pin, &headers, body).await
        })
    }
    fn certificate<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(kermanich_github::certificate(url))
    }
    fn members(&self) -> Vec<power::Member> {
        let all = self.0.iter().flat_map(|s| s.members());
        all.map(|m| power::Member {
            address: m.place.address.parse::<std::net::SocketAddr>().ok().map(|a| a.ip()),
            name: m.place.name,
        })
        .collect()
    }
    fn boot(&self) -> String {
        let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id");
        id.unwrap_or_default().trim().to_owned()
    }
}
impl kermanich_control::issuer::Reader for Public {
    fn read<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Vec<u8>, String>> {
        Box::pin(kermanich_github::read_public(url))
    }
}
/// Every member keeps the table, because a node may ask the courier on any of their machines. The leader
/// writes it before it needs a delivery. The others follow a moment later, and a node asks again.
pub async fn keep_placements(store: DiskStore, at: Places) {
    use kermanich_store::Store as _;
    let mut last = 0;
    loop {
        let now = store.snapshot();
        if now.revision() != last {
            last = now.revision();
            let (placements, view) = (at.placements.clone(), kermanich_control::db::View::of(now));
            let done = tokio::task::spawn_blocking(move || placements.update(&view)).await;
            if let Ok(Err(e)) = done {
                eprintln!("core: cannot write the placement table: {e}");
                last = 0;
            }
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

/// Answers questions from what this member has, and cannot change anything.
pub fn reader(store: &DiskStore, at: &Places) -> Result<Arc<Api>, String> {
    build(store, at, None).map(|p| p.crown.api.clone())
}

/// Leads whenever the store says so. Returns only when the program has to stop.
pub async fn reign(store: &DiskStore, at: &Places, crown: watch::Sender<Option<Arc<Crown>>>) -> String {
    let mut leading = store.leading();
    loop {
        if let Some(why) = store.stopped() {
            return format!("the store has stopped: {why}");
        }
        let me = leading.borrow_and_update().me;
        if let Some(term) = me {
            let p = match build(store, at, Some(term)) {
                Ok(p) => p,
                Err(why) => return why,
            };
            eprintln!("core: this member leads, in term {term}");
            p.crown.links.nodes.set_cores(members::cores(&store.members()));
            let db = p.crown.links.db.clone();
            // Before anybody can ask for work. Whoever lost the lead meanwhile tries again as a follower.
            tokio::select! {
                r = after_restore(&db, &at.data) => if let Err(why) = r { return why },
                _ = leading.wait_for(|l| l.me != Some(term)) => continue,
            }
            crown.send_replace(Some(p.crown.clone()));
            if kermanich_control::backup::held(&db.view()).is_some() {
                eprintln!(
                    "core: restored from a backup. Nothing is touched until `kermanich backup release`"
                );
                tokio::select! {
                    () = released(&db) => eprintln!("core: released"),
                    () = async {
                        kermanich_control::backup::look_for_secrets(&db, &*p.context.courier).await;
                        std::future::pending::<()>().await
                    } => {}
                    () = tell_cores(store, &p.crown) => {}
                    _ = leading.wait_for(|l| l.me != Some(term)) => {}
                }
                crown.send_replace(None);
                continue;
            }
            let strays = sweep::run(db.clone(), p.engines.clone(), at.installation.clone());
            let nodes = p.crown.links.nodes.clone();
            tokio::select! {
                why = p.driver.run(p.wakes) => eprintln!("core: the driver ended: {why}"),
                r = loss::watch(db, nodes) => {
                    eprintln!("core: the watch over nodes ended: {}", r.err().map_or_else(String::new, |e| e.to_string()));
                }
                () = async { p.syncer.run().await } => {}
                () = async { match p.files { Some(w) => w.run(at).await, None => std::future::pending().await } } => {
                    eprintln!("core: state.yaml is readable now, so everything is built again");
                }
                () = async { match p.github { Some(w) => w.run().await, None => std::future::pending().await } } => {}
                () = p.crown.api.alerts.run() => {}
                () = p.crown.api.upkeep.run() => {}
                () = p.crown.api.power.run() => {}
                () = kermanich_control::histories::run(p.context.clone()) => {}
                () = clock::run(p.context.clone()) => {}
                () = kermanich_control::patch::run(p.crown.api.planner.clone()) => {}
                () = clock::run_workflows(p.context.clone(), p.promoter.clone()) => {}
                () = async { match p.promoter.clone() { Some(x) => clock::promote(x).await, None => std::future::pending().await } } => {}
                _ = strays => {}
                () = tell_cores(store, &p.crown) => {}
                () = trim_audit(store, &p.crown.links.db, &at.archive) => {}
                _ = leading.wait_for(|l| l.me != Some(term)) => {}
            }
            crown.send_replace(None);
            eprintln!("core: this member does not lead any more");
            // The store may need a moment to notice what the driver was told.
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        }
        tokio::select! {
            r = leading.changed() => if r.is_err() { return "the store has closed".into() },
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
    }
}

/// `kermanich setup --restore` leaves this file next to the store. The row goes to all members that come
/// later, and the file goes once the row is safe.
async fn after_restore(db: &Db, data: &std::path::Path) -> Result<(), String> {
    let p = data.join("restored.json");
    let text = match std::fs::read(&p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("cannot read {}: {e}", p.display())),
    };
    let from = serde_json::from_slice(&text).map_err(|e| format!("{}: {e}", p.display()))?;
    kermanich_control::backup::hold(db, &from).await.map_err(|f| f.text)?;
    std::fs::remove_file(&p).map_err(|e| format!("cannot remove {}: {e}", p.display()))
}
async fn released(db: &Db) {
    while kermanich_control::backup::held(&db.view()).is_some() {
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}
/// Old audit entries leave the table after every member that can be reached has applied them.
async fn trim_audit(store: &DiskStore, db: &Db, archive: &Archive) {
    loop {
        tokio::time::sleep(Duration::from_secs(600)).await;
        let has = |revision| {
            store
                .members()
                .iter()
                .all(|m| m.applied.is_some_and(|(r, _)| r >= revision) || m.id == store.id())
        };
        if let Err(e) = archive::trim(db, archive, has).await {
            eprintln!("core: old audit entries stay for now: {e:?}");
        }
    }
}

/// Nodes keep the list, and dial the next one when a member has gone.
async fn tell_cores(store: &DiskStore, crown: &Crown) {
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        crown.links.nodes.set_cores(members::cores(&store.members()));
    }
}
