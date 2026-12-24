//! Typed rows over the generic store. Only this file knows table names, and only `Tx` writes.
//!
//! Every row remembers the revision it was read at. Writing it back succeeds only if nobody else
//! wrote it meanwhile, so no caller can forget the check.
use crate::{
    gate::{DeleteCounts, PERMIT_MS, Pass, Permit},
    loads::Loads,
    refs, words,
    world::World,
};
use kermanich_model::{Id, Object, PlanLine, State, Value};
use kermanich_proto::{
    Fault,
    approval::{Approver, Lost},
    change::{Asked, ClaimKind},
    client::AuditEntry,
    disk::CopyIs,
    engine::{Call, Connection, DoneStep},
    node::{Assignment, Hello, Mount, Phase, Trimmed, VolumeIs, VolumeWant},
    secrets::VersionRef,
    wire,
};
use kermanich_store::{Batch, CommitError, Condition, Key, Snapshot, Store, Table, Touched, Write};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::Ipv4Addr,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
};

const OBJECTS: Table = "objects";
const BY_NAME: Table = "by_name";
const BY_OWNER: Table = "by_owner";
/// The same as `by_owner`, the other way round.
const OWNED_BY: Table = "owned_by";
const OPERATIONS_OF: Table = "operations_of";
const BY_KIND: Table = "by_kind";
const BY_TARGET: Table = "by_target";
const USED_BY: Table = "used_by";
const COPY_OF: Table = "copy_of";
const BLOBS: Table = "blobs";
const AUDIT: Table = "audit";
const AUDIT_OF: Table = "audit_of";
const RUN_KEYS: Table = "run_keys";
const ADDRESSES: Table = "addresses";
const ROOM: Table = "room";
/// Changes with everything that takes something of a limit.
const LIMIT_USE: Table = "limit_use";
const ALL: usize = usize::MAX;

pub trait Row: Serialize + DeserializeOwned {
    const TABLE: Table;
    fn key(&self) -> String;
    fn rev(&mut self) -> &mut u64;
    /// A second key under which it can be found.
    fn index(&self) -> Option<(Table, String)> {
        None
    }
}
macro_rules! row {
    ($t:ty, $table:expr, $s:ident => $key:expr $(, $index:expr => $by:expr)?) => {
        impl Row for $t {
            const TABLE: Table = $table;
            fn key(&$s) -> String {
                $key
            }
            fn rev(&mut self) -> &mut u64 {
                &mut self.rev
            }
            $(fn index(&$s) -> Option<(Table, String)> {
                Some(($index, $by))
            })?
        }
    };
}

pub use crate::rollout::RolloutRow;

/// Left out of the row, so that a row without it stays as it was.
fn is_zero(n: &u64) -> bool {
    *n == 0
}
/// What the core itself remembers about driving one object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Work {
    #[serde(skip)]
    pub rev: u64,
    pub object: Id,
    /// Hash of the plan that last ordered something for this object.
    pub plan: String,
    pub surprise: bool,
    /// Outside identity.
    pub handle: Option<String>,
    /// The handle that vanished with its data, and that a person agreed to replace by an empty one.
    pub given_up: Option<String>,
    /// Started by a person, and not yet seen by a controller.
    pub operation: Option<String>,
    /// Steps finished since the spec last changed.
    pub done: Vec<DoneStep>,
    /// The outside thing that our own finished call has deleted. Readings can still show it.
    #[serde(default)]
    pub removed: Option<String>,
    pub connection: Option<Connection>,
    /// `Exact` lines that must be true once the object has settled.
    pub expected: Vec<PlanLine>,
    /// This version of the spec cannot work.
    pub failed: Option<(u64, Fault)>,
    /// The last version of the spec that was reached.
    #[serde(default)]
    pub settled: u64,
    /// A delete that somebody has to permit first. Until then the object is `Wanted`, and everything goes on as if
    /// nobody had ordered it: see `leave.rs`.
    #[serde(default)]
    pub waits: Option<Leave>,
    /// Only for an `Entry`: its `allow` would take many Routes out, so somebody has to permit that first.
    #[serde(default)]
    pub list: Option<Leave>,
    /// The plan that ordered the delete had too many, so a person has to permit this one, however long that takes. The
    /// gate counts only one hour, and time is no permit. Empty: it was not too many.
    #[serde(default)]
    pub over: String,
    /// Somebody has signed for everything that waits with this plan, before it was this one's turn. It counts until the
    /// delete begins, and goes with the order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed: Option<Signed>,
    /// When the order came that waits, and the last restore of the core if that was later. A signature for the whole plan
    /// must be younger, or one that was used after a backup would count once more in the core restored from it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub since: u64,
    /// Its delete began after the gate had let it. Releases before `leave.rs` began first and asked then.
    #[serde(default)]
    pub begun: bool,
    /// Its parts have got their order, and it goes after them without its engine: `pool::goes_with_its_disks`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub with_disks: bool,
}
/// What the question of this object will be, and who has said yes to exactly that.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Signed {
    pub plan: String,
    pub step: String,
    pub lost: Vec<Lost>,
    pub at: u64,
    pub by: String,
    /// Of an approver. Once nobody has it any more, this counts no more.
    pub key: String,
}
/// An order that has not begun.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Leave {
    pub plan: String,
    pub surprise: bool,
}
row!(Work, "work", self => self.object.to_string());
impl Work {
    pub fn new(object: Id) -> Work {
        Work {
            rev: 0,
            object,
            plan: String::new(),
            surprise: false,
            handle: None,
            given_up: None,
            operation: None,
            removed: None,
            done: vec![],
            connection: None,
            expected: vec![],
            failed: None,
            settled: 0,
            waits: None,
            list: None,
            over: String::new(),
            signed: None,
            since: 0,
            begun: false,
            with_disks: false,
        }
    }
    /// A new spec or a delete starts a new operation.
    pub fn restart(&mut self, plan: &str, surprise: bool) {
        (self.plan, self.surprise) = (plan.into(), surprise);
        self.done.clear();
        self.expected.clear();
        self.failed = None;
    }
    pub fn finish(&mut self, step: &str, at: u64) {
        self.done.retain(|d| d.step != step);
        self.done.push(DoneStep { step: step.into(), at });
    }
}

/// Written before an outside call and removed together with its result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Intent {
    #[serde(skip)]
    pub rev: u64,
    pub object: Id,
    pub call: Call,
    pub token: String,
    pub fresh_name: String,
    /// First attempt.
    pub at: u64,
    pub attempt: u32,
    /// The spec and handle of the first attempt: a repeat must be the same call.
    pub spec: Value,
    pub handle: Option<String>,
    pub why: String,
    /// Not to be tried again before.
    pub after: u64,
    /// Paths of drift that this call puts right. They count only when it has worked.
    #[serde(default)]
    pub corrects: Vec<String>,
    /// The last try was turned away in clear words, although an earlier one was accepted.
    #[serde(default)]
    pub refused: bool,
}
row!(Intent, "intents", self => self.object.to_string());

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum OpKind {
    /// The gate wants a person. `at` is when they permitted it.
    Permit {
        at: Option<u64>,
    },
    /// An operation that loses nothing.
    Plain,
    Question {
        code: String,
        question: String,
        answers: Vec<String>,
        answer: Option<String>,
    },
    /// Held by a person for a time. Blocks nothing else, and is respected by everything.
    Claim {
        kind: ClaimKind,
        value: u32,
        until: u64,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpRow {
    #[serde(skip)]
    pub rev: u64,
    pub id: String,
    pub object: Id,
    pub label: String,
    pub step: String,
    pub plan: String,
    pub loses: Vec<String>,
    pub reason: String,
    pub kind: OpKind,
    pub created: u64,
    /// Somebody asked for this operation of the definition. It begins when it is its turn.
    pub operation: bool,
    #[serde(default)]
    pub asked: Asked,
    #[serde(default)]
    pub input: Value,
    #[serde(default)]
    pub phase: kermanich_proto::change::Phase,
    #[serde(default)]
    pub ended: u64,
    #[serde(default)]
    pub result: String,
    /// As it is signed.
    #[serde(default)]
    pub lost: Vec<Lost>,
    #[serde(default)]
    pub signed_by: Vec<String>,
    /// The step that it permits has happened.
    #[serde(default)]
    pub used: bool,
}
row!(OpRow, "operations", self => self.id.clone(), OPERATIONS_OF => format!("{}/{}", self.object, self.id));
/// One that is over, by the time of its end.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DoneRow {
    #[serde(skip)]
    pub rev: u64,
    pub op: OpRow,
}
row!(DoneRow, "operations_done", self => format!("{:015}-{}", self.op.ended, self.op.id));
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApproverRow {
    #[serde(skip)]
    pub rev: u64,
    pub approver: Approver,
}
row!(crate::pulls::PullRow, "pulls", self => self.name());
row!(crate::pulls::KeptRow, "github", self => "github".to_owned());
row!(ApproverRow, "approvers", self => self.approver.name.clone());
/// A signature that has counted. It stays for ever.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsedRow {
    #[serde(skip)]
    pub rev: u64,
    pub key: String,
    pub at: u64,
    pub operation: String,
    pub by: String,
}
row!(UsedRow, "used_signatures", self => self.key.clone());
/// The same question about the same object always has the same ID.
pub fn op_id(object: &Id, step: &str, plan: &str) -> String {
    format!("op-{}", &Value::List(vec![object.as_str().into(), step.into(), plan.into()]).digest()[..8])
}

/// Something outside with our mark that its object does not know. It goes through the gate.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StrayRow {
    #[serde(skip)]
    pub rev: u64,
    pub object: Id,
    pub handle: String,
}
row!(StrayRow, "strays", self => format!("{}/{}", self.object, self.handle));
/// Plan of the delete of a stray. No plan from files ever has this form.
pub fn stray_plan(handle: &str) -> String {
    format!("stray {handle}")
}

/// Failures in a row and the next try. Objects without a row have none.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimerRow {
    #[serde(skip)]
    pub rev: u64,
    pub object: Id,
    pub due: u64,
    pub failures: u32,
}
row!(TimerRow, "timers", self => self.object.to_string());

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NamespaceRow {
    #[serde(skip)]
    pub rev: u64,
    pub id: Id,
    pub path: String,
    pub target: Id,
    /// No longer in the files. It goes with its last object.
    pub leaving: bool,
    /// Paths that it had before. Who signs for a loss has to be allowed for them as well: a move is
    /// an ordinary change and must not choose another approver.
    #[serde(default)]
    pub formerly: Vec<String>,
    /// The revision at which it was made, from the core. The ID comes from the files, so somebody can write the one
    /// of a namespace that is gone. 0: made by a release before this one.
    #[serde(default)]
    pub made_at: u64,
    /// The same in milliseconds, for people.
    #[serde(default)]
    pub since: u64,
}
row!(NamespaceRow, "namespaces", self => self.id.to_string());

/// What `sources.yaml` and `state.yaml` said on the member that led last. Each member has its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FilesRow {
    #[serde(skip)]
    pub rev: u64,
    pub member: String,
    /// File and digest.
    pub files: BTreeMap<String, String>,
}
row!(FilesRow, "member_files", self => "now".to_owned());

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SourceRow {
    #[serde(skip)]
    pub rev: u64,
    pub target: Id,
    pub repository: String,
    pub folder: String,
    pub commit: String,
    pub detached: bool,
    pub accept: Option<String>,
    pub at: u64,
    /// Numbers of the patches that lie over it. As long as there is one, no commit is applied: also if nobody can
    /// read them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub patches: Vec<u32>,
    /// Its files have to be applied once more, although the commit is the same.
    #[serde(default, skip_serializing_if = "is_false")]
    pub again: bool,
}
fn is_false(b: &bool) -> bool {
    !b
}
row!(SourceRow, "sources", self => self.target.to_string());

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DetachedRow {
    #[serde(skip)]
    pub rev: u64,
    pub object: Id,
    pub since: u64,
    pub commit: String,
}
row!(DetachedRow, "detached", self => self.object.to_string());

/// One ordered delete, kept for an hour to count them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeleteRow {
    #[serde(skip)]
    pub rev: u64,
    pub target: String,
    pub object: Id,
    pub at: u64,
}
row!(DeleteRow, "deletes", self => format!("{}/{}", self.target, self.object));

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NodeRow {
    #[serde(skip)]
    pub rev: u64,
    pub hello: Hello,
    /// When we first heard of the boot that it is in now. 0: it has not started again since we know it.
    #[serde(default)]
    pub booted: u64,
}
row!(NodeRow, "nodes", self => self.hello.node.to_string());

/// One copy of a program. Its template lies in `blobs` under workload and version.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CopyRow {
    #[serde(skip)]
    pub rev: u64,
    pub id: Id,
    pub workload: Id,
    pub version: String,
    pub node: Id,
    pub revision: u64,
    pub created: u64,
    /// Why it has to stop. Never set means: keep it.
    pub stop: Option<String>,
    /// What the node said last. `None`: nothing yet.
    pub phase: Option<Phase>,
    pub ready: bool,
    pub ready_since: u64,
    pub address: Option<Ipv4Addr>,
    pub restarts: u32,
    pub exit_code: Option<i32>,
    pub reason: String,
    pub text: String,
    pub last_output: String,
    pub cpu_milli: u64,
    pub memory: u64,
    pub volumes: Vec<Id>,
    pub secrets: Vec<VersionRef>,
    /// Jobs: the run and the attempt.
    pub run: Option<(Id, u32)>,
    pub env: Vec<(String, String)>,
    pub deadline_seconds: Option<u32>,
    /// The node had it and has it no more.
    pub lost: bool,
    /// Copies of a `StatefulService` only.
    #[serde(default)]
    pub slot: Option<Slot>,
    /// Whose name its certificates and tokens carry.
    #[serde(default)]
    pub identity: Option<Id>,
    /// For whom it may have tokens.
    #[serde(default)]
    pub audiences: Vec<String>,
    /// A node with fewer copies of this workload is there, so this one is replaced.
    #[serde(default)]
    pub moving: bool,
    /// Secrets that open the registries of its images, in whatever version they have.
    #[serde(default)]
    pub logins: Vec<Id>,
}
/// What stays when a numbered copy starts again or moves.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Slot {
    pub number: u32,
    /// `pg-0`
    pub name: String,
    pub address: Ipv4Addr,
    /// Its own disks, besides those of the template.
    pub mounts: Vec<Mount>,
}
row!(CopyRow, "copies", self => format!("{}/{}", self.workload, self.id));
impl CopyRow {
    pub fn is_over(&self) -> bool {
        self.phase == Some(Phase::Gone) || self.lost
    }
    /// A job that has ended. Only its output is still there: it takes no room and needs no secret.
    pub fn is_finished(&self) -> bool {
        self.phase == Some(Phase::Finished)
    }
    /// CPU and memory that it holds on its node. Every count of free room uses this.
    pub fn takes(&self) -> (u64, u64) {
        if self.is_over() || self.is_finished() { (0, 0) } else { (self.cpu_milli, self.memory) }
    }
    pub fn serves(&self) -> bool {
        self.stop.is_none() && self.phase == Some(Phase::Running) && self.ready && self.address.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VolumeRow {
    #[serde(skip)]
    pub rev: u64,
    pub volume: Id,
    pub node: Id,
    /// Rises with every new order.
    pub order: u64,
    pub want: VolumeWant,
    pub state: Option<(u64, VolumeIs)>,
    pub text: String,
    pub trashed_at: u64,
    /// The copy that may write.
    pub holder: Option<Id>,
    /// Opens the disk. Named here and not only in the order, so that an undelete finds it again. A disk from
    /// before has none and stays as it is.
    #[serde(default)]
    pub key: Option<VersionRef>,
    /// What the node says. `None`: it has not said it yet.
    #[serde(default)]
    pub encrypted: Option<bool>,
    /// When the snapshots on its node were made, in seconds, the oldest first. As the node said last.
    #[serde(default)]
    pub snapshots: Vec<u64>,
    /// When its node gave back the room of deleted files, and how much that was.
    #[serde(default)]
    pub trim: Option<Trimmed>,
    /// Only for a disk of the cloud or an image of Ceph. It can be on another machine later.
    #[serde(default)]
    pub cloud: Option<CloudDisk>,
    /// Its machine opens it for nobody until this capture or reset is over.
    #[serde(default)]
    pub closed_for: Option<Id>,
    /// What the machine says to that: nobody has it open.
    #[serde(default)]
    pub closed: Option<Id>,
    /// Disks of a test environment, with their marks, as LVM on the machine names them.
    #[serde(default)]
    pub copies: Option<Vec<CopyIs>>,
}
/// Where a disk of the cloud or an image of Ceph can go, and whether its machine may use it now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CloudDisk {
    /// It never leaves this zone. Empty for an image of Ceph.
    pub zone: String,
    /// The machine is told to let go of it. No copy starts with it until it is in use again.
    pub released: bool,
    /// The name of the Ceph cluster with the image. `None`: it is a disk of EBS.
    #[serde(default)]
    pub ceph: Option<String>,
}
row!(VolumeRow, "volumes", self => self.volume.to_string());

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunState {
    Active,
    Succeeded,
    Failed,
    /// We cannot know how it ended, and it must not run twice.
    Unknown,
    Skipped,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunRow {
    #[serde(skip)]
    pub rev: u64,
    pub id: Id,
    pub job: Id,
    /// `once:…`, `at:<time>` or `by:<id>`. Unique for the job.
    pub cause: String,
    pub state: RunState,
    pub attempt: u32,
    pub started: u64,
    pub ended: u64,
    pub retry_after: u64,
    pub parameters: Vec<(String, String)>,
    pub text: String,
    pub exit_code: Option<i32>,
    pub cancel: Option<String>,
}
row!(RunRow, "runs", self => format!("{}/{}", self.job, self.id));

row!(crate::rollout::RolloutRow, "rollouts", self => self.object.clone());
row!(crate::runs::WorkflowRow, "workflow_runs", self => if self.ended == 0 {
    format!("open/{}", self.id)
} else {
    format!("done/{}/{:015}-{}", self.object, self.ended, self.id)
});
/// A branch of the state repository, for an installation that has none.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExchangeRow {
    #[serde(skip)]
    pub rev: u64,
    pub branch: String,
    pub number: u64,
    pub files: kermanich_proto::exchange::Files,
    pub time: u64,
}
row!(ExchangeRow, "exchange", self => self.branch.clone());
/// Since when the targets of a request are healthy without a break.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WatchRow {
    #[serde(skip)]
    pub rev: u64,
    pub key: String,
    pub since: u64,
}
row!(WatchRow, "watches", self => self.key.clone());
/// The last run of a `Promotion`, for its status.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PromotedRow {
    #[serde(skip)]
    pub rev: u64,
    pub object: String,
    pub run: String,
    pub home: String,
    pub phase: kermanich_proto::change::Phase,
    pub step: String,
    pub text: String,
}
row!(PromotedRow, "promoted", self => self.object.clone());
row!(crate::scale::ScaleRow, "scales", self => self.object.clone());

// ---- reading ----

/// A row that exists but cannot be read must never look like a missing one, so this ends the program.
fn decode<T: DeserializeOwned>(table: &str, key: &str, b: &[u8]) -> T {
    wire::decode(b).unwrap_or_else(|e| panic!("the row {key} in {table} cannot be read: {e}"))
}
fn encode<T: Serialize>(t: &T) -> Vec<u8> {
    wire::encode(t).expect("a row can always be written")
}

/// A consistent picture of one revision.
#[derive(Clone)]
pub struct View(Arc<dyn Snapshot>);
/// A picture without anything in it.
struct Nothing;
impl Snapshot for Nothing {
    fn revision(&self) -> u64 {
        0
    }
    fn get(&self, _: Table, _: &str) -> Option<kermanich_store::Entry> {
        None
    }
    fn scan(&self, _: Table, _: &str, _: Option<&str>, _: usize) -> Vec<(String, kermanich_store::Entry)> {
        vec![]
    }
}
/// An installation of this release without anything in it.
struct Empty;
impl Snapshot for Empty {
    fn revision(&self) -> u64 {
        0
    }
    fn get(&self, table: Table, key: &str) -> Option<kermanich_store::Entry> {
        kermanich_store::newest_format(table, key)
    }
    fn scan(&self, _: Table, _: &str, _: Option<&str>, _: usize) -> Vec<(String, kermanich_store::Entry)> {
        vec![]
    }
}
/// Whether the network of this installation is closed where no policy says anything. Absent: open, as in every
/// installation from before this row.
const NETWORK: (Table, &str) = ("meta", "network");
/// Whether the first root for web pages signs without a word of a person. See `builtin/own.rs`.
const FIRST_ROOT: (Table, &str) = ("meta", "first_root_signs");

impl View {
    pub fn closed_by_default(&self) -> bool {
        self.plain::<String>(NETWORK.0, NETWORK.1).is_some_and(|s| s == "closed")
    }
    /// Takes the place of a picture that is let go before a long wait. Whatever is written meanwhile
    /// would otherwise be kept twice, for each one that waits.
    pub(crate) fn nothing() -> View {
        View(Arc::new(Nothing))
    }
    /// For somebody who has files and no installation: every word of this release may be used.
    pub(crate) fn empty() -> View {
        View(Arc::new(Empty))
    }
    pub fn of(s: Arc<dyn Snapshot>) -> View {
        View(s)
    }
    pub fn revision(&self) -> u64 {
        self.0.revision()
    }
    /// The newest format that may be written. Whatever the programs of the release before could not read waits
    /// for it: new kinds of rows, and new words in old ones. New optional fields may be written at once.
    pub fn format(&self) -> u32 {
        kermanich_store::format_of(&*self.0)
    }
    /// Not if there were pages before there was such a root: people trust them by the roots of the machines.
    pub fn first_root_signs(&self) -> bool {
        self.plain(FIRST_ROOT.0, FIRST_ROOT.1).unwrap_or(false)
    }
    pub fn row<T: Row>(&self, key: &str) -> Option<T> {
        self.0.get(T::TABLE, key).map(|e| {
            let mut t: T = decode(T::TABLE, key, &e.value);
            *t.rev() = e.revision;
            t
        })
    }
    pub fn rows<T: Row>(&self, prefix: &str) -> Vec<T> {
        let read = |(k, e): (String, kermanich_store::Entry)| {
            let mut t: T = decode(T::TABLE, &k, &e.value);
            *t.rev() = e.revision;
            t
        };
        self.0.scan(T::TABLE, prefix, None, ALL).into_iter().map(read).collect()
    }
    pub fn plain<T: DeserializeOwned>(&self, table: Table, key: &str) -> Option<T> {
        self.0.get(table, key).map(|e| decode(table, key, &e.value))
    }
    /// The last part of all keys with this prefix.
    fn tails(&self, table: Table, prefix: &str) -> Vec<String> {
        self.0.scan(table, prefix, None, ALL).into_iter().map(|(k, _)| k[prefix.len()..].to_owned()).collect()
    }
    fn ids(&self, table: Table, prefix: &str) -> Vec<Id> {
        self.tails(table, prefix).iter().filter_map(|s| Id::parse(s)).collect()
    }

    pub fn object(&self, id: &Id) -> Option<Object> {
        self.0.get(OBJECTS, id.as_str()).map(|e| {
            let mut o: Object = decode(OBJECTS, id.as_str(), &e.value);
            o.revision = e.revision;
            o
        })
    }
    /// One after the other, because all of them together may need gigabytes.
    pub fn objects(&self) -> impl Iterator<Item = Object> + '_ {
        let (mut after, mut part) = (String::new(), Vec::new().into_iter());
        std::iter::from_fn(move || {
            if part.len() == 0 {
                let next = self.0.scan(OBJECTS, "", Some(&after), 200);
                after.clone_from(&next.last()?.0);
                part = next.into_iter();
            }
            let (key, e) = part.next()?;
            let mut o: Object = decode(OBJECTS, &key, &e.value);
            o.revision = e.revision;
            Some(o)
        })
    }
    pub fn all_objects(&self) -> Vec<Object> {
        self.objects().collect()
    }
    pub fn named(&self, namespace: &Id, label: &str) -> Option<Object> {
        let id: Id = self.plain(BY_NAME, &format!("{namespace}/{label}"))?;
        self.object(&id)
    }
    pub fn in_namespace(&self, namespace: &Id) -> Vec<Object> {
        self.0
            .scan(BY_NAME, &format!("{namespace}/"), None, ALL)
            .iter()
            .filter_map(|(k, e)| self.object(&decode(BY_NAME, k, &e.value)))
            .collect()
    }
    /// `Kind/name` and ID of everything in it, without reading the objects.
    pub fn labels(&self, namespace: &Id) -> Vec<(String, Id)> {
        let p = format!("{namespace}/");
        let all = self.0.scan(BY_NAME, &p, None, ALL).into_iter();
        all.map(|(k, e)| (k[p.len()..].to_owned(), decode(BY_NAME, &k, &e.value))).collect()
    }
    pub fn of_kind(&self, kind: &str) -> Vec<Object> {
        self.ids(BY_KIND, &format!("{kind}/")).iter().filter_map(|i| self.object(i)).collect()
    }
    pub fn of_target(&self, target: &Id) -> Vec<Object> {
        self.ids(BY_TARGET, &format!("{target}/")).iter().filter_map(|i| self.object(i)).collect()
    }
    /// Children, also those that several parents share.
    pub fn children(&self, owner: &Id) -> Vec<Object> {
        self.ids(BY_OWNER, &format!("{owner}/")).iter().filter_map(|i| self.object(i)).collect()
    }
    pub fn child_ids(&self, owner: &Id) -> Vec<Id> {
        self.ids(BY_OWNER, &format!("{owner}/"))
    }
    pub fn owners(&self, child: &Object) -> Vec<Id> {
        let mut out: Vec<Id> = child.owner.iter().cloned().collect();
        let all = self.ids(OWNED_BY, &format!("{}/", child.id));
        out.extend(all.into_iter().filter(|o| Some(o) != child.owner.as_ref()));
        out
    }
    pub fn users(&self, o: &Object) -> Vec<Object> {
        let p = format!("{}/{}/", o.namespace, o.label());
        self.ids(USED_BY, &p).iter().filter_map(|i| self.object(i)).collect()
    }
    /// What `Tx::keep` has written.
    pub fn kept<T: DeserializeOwned>(&self, of: &Id, name: &str) -> Option<T> {
        self.plain(BLOBS, &format!("{of}/{name}"))
    }
    pub fn work(&self, o: &Id) -> Work {
        self.row(o.as_str()).unwrap_or_else(|| Work::new(o.clone()))
    }
    pub fn copies(&self, workload: &Id) -> Vec<CopyRow> {
        self.rows(&format!("{workload}/"))
    }
    pub fn copy(&self, id: &Id) -> Option<CopyRow> {
        let w: Id = self.plain(COPY_OF, id.as_str())?;
        self.row(&format!("{w}/{id}"))
    }
    pub fn runs(&self, job: &Id) -> Vec<RunRow> {
        self.rows(&format!("{job}/"))
    }
    pub fn run_of(&self, job: &Id, cause: &str) -> Option<Id> {
        self.plain(RUN_KEYS, &format!("{job}/{cause}"))
    }
    pub fn template(&self, workload: &Id, version: &str) -> Option<Assignment> {
        self.plain(BLOBS, &format!("{workload}/{version}"))
    }
    pub fn templates(&self, workload: &Id) -> Vec<String> {
        self.tails(BLOBS, &format!("{workload}/"))
    }
    pub fn address_taken(&self, a: Ipv4Addr) -> bool {
        self.0.get(ADDRESSES, &a.to_string()).is_some()
    }
    pub fn namespace(&self, id: &Id) -> Option<NamespaceRow> {
        self.row(id.as_str())
    }
    pub fn path(&self, namespace: &Id) -> String {
        self.namespace(namespace).map_or_else(|| "?".into(), |n| n.path)
    }
    /// While an earlier one of this path still waits for a signature, the one that is in the files counts.
    pub fn namespace_at(&self, path: &str) -> Option<NamespaceRow> {
        self.rows::<NamespaceRow>("").into_iter().filter(|n| n.path == path).min_by_key(|n| n.leaving)
    }
    pub fn operations(&self, object: &Id) -> Vec<OpRow> {
        let ids = self.tails(OPERATIONS_OF, &format!("{object}/"));
        ids.iter().filter_map(|i| self.row(i)).collect()
    }
    /// Copies on this node that are not over, exactly. Quick, because the node's row in `room` names
    /// them. `None`: written by build 1, which did not.
    pub fn placed(&self, node: &Id) -> Vec<CopyRow> {
        let here = |c: &CopyRow| c.node == *node && !c.is_over();
        match self.plain::<Option<Vec<(Id, Id)>>>(ROOM, node.as_str()) {
            Some(None) => self.rows("").into_iter().filter(here).collect(),
            Some(Some(l)) => {
                l.iter().filter_map(|(w, c)| self.row(&format!("{w}/{c}"))).filter(here).collect()
            }
            None => vec![],
        }
    }
    pub fn permits(&self, object: &Id) -> Vec<Permit> {
        let permit = |o: OpRow| match o.kind {
            OpKind::Permit { at: Some(at) } => Some(Permit {
                object: o.object,
                step: o.step,
                plan: o.plan,
                at,
                used: o.used,
                loses: o.loses,
                asked: o.operation,
            }),
            _ => None,
        };
        self.operations(object).into_iter().filter_map(permit).collect()
    }
    /// Tells this installation from every other one. It is part of what people sign.
    pub fn identity(&self) -> Option<String> {
        self.plain("meta", "identity")
    }
    /// What people hold on this object now, with a number for `Scale`.
    pub fn claims(&self, object: &Id, now: u64) -> Vec<(ClaimKind, u32)> {
        let claim = |o: OpRow| match o.kind {
            OpKind::Claim { kind, value, until } if until > now => Some((kind, value)),
            _ => None,
        };
        self.operations(object).into_iter().filter_map(claim).collect()
    }
    /// The deletes of the last hour, and every one that still waits for a permit, however old it is. So nobody gets
    /// past a question by adding a little to it every hour.
    pub fn delete_counts(&self, target: &str, now: u64) -> DeleteCounts {
        self.delete_counts_without(target, now, &BTreeSet::new())
    }
    /// `back`: what the same plan takes back.
    pub fn delete_counts_without(&self, target: &str, now: u64, back: &BTreeSet<Id>) -> DeleteCounts {
        let rows: Vec<DeleteRow> = self.rows(&format!("{target}/"));
        let recent = rows.iter().filter(|r| self.counts(r, now) && !back.contains(&r.object));
        let (mut deletes, mut gone) = (0, 0);
        for r in recent {
            deletes += 1;
            gone += u64::from(self.0.get(OBJECTS, r.object.as_str()).is_none());
        }
        let left = self.0.scan(BY_TARGET, &format!("{target}/"), None, ALL).len() as u64;
        DeleteCounts { deletes, objects: left + gone }
    }
    fn counts(&self, r: &DeleteRow, now: u64) -> bool {
        r.at + PERMIT_MS > now || self.work(&r.object).waits.is_some()
    }
    /// The key of the oldest entry that is still here.
    pub fn first_audit(&self) -> Option<String> {
        self.0.scan(AUDIT, "", None, 1).pop().map(|e| e.0)
    }
    /// The last `limit` entries, oldest first.
    pub fn history(&self, object: &Id, limit: usize) -> Vec<AuditEntry> {
        let keys = self.tails(AUDIT_OF, &format!("{object}/"));
        let last = keys.iter().skip(keys.len().saturating_sub(limit));
        last.filter_map(|k| {
            let e = self.0.get(AUDIT, k)?;
            Some(AuditEntry { number: e.revision, ..decode(AUDIT, k, &e.value) })
        })
        .collect()
    }
    /// The last `limit` entries before this time, oldest first. Looks back in growing steps, because
    /// the log can be long and the store only reads forwards.
    pub fn activity(&self, before: u64, limit: usize) -> Vec<AuditEntry> {
        let Some(oldest) = self.0.scan(AUDIT, "", None, 1).pop().map(|(k, _)| k) else { return vec![] };
        // A caller may send any number. Keys have 15 digits, and the steps must get back to the oldest.
        let before = before.min(999_999_999_999_999);
        let end = format!("{before:015}");
        let mut step: u64 = 600_000;
        loop {
            let start = format!("{:015}", before.saturating_sub(step));
            let mut last = std::collections::VecDeque::new();
            let mut after = start.clone();
            'read: loop {
                let part = self.0.scan(AUDIT, "", Some(&after), 1000);
                for (k, e) in &part {
                    if *k >= end {
                        break 'read;
                    }
                    last.push_back((k.clone(), e.clone()));
                    if last.len() > limit {
                        last.pop_front();
                    }
                }
                match part.last() {
                    Some((k, _)) if part.len() == 1000 => after = k.clone(),
                    _ => break,
                }
            }
            if last.len() >= limit || start <= oldest {
                let read = |(k, e): &(String, kermanich_store::Entry)| AuditEntry {
                    number: e.revision,
                    ..decode(AUDIT, k, &e.value)
                };
                return last.iter().map(read).collect();
            }
            step = step.saturating_mul(6);
        }
    }
    pub fn audit(&self) -> Vec<AuditEntry> {
        self.0.scan(AUDIT, "", None, ALL).iter().map(|(k, e)| decode(AUDIT, k, &e.value)).collect()
    }
}
/// Key under which the deletes of an object are counted.
pub fn target_key(o: &Object) -> String {
    o.origin.target.as_ref().map_or_else(|| "-".into(), Id::to_string)
}

// ---- writing ----

#[derive(Clone)]
pub struct Db {
    store: Arc<dyn Store>,
    pub world: World,
    counter: Arc<AtomicU64>,
    term: Option<u64>,
    loads: Arc<Mutex<Loads>>,
    /// More at once would only fight for the same nodes.
    pub placing: Arc<tokio::sync::Semaphore>,
    /// What `installation.yaml` of this core says about tests.
    pub mode: kermanich_proto::mode::Says,
    /// What this core has not done because the upgrade is not finished, for `status`.
    late: Arc<Mutex<BTreeSet<String>>>,
}
#[derive(Debug, PartialEq, Eq)]
pub enum WriteError {
    /// Somebody else was faster. Read again.
    Conflict(String),
    Full,
    /// Nothing was written, and the same change never will be.
    TooLarge(String),
    /// Nothing was written: this member does not lead any more. Whoever leads now goes on.
    NotLeader(String),
    /// Nobody knows whether it was written. Read again before doing anything about it.
    Unclear(String),
    /// The store has stopped, and so must the program.
    Stopped(String),
    /// Nothing was written: programs from before cannot read this word, and they may still come back. Whoever plans or
    /// orders something looks at `View::format` first and says it in better words. This is for the place that forgot it.
    TooNew(String),
}
impl std::fmt::Display for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WriteError::Conflict(what) => write!(f, "{what} was changed by someone else"),
            WriteError::Full => f.write_str("the disk is nearly full"),
            WriteError::TooLarge(why) => f.write_str(why),
            WriteError::NotLeader(why) => f.write_str(why),
            WriteError::Unclear(why) => write!(f, "nobody knows yet whether this was written: {why}"),
            WriteError::Stopped(why) => write!(f, "the store has stopped: {why}"),
            WriteError::TooNew(word) => write!(
                f,
                "programs from before the upgrade cannot read `{word}`, and they can still come back, so it is not \
                 written. Finish the upgrade first: `kermanich upgrade finish`"
            ),
        }
    }
}
impl From<WriteError> for Fault {
    fn from(e: WriteError) -> Fault {
        let code = match e {
            WriteError::Conflict(_) => "Conflict",
            WriteError::Full => "DiskFull",
            WriteError::TooLarge(_) => "TooLarge",
            WriteError::NotLeader(_) => "NotLeader",
            WriteError::Unclear(_) => "Unclear",
            WriteError::Stopped(_) => "StoreStopped",
            WriteError::TooNew(_) => "UpgradeNotFinished",
        };
        Fault::new(code, e.to_string())
    }
}

impl Db {
    pub fn new(store: Arc<dyn Store>, world: World) -> Db {
        Db {
            store,
            world,
            counter: Arc::default(),
            term: None,
            loads: Arc::default(),
            placing: Arc::new(tokio::sync::Semaphore::new(16)),
            mode: Default::default(),
            late: Arc::default(),
        }
    }
    pub fn with_mode(self, mode: kermanich_proto::mode::Says) -> Db {
        Db { mode, ..self }
    }
    /// The same for whoever works as the leader of this term. Its writes fail once another one leads.
    pub fn at_term(&self, term: u64) -> Db {
        Db { term: Some(term), ..self.clone() }
    }
    pub fn term(&self) -> u64 {
        self.term.unwrap_or_default()
    }
    pub fn view(&self) -> View {
        View(self.store.snapshot())
    }
    /// Whether a majority agrees now that this member leads.
    pub async fn confirmed(&self) -> bool {
        self.store.confirmed().await.is_ok()
    }
    /// What the nodes carry now.
    pub fn loads(&self) -> MutexGuard<'_, Loads> {
        let mut t = self.loads.lock().unwrap();
        t.follow(&*self.store);
        t
    }
    pub fn store(&self) -> &Arc<dyn Store> {
        &self.store
    }
    pub fn tx(&self, who: &str) -> Tx {
        Tx {
            format: self.view().format(),
            unknown: None,
            #[cfg(test)]
            sorts: vec![],
            conditions: BTreeMap::new(),
            writes: BTreeMap::new(),
            now: self.world.now(),
            who: who.into(),
            counter: self.counter.clone(),
            urgent: false,
        }
    }
    /// Adds what a store from before does not have yet. Run it before anything else looks.
    pub async fn upgrade(&self) -> Result<(), WriteError> {
        self.upgrade_build_1().await?;
        loop {
            let v = self.view();
            // Until the upgrade is finished each machine signs for new pages too, so it is too early to say. `finish` calls
            // this again.
            if v.0.get(FIRST_ROOT.0, FIRST_ROOT.1).is_some() || crate::builtin::own::late(&v) {
                return Ok(());
            }
            let mut tx = self.tx("core");
            tx.urgent = true;
            tx.require(FIRST_ROOT.0, FIRST_ROOT.1, 0);
            tx.write(FIRST_ROOT.0, FIRST_ROOT.1, &v.of_kind("Route").is_empty());
            match self.commit(tx).await {
                Err(WriteError::Conflict(_)) => {}
                r => return r.map(drop),
            }
        }
    }
    async fn upgrade_build_1(&self) -> Result<(), WriteError> {
        const FORMAT: (Table, &str, u32) = ("meta", "format", 2);
        loop {
            let v = self.view();
            if v.plain::<u32>(FORMAT.0, FORMAT.1).is_some_and(|f| f >= FORMAT.2) {
                return Ok(());
            }
            let mut tx = self.tx("core");
            tx.urgent = true;
            tx.require(FORMAT.0, FORMAT.1, v.0.get(FORMAT.0, FORMAT.1).map_or(0, |e| e.revision));
            tx.write(FORMAT.0, FORMAT.1, &FORMAT.2);
            let (a, b) = (self.world.id(), self.world.id());
            // For ever: every signature names it, so none of a test installation counts in production.
            let test = if self.mode.is_test() { kermanich_proto::mode::IDENTITY } else { "" };
            tx.write("meta", "identity", &format!("{test}{a}-{b}"));
            for k in v.tails(BY_OWNER, "") {
                if let Some((owner, child)) = k.split_once('/') {
                    tx.write(OWNED_BY, &format!("{child}/{owner}"), &());
                }
            }
            for op in v.rows::<OpRow>("") {
                tx.write(OPERATIONS_OF, &format!("{}/{}", op.object, op.id), &());
            }
            match self.commit(tx).await {
                Err(WriteError::Conflict(_)) => {}
                r => return r.map(drop),
            }
        }
    }
    /// The core leaves this for later, and `status` says so.
    pub fn waits(&self, what: &str) {
        let mut all = self.late.lock().unwrap();
        if all.len() < 10 {
            all.insert(what.to_owned());
        }
    }
    pub fn late(&self) -> BTreeSet<String> {
        self.late.lock().unwrap().clone()
    }
    /// Writes everything or nothing. A batch without writes costs nothing.
    pub async fn commit(&self, tx: Tx) -> Result<u64, WriteError> {
        if let Some(word) = tx.unknown {
            self.waits(&word);
            return Err(WriteError::TooNew(word));
        }
        #[cfg(test)]
        for (k, sort) in &tx.sorts {
            crate::tests::before::is_listed(&k.table, sort);
        }
        // After the end of the upgrade no older program reads this any more.
        #[cfg(test)]
        for (k, sort) in tx.sorts.iter().filter(|_| self.view().format() < kermanich_proto::version::FORMAT) {
            if let Some(Some(b)) = tx.writes.get(k) {
                words::written(&k.table, b, sort);
            }
        }
        if tx.writes.is_empty() {
            return Ok(self.store.snapshot().revision());
        }
        let is = |(k, r): (Key, u64)| if r == 0 { Condition::Absent(k) } else { Condition::Is(k, r) };
        let b = Batch {
            conditions: tx.conditions.into_iter().map(is).collect(),
            writes: tx
                .writes
                .into_iter()
                .map(|(k, v)| v.map_or(Write::Delete(k.clone()), |v| Write::Put(k, v)))
                .collect(),
            urgent: tx.urgent,
            term: self.term,
        };
        self.store.commit(b).await.map_err(|e| match e {
            CommitError::Conflict { key, .. } => WriteError::Conflict(format!("{}/{}", key.table, key.key)),
            CommitError::Full => WriteError::Full,
            e @ CommitError::TooLarge(_) => WriteError::TooLarge(e.to_string()),
            e @ (CommitError::NotLeader { .. } | CommitError::OldTerm) => {
                WriteError::NotLeader(e.to_string())
            }
            CommitError::Unclear(why) => WriteError::Unclear(why),
            CommitError::Stopped(why) => WriteError::Stopped(why),
        })
    }
}

/// A change with its audit entries and timers. It is written as a whole.
pub struct Tx {
    /// Of the store, as long as programs from before may come back (`words`).
    format: u32,
    /// The first word in it that those cannot read. Then none of it is written.
    unknown: Option<String>,
    #[cfg(test)]
    sorts: Vec<(Key, BTreeSet<String>)>,
    /// 0 means: must not exist.
    conditions: BTreeMap<Key, u64>,
    writes: BTreeMap<Key, Option<Vec<u8>>>,
    pub now: u64,
    who: String,
    counter: Arc<AtomicU64>,
    /// Allowed even when the disk is nearly full.
    pub urgent: bool,
}
impl Tx {
    /// Different at each call of this program.
    pub fn number(&self) -> u64 {
        self.counter.fetch_add(1, Ordering::Relaxed)
    }
    pub fn is_empty(&self) -> bool {
        self.writes.is_empty()
    }
    fn require(&mut self, table: Table, key: &str, rev: u64) {
        self.conditions.entry(Key::new(table, key)).or_insert(rev);
    }
    /// The time at which this program lived, for deadlines of runs.
    pub fn alive(&mut self) {
        let now = self.now;
        self.write("meta", "alive", &now);
    }
    /// Every row goes through here, so a word that is too new cannot be forgotten anywhere.
    fn write<T: Serialize>(&mut self, table: Table, key: &str, t: &T) {
        if self.unknown.is_none() {
            self.unknown = words::too_new(self.format, table, t);
        }
        #[cfg(test)]
        self.sorts.push((Key::new(table, key), kermanich_proto::words::of(t)));
        self.writes.insert(Key::new(table, key), Some(encode(t)));
    }
    fn erase(&mut self, table: Table, key: &str) {
        self.writes.insert(Key::new(table, key), None);
    }
    /// The row must not have changed since it was read.
    pub fn expect<T: Row>(&mut self, t: &mut T) {
        let rev = *t.rev();
        self.require(T::TABLE, &t.key(), rev);
    }
    pub fn expect_object(&mut self, o: &Object) {
        self.require(OBJECTS, o.id.as_str(), o.revision);
    }
    /// An installation begins closed. It goes with the first namespace, so no program can be there before it.
    /// Where something is already, programs may count on an open network, and it stays as it is.
    pub fn begin_closed(&mut self, v: &View) {
        let empty = |t| v.tails(t, "").is_empty();
        if empty("namespaces") && empty("sources") && v.plain::<String>(NETWORK.0, NETWORK.1).is_none() {
            self.write(NETWORK.0, NETWORK.1, &"closed");
        }
    }
    /// As in an installation that is older than `begin_closed`.
    #[cfg(test)]
    pub fn identity(&mut self, i: &str) {
        self.write("meta", "identity", &i);
    }
    #[cfg(test)]
    pub fn begin_open(&mut self) {
        self.write(NETWORK.0, NETWORK.1, &"open");
    }
    pub fn put<T: Row>(&mut self, mut t: T) {
        self.expect(&mut t);
        self.write(T::TABLE, &t.key(), &t);
        if let Some((table, key)) = t.index() {
            self.write(table, &key, &());
        }
    }
    pub fn drop_row<T: Row>(&mut self, mut t: T) {
        self.expect(&mut t);
        self.erase(T::TABLE, &t.key());
        if let Some((table, key)) = t.index() {
            self.erase(table, &key);
        }
    }

    pub fn audit(&mut self, o: Option<&Object>, what: &str, detail: Value) {
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        let e = AuditEntry {
            number: 0,
            at: self.now,
            who: self.who.clone(),
            object: o.map(|o| o.id.clone()),
            label: o.map_or_else(String::new, Object::label),
            what: what.into(),
            detail,
        };
        // The store refuses a second entry with the same key, so a restart cannot overwrite one.
        let key = format!("{:015}-{n:010}", self.now);
        self.require(AUDIT, &key, 0);
        self.write(AUDIT, &key, &e);
        if let Some(o) = o {
            self.write(AUDIT_OF, &format!("{}/{key}", o.id), &());
        }
    }

    /// Only the archive removes entries, and only whole days that are in files.
    pub(crate) fn forget_audit(&mut self, entries: &[(String, AuditEntry)]) {
        for (key, e) in entries {
            self.erase(AUDIT, key);
            if let Some(o) = &e.object {
                self.erase(AUDIT_OF, &format!("{o}/{key}"));
            }
        }
        self.urgent = true;
    }

    /// Writes an object and every index that follows from it.
    pub fn save(&mut self, old: Option<&Object>, new: &Object) {
        self.require(OBJECTS, new.id.as_str(), old.map_or(0, |o| o.revision));
        self.write(OBJECTS, new.id.as_str(), new);
        if self.unknown.is_none() {
            self.unknown = words::added(self.format, old, new);
        }
        let (a, b) = (old.map(index).unwrap_or_default(), index(new));
        for (table, key) in a.difference(&b) {
            self.erase(table, key);
        }
        for (table, key) in b.difference(&a) {
            if *table == BY_NAME {
                self.require(table, key, 0);
            }
            if *table == BY_NAME { self.write(table, key, &new.id) } else { self.write(table, key, &()) }
        }
    }
    /// The only way to remove an object. It needs the gate's consent.
    pub fn remove_object(&mut self, view: &View, o: &Object, _: &Pass) {
        self.require(OBJECTS, o.id.as_str(), o.revision);
        self.erase(OBJECTS, o.id.as_str());
        for (table, key) in index(o) {
            self.erase(table, &key);
        }
        let id = &o.id;
        for (table, prefix) in
            [(BY_OWNER, format!("{id}/")), (BLOBS, format!("{id}/")), (RUN_KEYS, format!("{id}/"))]
        {
            for t in view.tails(table, &prefix) {
                self.erase(table, &format!("{prefix}{t}"));
            }
        }
        for r in view.runs(id) {
            self.erase(RunRow::TABLE, &r.key());
        }
        for op in view.operations(id) {
            self.erase(OpRow::TABLE, &op.id);
            self.erase(OPERATIONS_OF, &format!("{id}/{}", op.id));
        }
        for c in view.child_ids(id) {
            self.erase(OWNED_BY, &format!("{c}/{id}"));
        }
        for p in view.ids(OWNED_BY, &format!("{id}/")) {
            self.erase(BY_OWNER, &format!("{p}/{id}"));
            self.erase(OWNED_BY, &format!("{id}/{p}"));
        }
        for s in view.rows::<StrayRow>(&format!("{id}/")) {
            self.erase(StrayRow::TABLE, &s.key());
        }
        for table in [Work::TABLE, TimerRow::TABLE, DetachedRow::TABLE, "rollouts", "scales", "promoted"] {
            if view.0.get(table, id.as_str()).is_some() {
                self.erase(table, id.as_str());
            }
        }
        if let Some(a) = o.status.get("address").and_then(Value::as_text) {
            self.erase(ADDRESSES, a);
        }
        for a in o.status.get("addresses").and_then(Value::as_map).into_iter().flatten() {
            if let Some(a) = a.1.as_text() {
                self.erase(ADDRESSES, a);
            }
        }
        self.audit(Some(o), "removed", Value::Null);
    }
    /// Forgets a volume whose disk the node has really removed.
    pub fn remove_volume(&mut self, v: VolumeRow, _: &Pass) {
        self.drop_row(v);
    }

    pub fn link_child(&mut self, owner: &Id, child: &Id) {
        self.write(BY_OWNER, &format!("{owner}/{child}"), &());
        self.write(OWNED_BY, &format!("{child}/{owner}"), &());
    }
    pub fn unlink_child(&mut self, owner: &Id, child: &Id) {
        self.erase(BY_OWNER, &format!("{owner}/{child}"));
        self.erase(OWNED_BY, &format!("{child}/{owner}"));
    }
    pub fn add_copy(&mut self, c: CopyRow) {
        self.require(COPY_OF, c.id.as_str(), 0);
        self.write(COPY_OF, c.id.as_str(), &c.workload);
        self.put(c);
    }
    /// Only for a copy that is proven to be over.
    pub fn drop_copy(&mut self, c: CopyRow) {
        assert!(c.is_over(), "a copy that may still run is never forgotten");
        self.erase(COPY_OF, c.id.as_str());
        self.drop_row(c);
    }
    pub fn add_run(&mut self, r: RunRow) {
        let key = format!("{}/{}", r.job, r.cause);
        self.require(RUN_KEYS, &key, 0);
        self.write(RUN_KEYS, &key, &r.id);
        self.put(r);
    }
    /// Where something else names the cause, the key stays, so that it never starts a second run.
    pub fn drop_run(&mut self, r: RunRow) {
        if r.cause.starts_with("at:") || r.cause.starts_with("by:") {
            self.erase(RUN_KEYS, &format!("{}/{}", r.job, r.cause));
        }
        self.drop_row(r);
    }
    /// Lies beside an object and goes with it.
    pub fn keep<T: Serialize>(&mut self, of: &Id, name: &str, t: &T) {
        self.write(BLOBS, &format!("{of}/{name}"), t);
    }
    pub fn put_template(&mut self, workload: &Id, version: &str, a: &Assignment) {
        self.write(BLOBS, &format!("{workload}/{version}"), a);
    }
    pub fn drop_template(&mut self, workload: &Id, version: &str) {
        self.erase(BLOBS, &format!("{workload}/{version}"));
    }
    pub fn take_address(&mut self, a: Ipv4Addr, service: &Id) {
        let key = a.to_string();
        self.require(ADDRESSES, &key, 0);
        self.write(ADDRESSES, &key, service);
    }
    /// Two batches that place copies on one node cannot both succeed without seeing each other.
    pub fn claim_room(&mut self, view: &View, node: &Id, new: &[(Id, Id)]) {
        let rev = view.0.get(ROOM, node.as_str()).map_or(0, |e| e.revision);
        self.require(ROOM, node.as_str(), rev);
        let mut all: Vec<(Id, Id)> = view.placed(node).into_iter().map(|c| (c.workload, c.id)).collect();
        all.extend(new.iter().cloned());
        self.write(ROOM, node.as_str(), &Some(all));
    }
    /// Two batches that take something of one limit cannot both succeed without seeing each other.
    pub fn claim_limit(&mut self, view: &View, path: &str) {
        let rev = view.0.get(LIMIT_USE, path).map_or(0, |e| e.revision);
        self.require(LIMIT_USE, path, rev);
        self.write(LIMIT_USE, path, &self.now.clone());
    }
    /// Remembers an ordered delete and forgets those that no longer count.
    pub fn count_delete(&mut self, view: &View, o: &Object) {
        let target = target_key(o);
        for old in view.rows::<DeleteRow>(&format!("{target}/")) {
            if !view.counts(&old, self.now) {
                self.erase(DeleteRow::TABLE, &old.key());
            }
        }
        let r = DeleteRow { rev: 0, target, object: o.id.clone(), at: self.now };
        self.write(DeleteRow::TABLE, &r.key(), &r);
    }
    pub fn forget_delete(&mut self, o: &Object) {
        self.erase(DeleteRow::TABLE, &format!("{}/{}", target_key(o), o.id));
    }
}

fn index(o: &Object) -> BTreeSet<(Table, String)> {
    let mut out = BTreeSet::from([
        (BY_NAME, format!("{}/{}", o.namespace, o.label())),
        (BY_KIND, format!("{}/{}", o.kind, o.id)),
        (BY_TARGET, format!("{}/{}", target_key(o), o.id)),
    ]);
    if let Some(p) = &o.owner {
        out.insert((BY_OWNER, format!("{p}/{}", o.id)));
        out.insert((OWNED_BY, format!("{}/{p}", o.id)));
    }
    for (_, r) in refs::uses(&o.kind, &o.spec) {
        out.insert((USED_BY, format!("{}/{r}/{}", o.namespace, o.id)));
    }
    out
}

/// Objects that a write may concern, for waking them.
pub fn touched(view: &View, t: &Touched) -> Vec<Id> {
    let k = &t.key;
    let first = || Id::parse(k.key.split('/').next().unwrap_or_default()).into_iter().collect::<Vec<_>>();
    match k.table.as_str() {
        OBJECTS => {
            let mut out = first();
            if let Some(o) = out.first().and_then(|i| view.object(i)) {
                out.extend(o.owner.clone());
                out.extend(view.users(&o).into_iter().map(|u| u.id));
                // What it uses may be waiting for it to go.
                let used = refs::uses(&o.kind, &o.spec);
                out.extend(used.iter().filter_map(|(_, r)| view.named(&o.namespace, r)).map(|u| u.id));
                // Who may attach, and who has a host.
                if matches!(o.kind.as_str(), "Entry" | "Route") {
                    let mine = crate::routes::hosts(&o);
                    let near = |r: &Object| crate::routes::hosts(r).iter().any(|h| mine.contains(h));
                    let all = view.of_kind("Route").into_iter().filter(|r| r.id != o.id);
                    out.extend(all.filter(|r| o.kind == "Entry" || near(r)).map(|r| r.id));
                    // It counts who would go.
                    let waits = |e: &Object| crate::routes::allowed(e) != crate::routes::in_force(e);
                    out.extend(crate::routes::entry(view).filter(waits).map(|e| e.id));
                }
            }
            out
        }
        // An order to manage an account, or to leave it alone, is news for everything in it.
        "joined_instances" => {
            let row = view.row::<crate::proof::InstanceRow>(&k.key);
            row.map(|r| r.group).into_iter().collect()
        }
        // Otherwise an account would see a share that came back only with its daily look.
        "shares" | "grants" => crate::outside::concerned(view, k.table.as_str(), &k.key),
        "accounts" => first().iter().flat_map(|t| view.of_target(t)).map(|o| o.id).collect(),
        // An object has gone: whatever it used may go now.
        USED_BY if t.deleted => {
            let mut p = k.key.splitn(3, '/');
            let (Some(ns), Some(kind), Some(rest)) = (p.next(), p.next(), p.next()) else { return vec![] };
            let name = rest.split('/').next().unwrap_or_default();
            let Some(ns) = Id::parse(ns) else { return vec![] };
            view.named(&ns, &format!("{kind}/{name}")).map(|o| o.id).into_iter().collect()
        }
        // The connection of an object reaches its users.
        "work" => {
            let mut out = first();
            if let Some(o) = out.first().and_then(|i| view.object(i)) {
                out.extend(view.users(&o).into_iter().map(|u| u.id));
            }
            out
        }
        // Secrets count the copies that hold them.
        "copies" => {
            let mut out = first();
            if let Some(c) =
                view.row::<CopyRow>(&k.key).filter(|c| c.is_over() || c.is_finished() || c.phase.is_none())
            {
                out.extend(c.secrets.into_iter().map(|s| s.secret));
                out.extend(c.logins);
            }
            out
        }
        "runs" | "volumes" | "strays" | "rollouts" | "scales" | "promoted" | "certificates" => first(),
        "closed" => crate::capture::concerned(view, &k.key),
        "environments" | "takers" | "test_pools" => crate::pool::concerned(view, k.table.as_str(), &k.key),
        "operations_of" if t.deleted => first(),
        "operations" => view.row::<OpRow>(&k.key).map(|o| o.object).into_iter().collect(),
        // What waits for room may get some, and what ran there may have to move.
        "machines" => {
            let here = first().into_iter().flat_map(|n| crate::nodes::on(view, &n)).map(|c| c.workload);
            let mut out: Vec<Id> = here.collect();
            // These count nodes themselves.
            let count = ["NodeService", "StatefulService", "Entry", "NodeGroup"];
            let all = |o: &Object| !o.is_ready() || count.contains(&o.kind.as_str());
            out.extend(view.objects().filter(all).map(|o| o.id));
            out
        }
        "nodes" => {
            let waiting = view.objects().filter(|o| !o.is_ready());
            waiting.map(|o| o.id).collect()
        }
        _ => vec![],
    }
}
/// Objects in an order that a new object gets by default.
pub fn new_object(id: Id, kind: &str, namespace: Id, name: &str, spec: Value, now: u64) -> Object {
    let definition =
        kermanich_types::get(kind).map_or_else(String::new, |d| format!("{}@{}", d.name, d.version));
    Object {
        id,
        kind: kind.into(),
        definition,
        namespace,
        name: name.into(),
        owner: None,
        origin: Default::default(),
        spec,
        spec_version: 1,
        status: Value::Null,
        engine_state: Value::Null,
        state: State::Wanted,
        conditions: vec![],
        revision: 0,
        created: now,
    }
}
