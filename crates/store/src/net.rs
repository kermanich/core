//! What members say to each other, and who may be a member.
use crate::disk::{DiskStore, Inner, MemberState, Room, Shared, open_snapshot};
use crate::files::Handle;
use crate::raft::*;
use crate::record::Record;
use crate::saved;
use crate::*;
use futures_util::future::BoxFuture;
use kermanich_proto::tls::{Answerer, Dialer, PublicKey, Purpose, SecretKey};
use kermanich_proto::{cluster::Beside, version::Program, wire};
use openraft::async_runtime::WatchReceiver;
use openraft::error::{
    ClientWriteError, NetworkError, RPCError, RaftError, ReplicationClosed, StreamingError, Unreachable,
};
use openraft::network::{RPCOption, RaftNetworkFactory, v2::RaftNetworkV2};
use openraft::raft::{
    AppendEntriesRequest, AppendError, AppendResult, ConflictHint, SnapshotResponse, TransferLeaderRequest,
    TransferLeaderResponse, VoteRequest, VoteResponse,
};
use openraft::{AsyncRuntime, ChangeMembers, ServerState};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, Weak};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::Instant;

/// The key of a member that is alone and has no address. Nobody may show it: it is a weak one that anybody can sign
/// for.
pub(crate) const NOBODY: PublicKey = PublicKey([0; 32]);
/// Part of a snapshot in one message.
const CHUNK: usize = 1 << 20;
/// A learner that is this close to the leader may become a voter.
const NEAR: u64 = 1000;
/// How long the order to take over may travel.
const PASS: Duration = Duration::from_secs(1);
const LOOK: Duration = Duration::from_secs(1);
/// Whoever takes the lead over has to have all but this many records. `member list` calls it up to date.
const CLOSE: u64 = 100;
/// After an order that did not work, this one has to be silent for `2 * PASS`, and then it asks for votes again.
const AGAIN: Duration = Duration::from_secs(8);
/// Between two times that a leader gives the lead away by itself.
const CALM: Duration = Duration::from_secs(10);
const STRANGER: &str = "you are no member";
/// What a member said longer ago may not be true any more.
const FRESH: Duration = Duration::from_secs(5);

// ---- messages ----

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Envelope {
    pub from: u64,
    pub to: u64,
    /// The store that the sender belongs to. A recovered store has a new one.
    pub history: Option<u64>,
    pub ask: Ask,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Ask {
    Append {
        vote: Vote,
        previous: Option<LogId>,
        /// In the format of the log, each with its checksum.
        #[serde(with = "serde_bytes")]
        records: Vec<u8>,
        confirmed: Option<LogId>,
    },
    Vote(VoteRequest<Types>),
    /// Would you vote for me?
    PreVote(VoteRequest<Types>),
    Chunk {
        vote: Vote,
        snapshot: Option<LogId>,
        size: u64,
        at: u64,
        #[serde(with = "serde_bytes")]
        data: Vec<u8>,
    },
    Lead(TransferLeaderRequest<Types>),
    Status(Status),
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Answer {
    Appended(Option<LogId>),
    Differs {
        at: LogId,
        hint: Option<Vec<LogId>>,
    },
    NewerVote(Vote),
    Vote(VoteResponse<Types>),
    /// Go on with this byte.
    Next(u64),
    Installed(Vote),
    Lead(TransferLeaderResponse<Types>),
    Status(Status),
    Refused(String),
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Status {
    pub id: u64,
    pub applied: u64,
    pub room: Room,
    /// Checksums of the whole content after some records.
    pub digests: Vec<(u64, u128)>,
    /// All members, so that one that was away learns who may talk to it.
    pub places: Vec<Place>,
    #[serde(default)]
    pub program: Program,
    #[serde(default)]
    pub beside: Option<Beside>,
}

/// How to reach another member. The simulator has its own.
pub trait Wires: Send + Sync {
    fn ask<'a>(&'a self, to: &'a Place, what: Envelope) -> BoxFuture<'a, io::Result<Answer>>;
}

// ---- asking ----

struct Seen {
    at: Instant,
    status: Status,
}
/// The newest list of members that another member had. One that was away learns from it who may talk to it.
/// It must not add up over time: then a member that was taken out would be listened to for ever.
#[derive(Default)]
struct Told {
    at: u64,
    places: Vec<Place>,
}
impl Told {
    fn hear(&mut self, s: &Status) {
        if s.applied >= self.at {
            (self.at, self.places) = (s.applied, s.places.clone());
        }
    }
    /// Our own list counts as soon as it is as new.
    fn knows(&self, key: &PublicKey, own: u64) -> bool {
        self.at > own && self.places.iter().any(|p| p.key == *key)
    }
}
struct Incoming {
    /// What became of it is an answer for this leader only: for an earlier one it may have been refused.
    vote: Vote,
    id: Option<LogId>,
    size: u64,
    at: u64,
    file: Arc<dyn Handle>,
    /// All of it is here and is being taken over.
    done: Option<oneshot::Receiver<io::Result<Vote>>>,
}
pub struct Peers {
    shared: Arc<Shared>,
    seen: Mutex<BTreeMap<u64, Seen>>,
    told: Mutex<Told>,
    incoming: tokio::sync::Mutex<Option<Incoming>>,
    /// Why another member did not want to talk, the last time that it refused.
    refusals: Mutex<BTreeMap<u64, String>>,
    /// One change of membership at a time.
    changing: tokio::sync::Mutex<()>,
    /// One hand-over of the lead at a time.
    passing: tokio::sync::Mutex<()>,
    /// When this one last gave the lead away by itself.
    passed: Mutex<Option<Instant>>,
}
impl Peers {
    pub fn new(shared: Arc<Shared>) -> Peers {
        Peers {
            shared,
            seen: Mutex::default(),
            told: Mutex::default(),
            refusals: Mutex::default(),
            incoming: tokio::sync::Mutex::default(),
            changing: tokio::sync::Mutex::default(),
            passing: tokio::sync::Mutex::default(),
            passed: Mutex::default(),
        }
    }
    async fn ask(&self, to: u64, place: &Place, ask: Ask, limit: Duration) -> io::Result<Answer> {
        let Some(wires) = &self.shared.o.wires else {
            return Err(io::Error::other("this member has no connection to others"));
        };
        let e = Envelope { from: self.shared.id, to, history: self.shared.history(), ask };
        match tokio::time::timeout(limit, wires.ask(place, e)).await {
            Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, format!("{} does not answer", place.name))),
            Ok(Ok(Answer::Refused(why))) => {
                self.refusals.lock().unwrap().insert(to, why.clone());
                Err(io::Error::other(format!("{} refuses: {why}", place.name)))
            }
            Ok(r) => {
                if r.is_ok() {
                    self.refusals.lock().unwrap().remove(&to);
                }
                r
            }
        }
    }
    fn note(&self, s: Status) {
        self.told.lock().unwrap().hear(&s);
        self.seen.lock().unwrap().insert(s.id, Seen { at: Instant::now(), status: s });
    }
}

pub struct Factory(pub Arc<Peers>);
impl RaftNetworkFactory<Types> for Factory {
    type Network = Wire;
    async fn new_client(&mut self, to: u64, place: &Place) -> Wire {
        Wire { peers: self.0.clone(), to, place: place.clone() }
    }
}
pub struct Wire {
    peers: Arc<Peers>,
    to: u64,
    place: Place,
}
fn strange(a: &Answer) -> io::Error {
    io::Error::other(format!("a strange answer: {a:?}"))
}
type Rpc = RPCError<Types>;
impl Wire {
    async fn ask(&self, ask: Ask, limit: Duration) -> Result<Answer, Rpc> {
        // "Unreachable" makes openraft wait a little before the next attempt.
        self.peers
            .ask(self.to, &self.place, ask, limit)
            .await
            .map_err(|e| RPCError::Unreachable(Unreachable::new(&e)))
    }
    async fn vote_like(&self, ask: Ask, o: RPCOption) -> Result<VoteResponse<Types>, Rpc> {
        match self.ask(ask, o.hard_ttl().max(Duration::from_millis(500))).await? {
            Answer::Vote(r) => Ok(r),
            a => Err(RPCError::Network(NetworkError::new(&strange(&a)))),
        }
    }
}
impl RaftNetworkV2<Types> for Wire {
    type SnapshotData = SnapFile;
    async fn append_entries(
        &mut self,
        r: AppendEntriesRequest<Types>,
        _: RPCOption,
    ) -> Result<AppendResult<Types>, Rpc> {
        let mut records = Vec::new();
        for e in r.entries {
            record_of(e).encode(&mut records);
        }
        let limit = Duration::from_secs(2) + Duration::from_micros(records.len() as u64);
        let ask = Ask::Append { vote: r.vote, previous: r.prev_log_id, records, confirmed: r.leader_commit };
        match self.ask(ask, limit).await? {
            Answer::Appended(x) => Ok(Ok(x)),
            Answer::Differs { at, hint } => {
                Ok(Err(AppendError::Conflict { log_id: at, hint: hint.map(ConflictHint::new) }))
            }
            Answer::NewerVote(v) => Ok(Err(AppendError::HigherVote(v))),
            a => Err(RPCError::Network(NetworkError::new(&strange(&a)))),
        }
    }
    async fn vote(&mut self, r: VoteRequest<Types>, o: RPCOption) -> Result<VoteResponse<Types>, Rpc> {
        self.vote_like(Ask::Vote(r), o).await
    }
    async fn pre_vote(&mut self, r: VoteRequest<Types>, o: RPCOption) -> Result<VoteResponse<Types>, Rpc> {
        self.vote_like(Ask::PreVote(r), o).await
    }
    async fn full_snapshot(
        &mut self,
        vote: Vote,
        snapshot: Snap,
        cancel: impl Future<Output = ReplicationClosed> + Send + 'static,
        _: RPCOption,
    ) -> Result<SnapshotResponse<Types>, StreamingError<Types>> {
        let send = async {
            let (id, s) = (snapshot.meta.last_log_id, snapshot.snapshot);
            let mut at = 0;
            loop {
                let mut data = vec![0; (s.size - at).min(CHUNK as u64) as usize];
                s.file.read_at(at, &mut data).map_err(|e| Unreachable::new(&e))?;
                let ask = Ask::Chunk { vote, snapshot: id, size: s.size, at, data };
                let a = self.peers.ask(self.to, &self.place, ask, Duration::from_secs(10)).await;
                if at == s.size {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                match a.map_err(|e| Unreachable::new(&e))? {
                    Answer::Installed(v) => return Ok(SnapshotResponse::new(v)),
                    Answer::Next(n) if n <= s.size => at = n,
                    a => return Err(NetworkError::new(&strange(&a)).into()),
                }
            }
        };
        tokio::select! {
            biased;
            c = cancel => Err(c.into()),
            r = send => r,
        }
    }
    async fn transfer_leader(
        &mut self,
        r: TransferLeaderRequest<Types>,
        _: RPCOption,
    ) -> Result<TransferLeaderResponse<Types>, Rpc> {
        match self.ask(Ask::Lead(r), PASS).await? {
            Answer::Lead(r) => Ok(r),
            a => Err(RPCError::Network(NetworkError::new(&strange(&a)))),
        }
    }
}

// ---- answering ----

impl Inner {
    /// May whoever has this key talk to this member as `from`?
    fn belongs(&self, key: &PublicKey, from: u64) -> bool {
        let m = self.raft.metrics().borrow_watched().membership_config.clone();
        match m.get_node(&from) {
            // It was alone when that was written, and had no key to show. A new member copies the oldest records
            // first, so it meets this list too, and the one that sends them has its real key by now.
            Some(p) if p.key == NOBODY => self.knows(key),
            Some(p) => p.key == *key,
            None => self.knows(key),
        }
    }
    /// A member, or somebody who may be one for all that we know.
    fn knows(&self, key: &PublicKey) -> bool {
        let m = self.raft.metrics().borrow_watched().membership_config.clone();
        let applied = self.shared.applied().map(|x| x.1).unwrap_or_default();
        let known = m.nodes().chain(applied.nodes()).any(|(_, p)| p.key == *key);
        known
            || self.peers.told.lock().unwrap().knows(key, self.shared.view().revision())
            // What it copied first may be a list from before it was added.
            || (m.get_node(&self.shared.id).is_none() && self.shared.friends.contains(key))
    }
    async fn answer(&self, key: &PublicKey, e: Envelope) -> Result<Answer, String> {
        if e.to != self.shared.id {
            return Err(format!("this is member {}, not {}", self.shared.id, e.to));
        }
        if *key == NOBODY || !self.belongs(key, e.from) {
            return Err(STRANGER.into());
        }
        if let (Some(a), Some(b)) = (self.shared.history(), e.history)
            && a != b
        {
            return Err("you belong to another store, or to this one before it was recovered".into());
        }
        if let Some(why) = self.shared.stopped() {
            return Err(format!("this member has stopped: {why}"));
        }
        let text = |e: &dyn std::fmt::Display| e.to_string();
        Ok(match e.ask {
            Ask::Append { vote, previous, records, confirmed } => {
                let mut entries = Vec::new();
                let mut rest = &records[..];
                while !rest.is_empty() {
                    let (r, n) = Record::decode(rest).map_err(|b| format!("a broken record: {}", b.what))?;
                    entries.push(entry_of(&r).map_err(|e| text(&e))?);
                    rest = &rest[n..];
                }
                let r =
                    AppendEntriesRequest { vote, prev_log_id: previous, entries, leader_commit: confirmed };
                match self.raft.append_entries(r).await.map_err(|e| text(&e))? {
                    Ok(x) => Answer::Appended(x),
                    Err(AppendError::Conflict { log_id, hint }) => {
                        Answer::Differs { at: log_id, hint: hint.map(|h| h.log_ids) }
                    }
                    Err(AppendError::HigherVote(v)) => Answer::NewerVote(v),
                }
            }
            Ask::Vote(r) => Answer::Vote(self.raft.vote(r).await.map_err(|e| text(&e))?),
            Ask::PreVote(r) => Answer::Vote(self.raft.pre_vote(r).await.map_err(|e| text(&e))?),
            Ask::Chunk { vote, snapshot, size, at, data } => {
                self.chunk(vote, snapshot, size, at, data).await.map_err(|e| text(&e))?
            }
            Ask::Lead(r) => Answer::Lead(self.raft.handle_transfer_leader(r).await.map_err(|e| text(&e))?),
            Ask::Status(s) if s.id == e.from => {
                self.peers.note(s);
                Answer::Status(self.shared.status())
            }
            Ask::Status(_) => return Err("that is somebody else's status".into()),
        })
    }
    /// The answer says from where to go on. After the last part it says "from the end" until everything has
    /// been checked and taken over, because that may take minutes.
    async fn chunk(
        &self,
        vote: Vote,
        id: Option<LogId>,
        size: u64,
        at: u64,
        data: Vec<u8>,
    ) -> io::Result<Answer> {
        let mut slot = self.peers.incoming.lock().await;
        let path = self.shared.d.snapshots.join("incoming");
        if slot.as_ref().is_none_or(|i| i.vote != vote || i.id != id || i.size != size) {
            let busy = |d: &mut oneshot::Receiver<io::Result<Vote>>| {
                matches!(d.try_recv(), Err(oneshot::error::TryRecvError::Empty))
            };
            if slot.as_mut().and_then(|i| i.done.as_mut()).is_some_and(busy) {
                return Err(io::Error::other("another snapshot is being taken over"));
            }
            let file = self.shared.o.files.create(&path)?;
            *slot = Some(Incoming { vote, id, size, at: 0, file, done: None });
        }
        let i = slot.as_mut().expect("just set");
        if let Some(done) = &mut i.done {
            return match done.try_recv() {
                Ok(Ok(vote)) => {
                    *slot = None;
                    Ok(Answer::Installed(vote))
                }
                Err(oneshot::error::TryRecvError::Empty) => Ok(Answer::Next(size)),
                Ok(Err(e)) => {
                    *slot = None;
                    Err(e)
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    *slot = None;
                    Err(io::Error::other("taking over the snapshot failed"))
                }
            };
        }
        if i.at != at {
            return Ok(Answer::Next(i.at));
        }
        let (file, n) = (i.file.clone(), data.len() as u64);
        if let Err(e) = self.shared.blocking(move || file.write_at(at, &data)).await {
            *slot = None;
            return Err(e);
        }
        i.at += n;
        if i.at == size {
            let (tell, done) = oneshot::channel();
            i.done = Some(done);
            let (file, shared, raft) = (i.file.clone(), self.shared.clone(), self.raft.clone());
            Runtime::spawn(async move {
                let (d, s) = (shared.o.files.clone(), shared.clone());
                let checked = s.blocking(move || -> io::Result<Snap> {
                    file.sync()?;
                    let (revision, known) = saved::check(&*d, &path).map_err(io::Error::other)?;
                    let (meta, snapshot) = open_snapshot(&*d, &path, revision, &known)?;
                    Ok(Snap { meta, snapshot })
                });
                let r = match checked.await {
                    Ok(s) => raft.install_full_snapshot(vote, s).await.map_err(io::Error::other),
                    Err(e) => Err(e),
                };
                let _ = tell.send(r.map(|r| r.vote));
            });
        }
        Ok(Answer::Next(i.at))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MemberError {
    #[error("{}", .0.as_ref().map_or("there is no leader at the moment".into(), |l| format!("{l} leads")))]
    NotLeader(Option<String>),
    #[error("{0}")]
    Refused(String),
}
fn refused(e: impl std::fmt::Display) -> MemberError {
    MemberError::Refused(e.to_string())
}
/// The lead may have moved in the middle.
fn cut_off(e: RaftError<Types, ClientWriteError<Types>>) -> MemberError {
    match e.forward_to_leader() {
        Some(f) => MemberError::NotLeader(f.leader_node.as_ref().map(|p| p.name.clone())),
        None => refused(e),
    }
}

impl DiskStore {
    /// Answers another member. The transport has proved that it has this key.
    pub async fn answer(&self, key: &PublicKey, e: Envelope) -> Answer {
        self.0.answer(key, e).await.unwrap_or_else(Answer::Refused)
    }
    pub fn members(&self) -> Vec<MemberState> {
        let m = self.0.raft.metrics().borrow_watched().clone();
        let voters: BTreeSet<u64> = m.membership_config.voter_ids().collect();
        let seen = self.0.peers.seen.lock().unwrap();
        let state = |id: &u64, p: &Place| MemberState {
            id: *id,
            place: p.clone(),
            voter: voters.contains(id),
            leads: m.current_leader == Some(*id),
            applied: match *id == m.id {
                true => Some((self.0.shared.view().revision(), Duration::ZERO)),
                false => seen.get(id).map(|s| (s.status.applied, s.at.elapsed())),
            },
            program: match *id == m.id {
                true => Some(self.0.shared.o.program.clone()),
                false => seen.get(id).map(|s| s.status.program.clone()),
            },
            beside: match *id == m.id {
                true => self.0.shared.beside.lock().unwrap().clone(),
                // One that is off has said "I write" last, and nobody can tell who does now.
                false => {
                    seen.get(id).filter(|s| s.at.elapsed() < FRESH).and_then(|s| s.status.beside.clone())
                }
            },
        };
        m.membership_config.nodes().map(|(id, p)| state(id, p)).collect()
    }
    /// The others hear this with the next answer of this member.
    pub fn tell_beside(&self, b: Beside) {
        *self.0.shared.beside.lock().unwrap() = Some(b);
    }
    /// The last record in the log here, as (term, number). Of members without a leader, the one with the greatest pair
    /// has everything that any of them has confirmed. The revision is behind it for a moment.
    pub fn reaches(&self) -> (u64, u64) {
        self.0.shared.log().records.ends().1.unwrap_or_default()
    }
    /// Members that are there and do not know this one. Their votes are missing here.
    pub fn unknown_to(&self) -> Vec<String> {
        let m = self.0.raft.metrics().borrow_watched().membership_config.clone();
        let refusals = self.0.peers.refusals.lock().unwrap();
        let no = |id: &u64| refusals.get(id).is_some_and(|why| why == STRANGER);
        m.nodes().filter(|(id, _)| no(id)).map(|(_, p)| p.name.clone()).collect()
    }
    /// It knows none of these, so it takes nothing from them.
    #[cfg(test)]
    pub(crate) fn strangers(&self, all: &[PublicKey]) -> bool {
        !all.iter().any(|k| self.0.knows(k))
    }
    #[cfg(test)]
    pub(crate) async fn only_these_vote(&self, ids: BTreeSet<u64>) {
        let _ = self.0.raft.change_membership(ChangeMembers::ReplaceAllVoters(ids), true).await;
    }
    /// Gives the lead to this one, whatever else is on its way.
    #[cfg(test)]
    pub(crate) async fn push_to(&self, id: u64) {
        let _ = self.0.pass_to(id).await;
    }
    /// How many sets of voters count now, and whether this member is in the last one.
    #[cfg(test)]
    pub(crate) fn sets(&self) -> (usize, bool) {
        let m = self.0.raft.metrics().borrow_watched().membership_config.clone();
        let sets = m.get_joint_config();
        (sets.len(), sets.last().is_some_and(|s| s.contains(&self.0.shared.id)))
    }
    #[cfg(test)]
    pub(crate) fn next_leader(&self) -> Option<u64> {
        self.0.best(|_| true)
    }
    /// No change of membership is on its way.
    #[cfg(test)]
    pub(crate) fn settled(&self) -> bool {
        let m = self.0.raft.metrics().borrow_watched().clone();
        m.membership_config == m.committed_membership_config
            && m.membership_config.get_joint_config().len() == 1
    }
    #[cfg(test)]
    pub(crate) fn why_alone(&self) -> String {
        format!("{:?} {:?}", *self.0.raft.metrics().borrow_watched(), self.0.peers.refusals.lock().unwrap())
    }
    fn leads(&self) -> Result<u64, MemberError> {
        let l = self.0.leading();
        l.me.ok_or_else(|| MemberError::NotLeader(l.leader.map(|p| p.name)))
    }
    /// Adds a member that copies everything and counts for nothing. Once two of them have caught up, they
    /// become voters together.
    pub async fn add_member(&self, id: u64, place: Place, program: &Program) -> Result<(), MemberError> {
        self.leads()?;
        let _one = self.0.peers.changing.lock().await;
        let format = self.format();
        if program.format < format {
            return Err(refused(format!(
                "the store has format {format}, and the program of {} reads formats up to {}. Install the release \
                 that the others have",
                place.name, program.format
            )));
        }
        let m = self.0.raft.metrics().borrow_watched().membership_config.clone();
        if let Some(old) = m.get_node(&id) {
            return match old.key == place.key {
                true => Ok(()),
                false => Err(refused("this number belongs to another member")),
            };
        }
        if let Some((_, p)) = m.nodes().find(|(_, p)| p.key == place.key || p.name == place.name) {
            return Err(refused(format!("{} is a member already; retire it first", p.name)));
        }
        self.0.raft.add_learner(id, place, false).await.map_err(refused)?;
        Ok(())
    }
    /// The newest format that may be written, as this member has it.
    pub fn format(&self) -> u32 {
        crate::format_of(&*self.0.shared.view().as_snapshot())
    }
    /// Lets everybody write this format. After it no program comes back that cannot read it. Every member has to
    /// have said a moment ago that it can, also those that only learn.
    pub async fn raise_format(&self, to: u32) -> Result<u32, MemberError> {
        let term = self.leads()?;
        // Nobody is taken in meanwhile. A new leader does not take this order any more: it carries the term.
        let _one = self.0.peers.changing.lock().await;
        let now = self.format();
        if to <= now {
            return Ok(now);
        }
        for m in self.members() {
            let why = match (&m.program, m.applied) {
                (Some(p), _) if p.format < to => {
                    format!("{} runs {}, which reads formats up to {}", m.place.name, p.name, p.format)
                }
                (Some(_), Some((_, ago))) if ago < FRESH => continue,
                _ => format!("{} does not answer, so nobody knows what it reads", m.place.name),
            };
            return Err(refused(format!("format {to} is not allowed yet: {why}")));
        }
        self.0.write(crate::disk::raises_format(to, term)).await.map_err(refused)?;
        Ok(to)
    }
    /// Takes members out for good, in one step. Others that have caught up take their place. Refused
    /// when two or four voters would remain.
    pub async fn retire_members(&self, gone: &[u64]) -> Result<(), MemberError> {
        self.leads()?;
        let _one = self.0.peers.changing.lock().await;
        let m = self.0.raft.metrics().borrow_watched().clone();
        let voters: BTreeSet<u64> = m.membership_config.voter_ids().collect();
        let mut new: BTreeSet<u64> = voters.iter().copied().filter(|v| !gone.contains(v)).collect();
        let near = self.0.near().into_iter().filter(|l| !gone.contains(l));
        let near: Vec<u64> = near.take(voters.len() - new.len()).collect();
        // Two of five go and only one can take a place: three vote then, and the new one waits for a second one.
        if !(voters.len() == 5 && new.len() == 3 && near.len() == 1) {
            new.extend(near);
        }
        if ![1, 3, 5].contains(&new.len()) {
            return Err(refused(format!(
                "{} voting members would remain, and only 1, 3 or 5 are allowed. Add another member first",
                new.len()
            )));
        }
        if new != voters {
            self.nobody_left_behind(&voters | &new, gone).await?;
            self.0
                .raft
                .change_membership(ChangeMembers::ReplaceAllVoters(new), true)
                .await
                .map_err(cut_off)?;
        }
        let gone: BTreeSet<u64> =
            m.membership_config.nodes().map(|n| *n.0).filter(|n| gone.contains(n)).collect();
        if !gone.is_empty() {
            let r = self.0.raft.change_membership(ChangeMembers::RemoveNodes(gone.clone()), true).await;
            r.map_err(cut_off)?;
        }
        self.0.peers.seen.lock().unwrap().retain(|id, _| !gone.contains(id));
        Ok(())
    }
    /// Members listen only to whom they know. One that is away learns nothing of new ones, and if those that it knows
    /// go one after the other, it is a stranger when it comes back, and its vote is missing when it is needed.
    /// So whoever goes on voting has to have the newest list before anybody goes.
    async fn nobody_left_behind(&self, voters: BTreeSet<u64>, gone: &[u64]) -> Result<(), MemberError> {
        #[cfg(test)]
        if self.0.shared.o.has(crate::sim::Flaw::RetiresBlindly) {
            return Ok(());
        }
        let end = Instant::now() + FRESH;
        loop {
            let list = self.0.raft.metrics().borrow_watched().membership_config.clone();
            let at = list.log_id().as_ref().map_or(0, |l| l.index());
            let behind =
                |id: &&u64| **id != self.0.shared.id && !(self.0.alive(**id) && self.0.has(**id) >= at);
            let away: Vec<&u64> = voters.iter().filter(behind).collect();
            if away.iter().all(|id| gone.contains(id)) {
                return Ok(());
            }
            if Instant::now() >= end {
                let name = |id: &u64| list.get_node(id).map_or_else(|| id.to_string(), |p| p.name.clone());
                let stay: Vec<_> = away.iter().filter(|id| !gone.contains(id)).map(|id| name(id)).collect();
                let all: Vec<_> = away.iter().map(|id| name(id)).collect();
                let silent = away.iter().any(|id| !gone.contains(id) && !self.0.alive(**id));
                let how = if silent { "is silent" } else { "has not got the newest list of members" };
                return Err(refused(format!(
                    "{} votes and {how}. If another one goes now, it may know \
                     nobody when it comes back, and then nobody may be able to lead. Bring it back first, or take \
                     out who is away: kermanich member retire {}",
                    stay.join(", "),
                    all.join(" ")
                )));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    /// Gives the lead to another member that has everything. Before work on this machine.
    pub async fn hand_over(&self) -> Result<(), MemberError> {
        self.leads()?;
        let to = self.0.best(|_| true).ok_or_else(|| refused("no other member could take over"))?;
        self.0.pass_to(to).await.map_err(refused)?;
        // The other one still needs our answers. Whoever stops after this has done its part.
        let key = self.0.shared.o.place.key;
        let mut l = self.0.leading.clone();
        let other = l.wait_for(|l| l.leader.as_ref().is_some_and(|p| p.key != key));
        match tokio::time::timeout(PASS, other).await {
            Ok(Ok(_)) => Ok(()),
            _ => Err(refused("the other member did not take over in time")),
        }
    }
    /// Could this member take the lead now? `false`: it leads already. Only looks. While the lead is on its way to
    /// somebody, it waits for the end of that.
    pub async fn may_lead(&self, name: &str) -> Result<bool, MemberError> {
        self.0.who_leads().await;
        match self.fit(name) {
            Err(MemberError::NotLeader(Some(l))) if l == name => Ok(false),
            r => r,
        }
    }
    fn fit(&self, name: &str) -> Result<bool, MemberError> {
        self.leads()?;
        let to = self.0.id_of(name)?;
        if to == self.0.shared.id {
            return Ok(false);
        }
        let m = self.0.raft.metrics().borrow_watched().clone();
        let mut sets = m.membership_config.get_joint_config().iter();
        if !sets.all(|s| s.contains(&to)) {
            return Err(refused(format!(
                "{name} has no vote, so it cannot lead. It gets one when it has everything"
            )));
        }
        let seen = self.0.peers.seen.lock().unwrap();
        let Some(s) = seen.get(&to).filter(|s| s.at.elapsed() < 3 * LOOK) else {
            return Err(refused(format!("{name} does not answer")));
        };
        if s.status.room != Room::Enough {
            return Err(refused(format!("the disk of {name} is nearly full, so it would not keep the lead")));
        }
        let behind = m.last_log_index.unwrap_or(0).saturating_sub(self.0.has(to));
        if behind > CLOSE {
            return Err(refused(format!(
                "{name} is {behind} records behind. Ask again when it is up to date"
            )));
        }
        Ok(true)
    }
    /// Gives the lead to this member and to no other. `false`: it had it already. After an error this one leads again
    /// if it can, and the error says who does.
    pub async fn hand_over_to(&self, name: &str) -> Result<bool, MemberError> {
        // Nobody loses their vote meanwhile.
        let _members = self.0.peers.changing.lock().await;
        match self.fit(name) {
            Ok(true) => {}
            // Another order was faster.
            Err(MemberError::NotLeader(Some(l))) if l == name => return Ok(false),
            r => return r,
        }
        let (to, me) = (self.0.id_of(name)?, self.0.shared.o.place.clone());
        let asked = self.0.pass_to(to).await;
        // This one says that it leads only when the other one can no longer take over.
        let now = self.0.who_leads().await.and_then(|l| l.leader);
        let why = asked.err().unwrap_or_else(|| format!("{name} did not take over in time"));
        match now {
            Some(p) if p.name == name => Ok(true),
            Some(p) if p.key == me.key => Err(refused(format!("{why}. {} leads as before", p.name))),
            Some(p) => Err(refused(format!("{why}. {} leads now", p.name))),
            None => Err(refused(format!("{why}, and nobody leads at the moment"))),
        }
    }
}

/// This member does not say that it leads. If the other one was never asked to take over, that ends at once, also when
/// nobody waits for the hand-over any more.
struct Quiet<'a> {
    shared: &'a Shared,
    term: u64,
    asked: bool,
}
impl Quiet<'_> {
    fn until(&self, t: Option<Instant>) {
        *self.shared.quiet_until.lock().unwrap() = t.map(|t| (t, self.term));
        self.shared.wake.notify_waiters();
    }
}
impl Drop for Quiet<'_> {
    fn drop(&mut self) {
        if !self.asked {
            self.until(None);
        }
    }
}

impl Inner {
    /// Waits until this one leads or somebody else does. `None`: nobody for `AGAIN`.
    async fn who_leads(&self) -> Option<Leading> {
        let (mut l, me) = (self.leading.clone(), self.shared.o.place.key);
        let known = l.wait_for(|l| l.me.is_some() || l.leader.as_ref().is_some_and(|p| p.key != me));
        tokio::time::timeout(AGAIN, known).await.ok()?.ok().map(|l| l.clone())
    }
    fn id_of(&self, name: &str) -> Result<u64, MemberError> {
        let m = self.raft.metrics().borrow_watched().membership_config.clone();
        let found = m.nodes().find(|(_, p)| p.name == name).map(|(id, _)| *id);
        found.ok_or_else(|| refused(format!("there is no member {name}")))
    }
    /// The last record that this member is known to have.
    fn has(&self, id: u64) -> u64 {
        let m = self.raft.metrics().borrow_watched().clone();
        let at = m.replication.as_ref().and_then(|r| r.get(&id).cloned()).flatten();
        at.map_or(0, |l| l.index())
    }
    /// Answered a moment ago.
    fn alive(&self, id: u64) -> bool {
        self.peers.seen.lock().unwrap().get(&id).is_some_and(|s| s.at.elapsed() < 3 * LOOK)
    }
    /// Learners that have nearly everything, the furthest first.
    fn near(&self) -> Vec<u64> {
        let m = self.raft.metrics().borrow_watched().clone();
        let voters: BTreeSet<u64> = m.membership_config.voter_ids().collect();
        let Some(replication) = &m.replication else { return vec![] };
        let last = m.last_log_index.unwrap_or(0);
        let mut near: Vec<(u64, u64)> = replication
            .iter()
            .filter(|(id, _)| !voters.contains(id) && **id != self.shared.id && self.alive(**id))
            .filter_map(|(id, at)| Some((at.as_ref()?.index(), *id)))
            .filter(|(at, _)| at + NEAR >= last)
            .collect();
        near.sort_by(|a, b| b.cmp(a));
        near.into_iter().map(|x| x.1).collect()
    }
    /// The voter that is furthest, of those that are fit.
    fn best(&self, fit: impl Fn(&Status) -> bool) -> Option<u64> {
        let m = self.raft.metrics().borrow_watched().clone();
        let seen = self.peers.seen.lock().unwrap();
        let fit = |id: &u64| {
            *id != self.shared.id && seen.get(id).is_some_and(|s| s.at.elapsed() < 3 * LOOK && fit(&s.status))
        };
        let at = |id: &u64| m.replication.as_ref().and_then(|r| r.get(id).cloned()).flatten();
        m.membership_config.voter_ids().filter(fit).max_by_key(|id| (at(id).map(|l| l.index()), *id))
    }
    pub(crate) fn leading(&self) -> crate::Leading {
        self.leading.borrow().clone()
    }

    async fn pass_to(&self, to: u64) -> Result<(), String> {
        let _one = self.peers.passing.lock().await;
        // Also true while the order before this one is still on its way.
        let Some(term) = self.leading().me else {
            return Err("another member was asked to take the lead just now".into());
        };
        let mut quiet = Quiet { shared: &self.shared, term, asked: false };
        quiet.until(Some(Instant::now() + 4 * PASS));
        let mut l = self.leading.clone();
        l.wait_for(|l| l.me.is_none()).await.map_err(|e| e.to_string())?;
        // Nothing new is written now, so the other one can have everything. Asked before that it would refuse, and
        // then nobody leads until the next vote.
        let end = Instant::now() + PASS;
        while self.has(to) < self.raft.metrics().borrow_watched().last_log_index.unwrap_or(0) {
            if Instant::now() >= end {
                return Err("it did not get the last records in time".into());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        quiet.until(Some(Instant::now() + 2 * PASS));
        quiet.asked = true;
        self.raft.trigger().transfer_leader(to).await.map_err(|e| e.to_string())
    }
    /// What the leader does for the group of members.
    async fn tend(&self) {
        let Ok(_one) = self.peers.changing.try_lock() else { return };
        let m = self.raft.metrics().borrow_watched().clone();
        if m.state != ServerState::Leader || self.leading().me.is_none() {
            return;
        }
        let sets = m.membership_config.get_joint_config().clone();
        let voters = sets.last().cloned().unwrap_or_default();
        let own = &self.shared.o.place;
        if sets.len() > 1 {
            // An earlier leader did not finish its change.
            let _ = self.raft.change_membership(ChangeMembers::ReplaceAllVoters(voters), true).await;
        } else if m.membership_config.get_node(&self.shared.id).is_some_and(|p| p != own) {
            let new = BTreeMap::from([(self.shared.id, own.clone())]);
            let _ = self.raft.change_membership(ChangeMembers::SetNodes(new), true).await;
        } else if [1, 3].contains(&voters.len()) {
            let near = self.near();
            if near.len() >= 2 {
                let new = voters.into_iter().chain(near.into_iter().take(2)).collect();
                let _ = self.raft.change_membership(ChangeMembers::ReplaceAllVoters(new), true).await;
            }
        }
        // Its vote was taken away while it led, and openraft lets it lead as long as it is in the list. It is not
        // among those that catch up either, so the other one that lost its vote would wait for a second one for ever.
        // Not before a majority has that change: until then it may still be taken back.
        let settled = sets.len() == 1 && m.membership_config == m.committed_membership_config;
        let voteless = settled && !sets[0].contains(&self.shared.id);
        #[cfg(test)]
        let voteless = voteless && !self.shared.o.has(crate::sim::Flaw::LeadsWithoutVote);
        // An order that fails costs a moment without a leader, so not again at once. Until then it leads on.
        let again = self.peers.passed.lock().unwrap().is_none_or(|t| t.elapsed() > CALM);
        if (voteless || self.shared.room() != Room::Enough)
            && again
            && let Some(to) = self.best(|s| s.room == Room::Enough)
            && m.last_log_index.unwrap_or(0) <= self.has(to) + CLOSE
        {
            *self.peers.passed.lock().unwrap() = Some(Instant::now());
            let _ = self.pass_to(to).await;
        }
    }
    /// Members that applied the same records must have the same content.
    fn compare(&self) {
        let voters: BTreeSet<u64> =
            self.raft.metrics().borrow_watched().membership_config.voter_ids().collect();
        let own: Vec<(u64, u128)> = self.shared.digests.lock().unwrap().iter().copied().collect();
        for (at, mine) in own {
            let mut count: HashMap<u128, usize> = HashMap::new();
            if voters.contains(&self.shared.id) {
                *count.entry(mine).or_default() += 1;
            }
            for s in self.peers.seen.lock().unwrap().values().filter(|s| voters.contains(&s.status.id)) {
                if let Some((_, d)) = s.status.digests.iter().find(|d| d.0 == at) {
                    *count.entry(*d).or_default() += 1;
                }
            }
            let most = count.iter().find(|(_, n)| **n > voters.len() / 2).map(|x| *x.0);
            match most {
                Some(d) if d == mine => _ = self.shared.agreed.fetch_max(at, Ordering::SeqCst),
                Some(_) => return self.shared.differs(at),
                None if count.len() > 1 => {
                    eprintln!("store: members have different content at record {at}, and no majority agrees");
                }
                None => {}
            }
        }
    }
}

/// Asks the others how they are, compares, and lets the leader look after the members.
pub(crate) async fn look_around(store: Weak<Inner>) {
    loop {
        tokio::time::sleep(LOOK).await;
        let Some(i) = store.upgrade() else { return };
        if i.shared.stopped().is_some() {
            return;
        }
        let m = i.raft.metrics().borrow_watched().membership_config.clone();
        for (id, place) in m.nodes().filter(|n| *n.0 != i.shared.id) {
            let (id, place, i) = (*id, place.clone(), i.clone());
            Runtime::spawn(async move {
                let ask = Ask::Status(i.shared.status());
                if let Ok(Answer::Status(s)) = i.peers.ask(id, &place, ask, LOOK).await
                    && s.id == id
                {
                    i.peers.note(s);
                }
            });
        }
        i.compare();
        Runtime::spawn(async move { i.tend().await });
    }
}

// ---- the real network ----

type Waiting = Arc<Mutex<HashMap<u64, oneshot::Sender<Answer>>>>;
#[derive(Clone)]
struct Line {
    out: mpsc::Sender<Arc<(u64, Envelope)>>,
    waiting: Waiting,
    open: Arc<tokio::sync::Semaphore>,
    task: tokio::task::AbortHandle,
}
/// A question that nobody waits for any more got no answer in time. The other machine may have lost its
/// power, and TCP would go on trying for minutes, so the next question starts with a new connection.
struct Asked<'a>(&'a Line, u64);
impl Drop for Asked<'_> {
    fn drop(&mut self) {
        if self.0.waiting.lock().unwrap().remove(&self.1).is_some() {
            self.0.task.abort();
        }
    }
}
/// Votes and heartbeats must not wait behind large messages, so they have a connection of their own.
type Lines = tokio::sync::Mutex<BTreeMap<(Place, bool), Line>>;

/// Connections to other members, with mutual TLS.
pub struct Tls {
    dialer: Dialer,
    lines: Lines,
    next: AtomicU64,
}
impl Tls {
    pub fn new(key: &SecretKey) -> io::Result<Tls> {
        Ok(Tls { dialer: Dialer::new(key)?, lines: Lines::default(), next: AtomicU64::new(1) })
    }
    async fn line(&self, to: &Place, large: bool) -> io::Result<Line> {
        let at = (to.clone(), large);
        if let Some(l) = self.lines.lock().await.get(&at).filter(|l| !l.out.is_closed()) {
            return Ok(l.clone());
        }
        let keys = [to.key];
        let dial = self.dialer.dial(&to.address, &keys, Purpose::Member);
        let stream = tokio::time::timeout(Duration::from_secs(2), dial).await??;
        let (mut r, mut w) = tokio::io::split(stream);
        let (out, mut from) = mpsc::channel::<Arc<(u64, Envelope)>>(64);
        let waiting = Waiting::default();
        let w2 = waiting.clone();
        let task = tokio::spawn(async move {
            let write = async {
                while let Some(m) = from.recv().await {
                    if wire::send(&mut w, &*m).await.is_err() {
                        break;
                    }
                }
            };
            let read = async {
                while let Ok(Some((n, a))) = wire::receive::<(u64, Answer)>(&mut r).await {
                    if let Some(tx) = w2.lock().unwrap().remove(&n) {
                        let _ = tx.send(a);
                    }
                }
            };
            tokio::select! { () = write => {}, () = read => {} }
            drop(from);
            // Whoever waits hears at once that nothing comes.
            w2.lock().unwrap().clear();
        });
        let open = Arc::new(tokio::sync::Semaphore::new(64));
        let l = Line { out, waiting, open, task: task.abort_handle() };
        self.lines.lock().await.insert(at, l.clone());
        Ok(l)
    }
}
impl Wires for Tls {
    fn ask<'a>(&'a self, to: &'a Place, what: Envelope) -> BoxFuture<'a, io::Result<Answer>> {
        Box::pin(async move {
            let large = match &what.ask {
                Ask::Append { records, .. } => !records.is_empty(),
                Ask::Chunk { .. } => true,
                _ => false,
            };
            let l = self.line(to, large).await?;
            let gone = || io::Error::new(io::ErrorKind::ConnectionReset, "the connection broke");
            let _one = l.open.acquire().await.map_err(|_| gone())?;
            let n = self.next.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = oneshot::channel();
            l.waiting.lock().unwrap().insert(n, tx);
            let _asked = Asked(&l, n);
            l.out.send(Arc::new((n, what))).await.map_err(|_| gone())?;
            rx.await.map_err(|_| gone())
        })
    }
}

/// Connections whose key says nothing to us yet, or may not do much: so many in all, and from one address.
#[derive(Clone)]
pub struct Strangers {
    now: Arc<Mutex<BTreeMap<IpAddr, usize>>>,
    all: usize,
    each: usize,
}
impl Default for Strangers {
    fn default() -> Strangers {
        Strangers { now: Arc::default(), all: 256, each: 32 }
    }
}
/// Is given back when it goes.
pub struct Seat(Strangers, IpAddr);
impl Strangers {
    pub fn enter(&self, from: IpAddr) -> Option<Seat> {
        let mut now = self.now.lock().unwrap();
        let here = now.get(&from).copied().unwrap_or(0);
        if now.values().sum::<usize>() >= self.all || here >= self.each {
            return None;
        }
        now.insert(from, here + 1);
        Some(Seat(self.clone(), from))
    }
}
impl Drop for Seat {
    fn drop(&mut self) {
        let mut now = self.0.now.lock().unwrap();
        if let Some(n) = now.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                now.remove(&self.1);
            }
        }
    }
}

/// Answers other members until the store stops.
pub async fn serve(listener: tokio::net::TcpListener, key: &SecretKey, store: DiskStore) -> io::Result<()> {
    let answerer = Arc::new(Answerer::new(key, &[Purpose::Member])?);
    let strangers = Strangers::default();
    loop {
        if store.stopped().is_some() {
            return Ok(());
        }
        let (tcp, from) = match tokio::time::timeout(LOOK, listener.accept()).await {
            Err(_) => continue,
            Ok(Ok(x)) => x,
            Ok(Err(e)) => {
                eprintln!("store: cannot take a connection: {e}");
                tokio::time::sleep(LOOK).await;
                continue;
            }
        };
        let Some(seat) = strangers.enter(from.ip()) else { continue };
        let (answerer, store) = (answerer.clone(), store.clone());
        tokio::spawn(async move {
            let hello = tokio::time::timeout(Duration::from_secs(5), answerer.accept(tcp)).await;
            let Ok(Ok((stream, key, _))) = hello else { return };
            if store.0.knows(&key) {
                drop(seat);
                talk(stream, key, store).await;
            } else {
                // Perhaps a member that we have not heard of. It gets an answer, and dials again.
                let (mut r, mut w) = tokio::io::split(stream);
                let ask = wire::receive_up_to::<(u64, Envelope)>(&mut r, wire::FIRST_FRAME);
                if let Ok(Ok(Some((n, e)))) = tokio::time::timeout(Duration::from_secs(5), ask).await {
                    let a = store.answer(&key, e).await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), wire::send(&mut w, &(n, a))).await;
                }
            }
        });
    }
}
async fn talk(
    s: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + 'static,
    key: PublicKey,
    store: DiskStore,
) {
    let (mut r, mut w) = tokio::io::split(s);
    let (out, mut from) = mpsc::channel::<(u64, Answer)>(64);
    let writer = tokio::spawn(async move {
        while let Some(a) = from.recv().await {
            if wire::send(&mut w, &a).await.is_err() {
                break;
            }
        }
    });
    while let Ok(Some((n, e))) = wire::receive::<(u64, Envelope)>(&mut r).await {
        if store.stopped().is_some() {
            break;
        }
        let (out, store) = (out.clone(), store.clone());
        tokio::spawn(async move {
            let a = store.answer(&key, e).await;
            let _ = out.send((n, a)).await;
        });
    }
    writer.abort();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_member_that_was_taken_out_is_not_known_for_ever() {
        let key = |n| PublicKey([n; 32]);
        let status = |applied, keys: &[u8]| {
            let place = |n: &u8| Place { name: format!("m{n}"), address: "127.0.0.1:1".into(), key: key(*n) };
            let places = keys.iter().map(place).collect();
            Status {
                id: 1,
                applied,
                room: Room::Enough,
                digests: vec![],
                places,
                program: Program::this(),
                beside: None,
            }
        };
        let mut t = Told::default();
        t.hear(&status(10, &[1, 2, 3]));
        assert!(t.knows(&key(2), 5));
        assert!(!t.knows(&key(9), 5));
        t.hear(&status(20, &[1, 3, 4]));
        assert!(!t.knows(&key(2), 5) && t.knows(&key(4), 5));
        // Somebody who is behind changes nothing.
        t.hear(&status(10, &[1, 2, 3]));
        assert!(!t.knows(&key(2), 5) && t.knows(&key(4), 5));
        // The own list is as new, so only that counts.
        assert!(!t.knows(&key(4), 20));
    }
}
