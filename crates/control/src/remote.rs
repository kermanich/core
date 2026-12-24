//! An engine in another program. Every way in which it can fail becomes "not known", never "absent".
//!
//! The trait has calls without `async`; they block on the socket. `Backend` runs them on a thread
//! for that, so use an engine only through `Backend`.
use crate::words;
use kermanich_model::{Id, Object, PlanLine};
use kermanich_proto::{
    BoxFuture, Fault,
    cloud::{AdoptRequest, AdoptResult, Bill, Inventory, Look, MissingRight, Price, Quote},
    engine::{
        Engine, Found, Manifest, Next, Outcome, Perform, PlanInput, Reading, Reply, Request, Step, Subject,
    },
    proof::{Vouch, Vouched},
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
/// `Subject::copied_from`: an engine that does not know it would make an empty database.
const COPIES_SINCE: u32 = 3;
const OLDEST: u32 = 2;
const MAX_STATE: usize = 64 << 10;

pub struct Remote {
    path: PathBuf,
    handle: Handle,
    crashes: Mutex<HashMap<(Id, u64), (u32, Instant)>>,
    /// How many questions in a row it left without an answer, and when one was tried last.
    silent: Mutex<(u32, Instant)>,
    /// The newest format that it said it reads, and when.
    reads: Mutex<Option<(u32, Instant)>>,
}
/// After so many, a plan for hundreds of objects does not wait for each of them again.
const SILENT: u32 = 3;
const TRY_AGAIN: Duration = Duration::from_secs(30);
impl Remote {
    /// Must be called inside a tokio runtime.
    pub fn new(path: PathBuf) -> Remote {
        Remote {
            path,
            handle: Handle::current(),
            crashes: Mutex::default(),
            silent: Mutex::new((0, Instant::now())),
            reads: Mutex::default(),
        }
    }
    pub fn is_there(&self) -> bool {
        self.path.exists()
    }
    async fn ask(&self, r: Request, limit: Duration) -> Result<Reply, Fault> {
        timeout(limit, wire::call(&self.path, &r)).await.unwrap_or_else(|_| {
            Err(Fault::new("Timeout", format!("the engine did not answer within {} s", limit.as_secs())))
        })
    }
    /// For questions that change nothing, so that "not asked" and "not known" are the same.
    async fn read_only(&self, r: Request, limit: Duration) -> Result<Reply, Fault> {
        {
            let mut s = self.silent.lock().unwrap();
            if s.0 >= SILENT {
                if s.1.elapsed() < TRY_AGAIN {
                    return Err(Fault::new("Timeout", "the engine has not answered for a while"));
                }
                s.1 = Instant::now();
            }
        }
        let got = self.ask(r, limit).await;
        let mut s = self.silent.lock().unwrap();
        *s = match &got {
            Err(f) if f.code == "Timeout" => (s.0.saturating_add(1), Instant::now()),
            _ => (0, s.1),
        };
        got
    }
    /// The newest format that this engine reads. It may be replaced without the core, so the answer does not count for
    /// long.
    pub async fn format(&self) -> Result<u32, Fault> {
        if let Some((f, _)) = self.reads.lock().unwrap().filter(|x| x.1.elapsed() < TRY_AGAIN) {
            return Ok(f);
        }
        let f = self.manifest().await?.program.format;
        *self.reads.lock().unwrap() = Some((f, Instant::now()));
        Ok(f)
    }
    /// An older engine drops a field that it does not know and does something else than what is written there.
    async fn understands(&self, o: &Object, copied: bool) -> Result<(), Fault> {
        let word = |format| {
            let of_spec = words::in_spec(format, &o.kind, &o.spec).map(|w| w.1);
            of_spec.or_else(|| (copied && format < COPIES_SINCE).then(|| "a copy of a capture".into()))
        };
        // The lists do not tell 1 and 2 apart, so an object without a newer word needs no question.
        if word(OLDEST).is_none() {
            return Ok(());
        }
        let Some(word) = word(self.format().await?) else { return Ok(()) };
        let text = format!("the engine for {} is older than this core and does not know {word}", o.kind);
        Err(Fault::new("EngineTooOld", text).fix("install the engine of this release"))
    }
    /// Asks about one object and counts how often the engine broke on it.
    async fn about(&self, o: &Object, r: Request, limit: Duration) -> Result<Reply, Fault> {
        self.understands(o, matches!(&r, Request::Next(s) if s.copied_from.is_some())).await?;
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
        let got = match r {
            Request::Read(_) => self.read_only(r, limit).await,
            r => self.ask(r, limit).await,
        };
        let mut all = self.crashes.lock().unwrap();
        match &got {
            Err(f) if f.code == "Interrupted" => {
                let n = all.get(&key).map_or(0, |x| x.0) + 1;
                all.insert(key, (n, Instant::now()));
            }
            // Slow is not broken. The ordinary, growing pause is enough.
            Err(f) if f.code == "Unreachable" || f.code == "Timeout" => {}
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
            program: Default::default(),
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
            engine_state: s.object.engine_state.clone(),
            status: s.object.status.clone(),
            ..Next::new(Step::Wait { seconds: 5, why: f.text })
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
            match self.read_only(Request::Plan(Box::new(i.clone())), PLAN).await? {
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
    fn prices<'a>(&'a self, q: &'a Quote) -> BoxFuture<'a, Result<Vec<Price>, Fault>> {
        Box::pin(async move {
            match self.ask(Request::Prices(Box::new(q.clone())), ACCOUNT).await? {
                Reply::Prices(p) if p.len() == q.objects.len() => Ok(p),
                _ => Err(strange()),
            }
        })
    }
    fn vouch<'a>(&'a self, q: &'a Vouch) -> BoxFuture<'a, Vouched> {
        Box::pin(async move {
            match self.ask(Request::Vouch(Box::new(q.clone())), READ).await {
                Ok(Reply::Vouched(v)) => v,
                Ok(_) => Vouched::Unclear(strange().text),
                Err(f) => Vouched::Unclear(f.text),
            }
        })
    }
    fn bill<'a>(&'a self, l: &'a Look, days: u32) -> BoxFuture<'a, Result<Bill, Fault>> {
        Box::pin(async move {
            match self.ask(Request::Bill(Box::new(l.clone()), days), ACCOUNT).await? {
                Reply::Bill(b) => Ok(b),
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

#[cfg(test)]
mod tests {
    use super::*;
    use kermanich_model::Value;
    /// It takes connections and says nothing, as a program does that hangs.
    #[test]
    fn a_silent_engine_is_not_asked_for_every_object() {
        let rt =
            tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().unwrap();
        rt.block_on(async {
            let path = std::env::temp_dir().join(format!("kermanich-silent-{}.sock", std::process::id()));
            let _ = std::fs::remove_file(&path);
            let l = tokio::net::UnixListener::bind(&path).unwrap();
            let held = tokio::spawn(async move {
                let mut all = vec![];
                while let Ok(c) = l.accept().await {
                    all.push(c);
                }
            });
            let r = Remote::new(path.clone());
            let start = Instant::now();
            for _ in 0..200 {
                assert_eq!(r.read_only(Request::Describe, READ).await.unwrap_err().code, "Timeout");
            }
            assert!(start.elapsed() < READ * 4, "{:?}", start.elapsed());
            // Nobody has to ask it for what every engine knows. For a word that came with format 3 somebody has to,
            // also when the newest format is a later one.
            let volume = |spec: Vec<(&str, Value)>| {
                let id = || kermanich_model::Id::from_parts(1, 1);
                crate::db::new_object(id(), "Volume", id(), "x", Value::map(spec), 0)
            };
            let size = || ("size", Value::from("1Gi"));
            r.understands(&volume(vec![size()]), false).await.unwrap();
            let backup = Value::map([("every", "1h".into()), ("keep", "1d".into())]);
            let new = volume(vec![size(), ("backup", backup)]);
            assert_eq!(r.understands(&new, false).await.unwrap_err().code, "Timeout");
            // After a while it is tried again.
            tokio::time::sleep(TRY_AGAIN).await;
            let start = Instant::now();
            let _ = r.read_only(Request::Describe, READ).await;
            assert!(start.elapsed() >= READ);
            held.abort();
            let _ = std::fs::remove_file(&path);
        });
    }
}
