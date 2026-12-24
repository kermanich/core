//! The built-in controllers. They have the same interface as any engine: `read` collects what the
//! store knows, `next` is a pure function that names one step, and `perform` writes rows.
pub mod aws;
pub mod ceph;
pub mod certificate;
pub mod cloudflare;
pub mod config;
pub mod cron;
pub mod domain;
pub mod identity;
pub mod job;
pub mod moving;
pub mod newer;
pub mod own;
pub mod per_node;
pub mod place;
pub mod policy;
pub mod recipe;
pub mod route;
pub mod secret;
pub mod service;
pub mod stateful;
pub mod volume;
pub mod zone;

use crate::{
    courier::Courier,
    db::{Db, Tx, View, WriteError},
    engines::Engines,
    link::Nodes,
};
use kermanich_model::{Id, Loss, Object, PlanLine, State, Value};
use kermanich_proto::{
    BoxFuture, Fault,
    engine::{
        Again, Call, Connection, Effect, Engine, Found, Manifest, Next, Outcome, Perform, PlanInput, Reading,
        Step, Subject, TypeInfo,
    },
};
use serde::{Serialize, de::DeserializeOwned};
use std::{collections::BTreeMap, sync::Arc};

/// Kinds that a core takes care of itself. All others belong to an add-on, whose engine checks them too.
pub const KINDS: &[&str] = &[
    "Service",
    "StatefulService",
    "NodeService",
    "NetworkPolicy",
    "Job",
    "Config",
    "Identity",
    "Domain",
    "Authority",
    "Zone",
    "Bucket",
    "Entry",
    "Alert",
    "Telemetry",
    "Upkeep",
    "Route",
    "Secret",
    "Workflow",
    "TargetSet",
    "Promotion",
    "Volume",
    "NodeGroup",
    "TestPool",
];
pub fn is_workload(kind: &str) -> bool {
    matches!(kind, "Service" | "Job" | "StatefulService" | "NodeService")
}

/// What controllers work with.
#[derive(Clone)]
pub struct Context {
    pub db: Db,
    pub installation: String,
    pub nodes: Arc<Nodes>,
    pub courier: Arc<dyn Courier>,
    /// Who signs the certificates of public names.
    pub authorities: certificate::Authorities,
    /// When this program started. Deadlines do not run while nobody looks.
    pub up_since: u64,
}
pub fn install(engines: &mut Engines, c: &Context) {
    let _ = engines.nodes.set(c.nodes.clone());
    let _ = engines.context.set(c.clone());
    engines.local("Service", Arc::new(Local { c: c.clone(), k: service::Services }));
    engines.local("StatefulService", Arc::new(Local { c: c.clone(), k: stateful::Sets }));
    engines.local("NodeService", Arc::new(Local { c: c.clone(), k: per_node::PerNode }));
    engines.local("NetworkPolicy", Arc::new(Local { c: c.clone(), k: policy::Policies }));
    engines.local("Job", Arc::new(Local { c: c.clone(), k: job::Jobs }));
    engines.local("Config", Arc::new(Local { c: c.clone(), k: config::Configs }));
    engines.local("Identity", Arc::new(Local { c: c.clone(), k: identity::Identities }));
    engines.local("Domain", Arc::new(Local { c: c.clone(), k: domain::Domains }));
    engines.local("Zone", Arc::new(Local { c: c.clone(), k: zone::Zones }));
    engines.local("Authority", Arc::new(Local { c: c.clone(), k: domain::Authorities }));
    engines.local("Bucket", Arc::new(Local { c: c.clone(), k: aws::bucket::Buckets }));
    engines.local("Entry", Arc::new(Local { c: c.clone(), k: route::Entries }));
    engines.local("Alert", Arc::new(Local { c: c.clone(), k: route::Alerts }));
    engines.local("Telemetry", Arc::new(Local { c: c.clone(), k: route::Telemetries }));
    engines.local("Upkeep", Arc::new(Local { c: c.clone(), k: route::Upkeeps }));
    engines.local("Route", Arc::new(Local { c: c.clone(), k: route::Routes }));
    engines.local("Secret", Arc::new(Local { c: c.clone(), k: secret::Secrets }));
    engines.local("Workflow", Arc::new(Local { c: c.clone(), k: recipe::Recipes::<0> }));
    engines.local("TargetSet", Arc::new(Local { c: c.clone(), k: recipe::Recipes::<1> }));
    engines.local("Promotion", Arc::new(Local { c: c.clone(), k: recipe::Recipes::<2> }));
    engines.local("Volume", Arc::new(Local { c: c.clone(), k: volume::Volumes }));
    engines.local(crate::capture::KIND, Arc::new(Local { c: c.clone(), k: crate::capture::Captures }));
    engines.local(crate::pool::POOL, Arc::new(Local { c: c.clone(), k: crate::pool::TestPools }));
    engines.local(
        crate::pool::KIND,
        Arc::new(Local { c: c.clone(), k: crate::pool::environment::Environments }),
    );
    engines.local("NodeGroup", Arc::new(Local { c: c.clone(), k: aws::group::Groups }));
}

/// The part that differs between controllers.
pub trait Controller: Send + Sync + 'static {
    const KIND: &'static str;
    /// Kinds that it may create.
    const CHILDREN: &'static [&'static str] = &[];
    /// What `next` needs to know. It is the reading, so it can be printed and compared.
    type Seen: Serialize + DeserializeOwned + Send;
    fn look<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<Self::Seen, Reading>>;
    fn next(&self, s: &Subject, seen: Self::Seen) -> Next;
    fn act<'a>(&'a self, c: &'a Context, p: &'a Perform) -> BoxFuture<'a, Outcome>;
}
struct Local<K> {
    c: Context,
    k: K,
}
impl<K: Controller> Engine for Local<K> {
    fn describe(&self) -> Manifest {
        let t = TypeInfo {
            kind: K::KIND.into(),
            classes: vec![],
            longest_call_seconds: 0,
            listing_delay_seconds: 0,
            maturity: None,
        };
        Manifest {
            name: "core".into(),
            version: kermanich_proto::version::NAME.into(),
            types: vec![t],
            child_kinds: K::CHILDREN.iter().map(|k| (*k).into()).collect(),
            needs_network: false,
            in_cloud: false,
            program: kermanich_proto::version::Program::this(),
        }
    }
    fn check(&self, _: &Object) -> Vec<Fault> {
        vec![] // The plan checks base resources itself.
    }
    fn next(&self, s: &Subject) -> Next {
        match &s.reading {
            Some(Reading::Found { values, .. }) => match values.parse() {
                Ok(seen) => self.k.next(s, seen),
                Err(e) => next(s, Step::Failed(Fault::new("Bug", format!("unreadable state: {e}")))),
            },
            _ => next(s, Step::Wait { seconds: 5, why: "it has not been read yet".into() }),
        }
    }
    fn read<'a>(&'a self, s: &'a Subject) -> BoxFuture<'a, Reading> {
        Box::pin(async move {
            match self.k.look(&self.c, s).await {
                Ok(seen) => Reading::Found {
                    handle: s.object.id.to_string(),
                    values: Value::from_typed(&seen).expect("a reading is plain data"),
                },
                Err(r) => r,
            }
        })
    }
    fn plan<'a>(&'a self, _: &'a PlanInput) -> BoxFuture<'a, Result<Vec<PlanLine>, Fault>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn perform<'a>(&'a self, p: &'a Perform) -> BoxFuture<'a, Outcome> {
        self.k.act(&self.c, p)
    }
    /// Every step here can be repeated, so nobody ever has to look for one.
    fn find<'a>(&'a self, _: &'a Perform) -> BoxFuture<'a, Result<Vec<Found>, Fault>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn list<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<Vec<Found>, Fault>> {
        Box::pin(async { Ok(vec![]) })
    }
}

// ---- small helpers ----

pub fn retiring(s: &Subject) -> bool {
    s.object.state == State::Retiring
}
/// The step, with status and private state unchanged.
pub fn next(s: &Subject, step: Step) -> Next {
    Next { engine_state: s.object.engine_state.clone(), status: s.object.status.clone(), ..Next::new(step) }
}
pub fn wait(seconds: u64, why: impl Into<String>) -> Step {
    Step::Wait { seconds: seconds.clamp(1, 3600) as u32, why: why.into() }
}
/// A step of ours. All of them can be repeated without harm.
pub fn call(step: &str, effect: Effect, loss: Loss, request: Value) -> Step {
    Step::Call(Call {
        step: step.into(),
        effect,
        again: Again::Harmless,
        target: None,
        loss,
        longest_seconds: 60,
        request,
    })
}
pub fn change(step: &str, request: Value) -> Step {
    call(step, Effect::Change, Loss::Nothing, request)
}
pub fn done() -> Outcome {
    Outcome::Done { handle: None, reading: None }
}
pub fn refused(code: &str, text: impl Into<String>) -> Outcome {
    Outcome::Refused { fault: Fault::new(code, text), permanent: false }
}
/// The same, with what a person can do. It is tried again anyway.
pub fn refused_until(code: &str, text: impl Into<String>, fix: &str) -> Outcome {
    let fault = Fault::new(code, text).fix(format!("it goes on by itself once that has changed: {fix}"));
    Outcome::Refused { fault, permanent: false }
}
/// For a disk for volumes without room.
pub const MORE_DISK: &str =
    "give that machine a larger disk for volumes, or delete volumes there that nobody needs";
pub const MORE_MACHINES: &str =
    "`kermanich node list` shows what is free. Lower what is asked for, or add a machine";
pub fn one_role(keys: BTreeMap<String, Value>) -> Connection {
    Connection { roles: BTreeMap::from([("default".into(), keys)]), default_role: "default".into() }
}
pub fn set(v: &mut Value, key: &str, x: Value) {
    if !matches!(v, Value::Map(_)) {
        *v = Value::Map(BTreeMap::new());
    }
    if let Value::Map(m) = v {
        m.insert(key.into(), x);
    }
}
/// Writes what `f` adds. `f` runs again when somebody else was faster.
pub async fn write(c: &Context, mut f: impl FnMut(&View, &mut Tx) -> Result<(), Outcome> + Send) -> Outcome {
    for n in 0..20 {
        let v = c.db.view();
        let mut tx = c.db.tx("core");
        tx.urgent = true;
        if let Err(o) = f(&v, &mut tx) {
            return o;
        }
        match c.db.commit(tx).await {
            Ok(_) => return done(),
            Err(WriteError::Conflict(_)) => crate::world::sleep_ms(1 + c.db.world.below(1 << (n / 4))).await,
            Err(WriteError::Full) => return refused("DiskFull", "the disk of the core is nearly full"),
            Err(WriteError::TooLarge(why)) => return refused("TooLarge", &why),
            Err(e @ WriteError::TooNew(_)) => return refused("UpgradeNotFinished", e.to_string()),
            Err(e) => return Outcome::Unclear { why: e.to_string() },
        }
    }
    refused("Busy", "others changed the same things again and again")
}
pub fn ids(v: Option<&Value>) -> Vec<Id> {
    v.and_then(Value::as_list).unwrap_or_default().iter().filter_map(|i| Id::parse(i.as_text()?)).collect()
}
