//! An engine in another program. Every way in which it can fail becomes "not known", never "absent".
//!
//! The trait has calls without `async`; they block on the socket. `Backend` runs them on a thread
//! for that, so use an engine only through `Backend`.
use kermanich_model::{Id, Object, PlanLine};
use kermanich_proto::{
    BoxFuture, Fault,
    cloud::{AdoptRequest, AdoptResult, Inventory, Look, MissingRight},
    engine::{
        Engine, Found, Manifest, Next, Outcome, Perform, PlanInput, Reading, Reply, Request, Step, Subject,
    },
    wire,
};
use std::{collections::HashMap, path::PathBuf, sync::Mutex, time::Duration};
use tokio::{
    net::UnixStream,
    runtime::Handle,
    time::{Instant, timeout},
};

/// `Next` and `Check` have no network, so this is already generous.
const THINK: Duration = Duration::from_secs(1);
const PLAN: Duration = Duration::from_secs(30);
const READ: Duration = Duration::from_secs(60);
/// Questions about a whole account wait for their place in the budget.
const ACCOUNT: Duration = Duration::from_secs(3600);
/// An object that ends its engine this often is left alone until its spec changes, apart from one
/// try in an hour: the engine may have been repaired.
const CRASHES: u32 = 5;
const PARKED: Duration = Duration::from_secs(3600);
const MAX_STATE: usize = 64 << 10;

pub struct Remote {
    path: PathBuf,
    handle: Handle,
    crashes: Mutex<HashMap<(Id, u64), (u32, Instant)>>,
}
impl Remote {
    /// Must be called inside a tokio runtime.
    pub fn new(path: PathBuf) -> Remote {
        Remote { path, handle: Handle::current(), crashes: Mutex::default() }
    }
    async fn ask(&self, r: Request, limit: Duration) -> Result<Reply, Fault> {
        timeout(limit, wire::call(&self.path, &r)).await.unwrap_or_else(|_| {
            Err(Fault::new("Timeout", format!("the engine did not answer within {} s", limit.as_secs())))
        })
    }
    /// Asks about one object and counts how often the engine broke on it.
    async fn about(&self, o: &Object, r: Request, limit: Duration) -> Result<Reply, Fault> {
        let key = (o.id.clone(), o.spec_version);
        if self
            .crashes
            .lock()
            .unwrap()
            .get(&key)
            .is_some_and(|(n, at)| *n >= CRASHES && at.elapsed() < PARKED)
        {
            let text = format!("the engine stopped {CRASHES} times while it worked on this object");
            return Err(
                Fault::new("EngineCrashes", text).fix("look at the log of the engine, or change the object")
            );
        }
        let got = self.ask(r, limit).await;
        let mut all = self.crashes.lock().unwrap();
        match &got {
            Err(f) if f.code == "Interrupted" || f.code == "Timeout" => {
                let n = all.get(&key).map_or(0, |x| x.0) + 1;
                all.insert(key, (n, Instant::now()));
            }
            Err(f) if f.code == "Unreachable" => {}
            _ => {
                all.remove(&key);
            }
        }
        got
    }
    pub async fn decide(&self, s: &Subject) -> Result<Next, Fault> {
        match self.about(&s.object, Request::Next(Box::new(s.clone())), THINK).await? {
            Reply::Next(n) if wire::encode(&n.engine_state).is_ok_and(|b| b.len() <= MAX_STATE) => Ok(*n),
            Reply::Next(_) => Err(Fault::new("StateTooLarge", "the engine wants to keep more than 64 KiB")),
            _ => Err(strange()),
        }
    }
    pub async fn manifest(&self) -> Result<Manifest, Fault> {
        match self.ask(Request::Describe, THINK).await? {
            Reply::Manifest(m) => Ok(m),
            _ => Err(strange()),
        }
    }
}
fn strange() -> Fault {
    Fault::new("BadAnswer", "the engine gave an answer that does not fit the question")
}
impl Engine for Remote {
    fn describe(&self) -> Manifest {
        self.handle.block_on(self.manifest()).unwrap_or(Manifest {
            name: "unreachable".into(),
            version: String::new(),
            types: vec![],
            child_kinds: vec![],
            needs_network: false,
            in_cloud: false,
        })
    }
    fn check(&self, o: &Object) -> Vec<Fault> {
        match self.handle.block_on(self.about(o, Request::Check(Box::new(o.clone())), THINK)) {
            Ok(Reply::Faults(f)) => f,
            Ok(_) => vec![strange()],
            Err(f) => vec![f],
        }
    }
    /// `Backend` uses `decide`, which can say that there was no decision.
    fn next(&self, s: &Subject) -> Next {
        self.handle.block_on(self.decide(s)).unwrap_or_else(|f| Next {
            step: Step::Wait { seconds: 5, why: f.text },
            engine_state: s.object.engine_state.clone(),
            status: s.object.status.clone(),
            connection: None,
            drift: vec![],
        })
    }
    fn read<'a>(&'a self, s: &'a Subject) -> BoxFuture<'a, Reading> {
        Box::pin(async move {
            match self.about(&s.object, Request::Read(Box::new(s.clone())), READ).await {
                Ok(Reply::Reading(r)) => r,
                Ok(_) => Reading::CannotTell { why: strange().text },
                Err(f) => Reading::CannotTell { why: f.text },
            }
        })
    }
    fn plan<'a>(&'a self, i: &'a PlanInput) -> BoxFuture<'a, Result<Vec<PlanLine>, Fault>> {
        Box::pin(async move {
            match self.ask(Request::Plan(Box::new(i.clone())), PLAN).await? {
                Reply::Plan(p) => Ok(p),
                _ => Err(strange()),
            }
        })
    }
    fn perform<'a>(&'a self, p: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            // Nobody listens: then nothing was sent, and that is certain.
            if let Err(e) = UnixStream::connect(&self.path).await {
                let text = format!("cannot reach the engine at {}: {e}", self.path.display());
                return Outcome::Refused { fault: Fault::new("Unreachable", text), permanent: false };
            }
            let limit = Duration::from_secs(u64::from(p.call.longest_seconds) + 5);
            match self.about(&p.subject.object, Request::Perform(Box::new(p.clone())), limit).await {
                Ok(Reply::Outcome(o)) => o,
                Ok(_) => Outcome::Unclear { why: strange().text },
                Err(f) => Outcome::Unclear { why: f.text },
            }
        })
    }
    fn find<'a>(&'a self, p: &'a Perform) -> BoxFuture<'a, Result<Vec<Found>, Fault>> {
        Box::pin(async move {
            match self.ask(Request::Find(Box::new(p.clone())), READ).await? {
                Reply::Found(f) => Ok(f),
                _ => Err(strange()),
            }
        })
    }
    fn marked<'a>(&'a self, l: &'a Look) -> BoxFuture<'a, Result<Vec<Found>, Fault>> {
        Box::pin(async move {
            match self.ask(Request::Marked(Box::new(l.clone())), ACCOUNT).await? {
                Reply::Found(f) => Ok(f),
                _ => Err(strange()),
            }
        })
    }
    fn inventory<'a>(&'a self, l: &'a Look) -> BoxFuture<'a, Result<Inventory, Fault>> {
        Box::pin(async move {
            match self.ask(Request::Inventory(Box::new(l.clone())), ACCOUNT).await? {
                Reply::Inventory(i) => Ok(i),
                _ => Err(strange()),
            }
        })
    }
    fn adopt<'a>(&'a self, a: &'a AdoptRequest) -> BoxFuture<'a, Result<AdoptResult, Fault>> {
        Box::pin(async move {
            match self.ask(Request::Adopt(Box::new(a.clone())), ACCOUNT).await? {
                Reply::Adopted(a) => Ok(*a),
                _ => Err(strange()),
            }
        })
    }
    fn rights<'a>(&'a self, l: &'a Look) -> BoxFuture<'a, Result<Vec<MissingRight>, Fault>> {
        Box::pin(async move {
            match self.ask(Request::Rights(Box::new(l.clone())), ACCOUNT).await? {
                Reply::Rights(r) => Ok(r),
                _ => Err(strange()),
            }
        })
    }
    fn list<'a>(&'a self, installation: &'a str) -> BoxFuture<'a, Result<Vec<Found>, Fault>> {
        Box::pin(async move {
            match self.ask(Request::List(installation.into()), READ).await? {
                Reply::Found(f) => Ok(f),
                _ => Err(strange()),
            }
        })
    }
}
