//! The conversation with the agent of one node.
//!
//! Rows say what a node should have; this file sends what it does not have yet and writes down what
//! it answers. A copy that nobody mentions is never taken for gone: only the node itself can say
//! so, in its complete list after it connects or by `Gone`.
use crate::{
    builtin::volume::reported,
    compile::assignment,
    courier::PlacementFile,
    db::{CopyRow, Db, NodeRow, View, VolumeRow, WriteError},
    health::Book,
    network,
    nodes::{self, MachineRow, NodeState},
    traffic::{self, Routes},
    usage::History,
};
use kermanich_model::{Id, Value};
use kermanich_proto::{
    backup::{BACKS_UP, BackupOrder},
    network::{List, NetworkState},
    node::{
        CopyState, CoreAt, Edge, FromNode, Held, Hello, JoinAnswer, JoinRequest, MOVES, Moving, PROTOCOL,
        PROTOCOL_MAX, Phase, Pulse, SPEAKS_BGP, Services, SessionEvent, SessionOrder, ToNode, Trimmed,
        VolumeOrder, VolumeState, WAYS_OUT,
    },
    numbers::ProxyState,
    tls::PublicKey,
    version::Program,
    wire::Link,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::Ipv4Addr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::mpsc, time::Instant};

/// A node that does not confirm within this time must not keep old copies alive for ever.
const CONFIRM: Duration = Duration::from_secs(10);
/// Between two looks at everything, if nothing happens.
const ROUND: Duration = Duration::from_secs(60);
const OUTPUT: usize = 4_000;
/// A node says who it is at once. So long may it take, also when the line is bad.
pub const FIRST: Duration = Duration::from_secs(10);

/// What is known about connected nodes, in memory only.
pub struct Nodes {
    live: Mutex<BTreeMap<Id, Live>>,
    /// Objects that a driver should look at again.
    pub(crate) wake: mpsc::UnboundedSender<Id>,
    pub usage: Mutex<History>,
    pub health: Mutex<Book>,
    /// When each node was heard last, also those that are not connected now.
    heard: Mutex<BTreeMap<Id, u64>>,
    /// Questions to neighbours that nobody has answered yet.
    questions: Mutex<BTreeMap<u64, Question>>,
    cores: Mutex<Vec<CoreAt>>,
    /// Questions to a cloud about machines that want to join.
    pub(crate) proofs: tokio::sync::Semaphore,
    picture: tokio::sync::Mutex<Option<Arc<Picture>>>,
}
/// What all nodes are told about, made once for a revision and not once for each node.
struct Picture {
    v: View,
    at: Instant,
    copies: BTreeMap<Id, Vec<CopyRow>>,
    network: NetworkState,
    services: Services,
    edge: Edge,
    moving: Moving,
}
/// A permission can end without any change of the store.
const PICTURE: Duration = Duration::from_secs(5);
/// Below this many entries a list is sent in full. A change costs two checksums over all of it.
const SMALL: usize = if cfg!(test) { 2 } else { 100 };
/// Who was asked and has not answered yet, and where the answers go.
type Question = (BTreeSet<Id>, mpsc::Sender<(Id, bool)>);
pub struct Live {
    connection: u64,
    pub protocol: u32,
    boot: String,
    pub name: String,
    out: mpsc::Sender<ToNode>,
    /// The program of its agent.
    program: Program,
    pub pulse: Pulse,
    /// Copies that the node has and the core does not know. They are left alone.
    pub strays: Vec<Id>,
    sent_edges: Vec<(u64, Routes)>,
    served: Option<Routes>,
    refused: Option<String>,
    /// Routes that its proxy does not serve as it was told, and why. All others are in force.
    left_out: Routes,
    /// What it has confirmed about services is true for the store up to here.
    confirmed: u64,
    /// Why it could not do what it was told about services.
    services_refused: Option<String>,
    /// Why it keeps older rules for the network than it was told, and the revision of those that it refused.
    pub network_refused: Option<(u64, String)>,
    pub proxy: Option<ProxyState>,
    sessions: BTreeMap<Id, mpsc::Sender<SessionEvent>>,
}
impl Nodes {
    pub fn new() -> (Arc<Nodes>, mpsc::UnboundedReceiver<Id>) {
        let (wake, wakes) = mpsc::unbounded_channel();
        let n = Nodes {
            live: Mutex::default(),
            wake,
            usage: Mutex::default(),
            health: Mutex::default(),
            heard: Mutex::default(),
            questions: Mutex::default(),
            cores: Mutex::default(),
            proofs: tokio::sync::Semaphore::new(crate::proof::AT_ONCE),
            picture: Default::default(),
        };
        (Arc::new(n), wakes)
    }
    /// Where nodes and people reach the cores now.
    pub fn cores(&self) -> Vec<CoreAt> {
        self.cores.lock().unwrap().clone()
    }
    /// An empty list says nothing and changes nothing.
    pub fn set_cores(&self, new: Vec<CoreAt>) {
        if new.is_empty() || *self.cores.lock().unwrap() == new {
            return;
        }
        self.cores.lock().unwrap().clone_from(&new);
        for out in self.each(|_, l| (l.protocol >= 2).then(|| l.out.clone())).into_iter().flatten() {
            let _ = out.try_send(ToNode::Cores(new.clone()));
        }
    }
    pub fn last_pulse(&self, node: &Id) -> Option<u64> {
        self.heard.lock().unwrap().get(node).copied()
    }
    pub(crate) fn note(&self, node: &Id, now: u64) {
        self.heard.lock().unwrap().insert(node.clone(), now);
    }
    /// Asks up to three nodes whether `about` still answers them. `None`: nobody could say. The second
    /// value: zones other than its own from which it is not seen.
    /// `near` are nodes with their zones. Those that are asked lie in different ones, as far as possible.
    pub async fn ask_neighbours(
        &self,
        near: &[(Id, String)],
        about: &Id,
        zone: &str,
        now: u64,
    ) -> (Option<bool>, BTreeSet<String>) {
        let (tx, mut rx) = mpsc::channel(3);
        let about_hash = u64::from_str_radix(&Value::text(about.as_str()).digest()[..12], 16).unwrap_or(0);
        let question = now ^ about_hash;
        let mut zones: BTreeMap<Id, String> = BTreeMap::new();
        let outs: Vec<(Id, mpsc::Sender<ToNode>)> = {
            let live = self.live.lock().unwrap();
            let there = |n: &(Id, String)| live.get(&n.0).filter(|l| l.protocol >= 2).map(|l| (n.clone(), l));
            let mut can: Vec<((Id, String), &Live)> = near.iter().filter_map(there).collect();
            let from = (now / 1000) as usize % can.len().max(1);
            can.rotate_left(from);
            // First one of each zone, then a second one, and so on.
            let mut turn: BTreeMap<String, usize> = BTreeMap::new();
            let mut can: Vec<_> = can
                .into_iter()
                .map(|(n, l)| {
                    let t = turn.entry(n.1.clone()).or_default();
                    *t += 1;
                    (*t, n, l)
                })
                .collect();
            can.sort_by_key(|x| x.0);
            can.truncate(3);
            zones.extend(can.iter().map(|x| x.1.clone()));
            can.into_iter().map(|(_, n, l)| (n.0, l.out.clone())).collect()
        };
        let asked = outs.len();
        self.questions.lock().unwrap().insert(question, (outs.iter().map(|o| o.0.clone()).collect(), tx));
        for (_, o) in outs {
            let _ = o.try_send(ToNode::DoYouSee { question, node: about.clone() });
        }
        let (mut seen, mut unseen_by) = (None, BTreeSet::new());
        let limit = Instant::now() + Duration::from_secs(2);
        for _ in 0..asked {
            match tokio::time::timeout_at(limit, rx.recv()).await {
                Ok(Some((_, true))) => {
                    seen = Some(true);
                    break;
                }
                Ok(Some((by, false))) => {
                    seen = Some(false);
                    unseen_by.extend(zones.remove(&by).filter(|z| !z.is_empty() && z != zone));
                }
                _ => break,
            }
        }
        self.questions.lock().unwrap().remove(&question);
        (seen, unseen_by)
    }
    /// Only those that were asked are heard, each of them once.
    fn answered(&self, question: u64, by: &Id, seen: bool) {
        if let Some((asked, to)) = self.questions.lock().unwrap().get_mut(&question)
            && asked.remove(by)
        {
            let _ = to.try_send((by.clone(), seen));
        }
    }
    /// Nodes whose numbers belong to an answer: all that are connected, and those that are not but may still
    /// send requests. One that is lost does not count any more, or it would hold up everything.
    pub fn expected(&self, v: &View) -> Vec<Id> {
        let mut all: BTreeSet<Id> = self.each(|id, _| id.clone()).into_iter().collect();
        let there = |m: &MachineRow| !matches!(m.state, NodeState::Lost) && m.dead.is_none();
        all.extend(crate::nodes::machines(v).into_iter().filter(there).map(|m| m.node));
        all.into_iter().collect()
    }
    pub fn each<T>(&self, mut f: impl FnMut(&Id, &Live) -> T) -> Vec<T> {
        self.live.lock().unwrap().iter().map(|(i, l)| f(i, l)).collect()
    }
    /// The boot of a machine that is connected now.
    pub fn boot(&self, node: &Id) -> Option<String> {
        self.live.lock().unwrap().get(node).map(|l| l.boot.clone())
    }
    /// Its own clock, as it said last.
    pub fn clock(&self, node: &Id) -> Option<u64> {
        self.live.lock().unwrap().get(node).map(|l| l.pulse.clock)
    }
    /// An order that may get lost: whoever gives it does so again until it is done.
    pub fn care(&self, node: &Id, order: kermanich_proto::care::CareOrder) {
        if let Some(l) = self.live.lock().unwrap().get(node) {
            let m = ToNode::Care(order);
            if readable(&l.program, &l.name, &m) {
                let _ = l.out.try_send(m);
            }
        }
    }
    fn with<T>(&self, node: &Id, connection: u64, f: impl FnOnce(&mut Live) -> T) -> Option<T> {
        self.live.lock().unwrap().get_mut(node).filter(|l| l.connection == connection).map(f)
    }
    /// Hash of what the proxies serve for this route, and why they refused something newer.
    pub fn route(&self, id: &str) -> (Option<String>, Option<String>) {
        let live = self.live.lock().unwrap();
        let left = |l: &Live| l.left_out.get(id).map(|why| (why.clone(), l.served.clone()));
        if let Some((why, served)) = live.values().find_map(left) {
            return (served.map(|s| s.get(id).cloned().unwrap_or_default()), Some(why));
        }
        let served = live.values().find_map(|l| l.served.as_ref());
        let refused = live.values().find_map(|l| l.refused.clone());
        (served.map(|s| s.get(id).cloned().unwrap_or_default()), refused)
    }
    /// Whether the proxy of this machine answers for a token of an authority. `None`: it does not speak to us.
    pub fn proves(&self, node: &Id, token: &str) -> Option<bool> {
        let live = self.live.lock().unwrap();
        let l = live.get(node)?;
        Some(l.served.as_ref().is_some_and(|s| s.contains_key(&traffic::proof(token))))
    }
    /// A node that goes on with older rules for the network, and why.
    pub fn behind(&self) -> Option<String> {
        let live = self.live.lock().unwrap();
        live.values().find_map(|l| Some(format!("{}: {}", l.name, l.network_refused.as_ref()?.1)))
    }
    /// Nodes that have no room for a new volume of this size, as far as they have told. `coming`: what was
    /// ordered there and is not made yet.
    pub fn without_room(&self, bytes: u64, coming: impl Fn(&Id) -> u64) -> Vec<Id> {
        let live = self.live.lock().unwrap();
        let full = |(id, l): (&Id, &Live)| {
            let p = l.pulse.pool?;
            let free = p.bytes.saturating_sub(p.promised).saturating_sub(coming(id));
            (bytes > free || p.used >= kermanich_proto::disk::CLOSED).then(|| id.clone())
        };
        live.iter().filter_map(full).collect()
    }
    /// What this node said last about its disk for volumes. It looks every 100 s, so what was just made is not in it.
    pub fn pool(&self, node: &Id) -> Option<kermanich_proto::node::Pool> {
        self.live.lock().unwrap().get(node)?.pulse.pool
    }
    /// How full the disk for volumes of this node is, in percent.
    pub fn pool_used(&self, node: &Id) -> Option<u8> {
        self.live.lock().unwrap().get(node)?.pulse.pool.map(|p| p.used)
    }
    /// Have all connected nodes confirmed the services as the store had them at this revision? With it:
    /// why one of them could not.
    pub fn confirmed(&self, revision: u64) -> (bool, Option<String>) {
        let live = self.live.lock().unwrap();
        let why = live.values().find_map(|l| Some(format!("{}: {}", l.name, l.services_refused.as_ref()?)));
        (!live.is_empty() && live.values().all(|l| l.confirmed >= revision), why)
    }
    /// Opens logs or a command in a copy. Dropping the receiver does not end it: send `Close`.
    pub async fn open(
        &self,
        node: &Id,
        session: &Id,
        order: SessionOrder,
    ) -> Option<mpsc::Receiver<SessionEvent>> {
        // Room for a full window, what confirms input, and the end.
        let (tx, rx) = mpsc::channel(600);
        let m = ToNode::Session { session: session.clone(), order };
        let out = {
            let mut live = self.live.lock().unwrap();
            let l = live.get_mut(node)?;
            if !readable(&l.program, &l.name, &m) {
                return None;
            }
            l.sessions.insert(session.clone(), tx);
            l.out.clone()
        };
        out.send(m).await.ok()?;
        Some(rx)
    }
    pub async fn order(&self, node: &Id, session: &Id, order: SessionOrder) {
        let m = ToNode::Session { session: session.clone(), order };
        let live = |l: &Live| readable(&l.program, &l.name, &m).then(|| l.out.clone());
        let out = self.live.lock().unwrap().get(node).and_then(live);
        if let Some(out) = out {
            let _ = out.send(m).await;
        }
    }
    pub fn close(&self, node: &Id, session: &Id) {
        let mut live = self.live.lock().unwrap();
        let Some(l) = live.get_mut(node) else { return };
        if l.sessions.remove(session).is_some() {
            let end = ToNode::Session { session: session.clone(), order: SessionOrder::Close };
            if let Err(mpsc::error::TrySendError::Full(end)) = l.out.try_send(end) {
                // A program that somebody started must not go on because the line was busy.
                let out = l.out.clone();
                tokio::spawn(async move { out.send(end).await });
            }
        }
    }
}

#[derive(Clone)]
pub struct Links {
    pub db: Db,
    pub nodes: Arc<Nodes>,
    /// To ask a cloud who a machine is.
    pub engines: Arc<crate::engines::Engines>,
    pub placements: Arc<PlacementFile>,
    pub installation: String,
    /// Changes when the store was restored from a copy.
    pub history: String,
}
/// What this connection has sent, so that nothing is sent twice.
struct Conversation {
    links: Links,
    program: Program,
    name: String,
    node: Id,
    connection: u64,
    out: mpsc::Sender<ToNode>,
    /// On the node when it connected, or sent since.
    there: BTreeSet<Id>,
    stopped: BTreeSet<Id>,
    /// For copies that have to stop: the picture of services that no longer has them, and since when.
    drained: BTreeMap<Id, (u64, Instant)>,
    volumes: BTreeMap<Id, u64>,
    /// Its agent makes backups of volumes.
    backs_up: bool,
    /// Orders for them that were sent, each by its run.
    backups: BTreeMap<Id, BackupOrder>,
    services: Option<Services>,
    /// With all certificates, and whether it was sent with them.
    edge: Option<(Edge, bool)>,
    /// Its agent can take over addresses.
    moves: bool,
    speaks: bool,
    /// It opens ways out by name. Another one would not see the list, and then miss that its state differs.
    ways_out: bool,
    moving: Option<Moving>,
    network: Option<NetworkState>,
    /// When it is sent again after a refusal, and how often that was done.
    network_again: Option<(Instant, u32)>,
    /// The key in its row when it came. `None`: it has no row.
    key: Option<Option<PublicKey>>,
    protocol: u32,
    applied: u64,
    /// Newest revision at which the services were the same as in `services`.
    same_until: u64,
}
type Over = String;
fn gone<T>(_: mpsc::error::SendError<T>) -> Over {
    "the node closed the connection".into()
}

impl Links {
    /// Talks to one node until either side ends it. The result says why.
    /// `key` is what TLS has proven. Without it the node came over the socket of this machine.
    pub async fn serve(
        self,
        mut link: Link<ToNode, FromNode>,
        key: Option<PublicKey>,
        from: Option<std::net::IpAddr>,
    ) -> Over {
        self.talk(&mut link, key, from).await.err().unwrap_or_default()
    }
    /// Answers a machine that is no node yet until a person has decided.
    async fn join(&self, link: &mut Link<ToNode, FromNode>, q: JoinRequest, key: PublicKey) -> Over {
        let mut last = None;
        loop {
            let mut answer = None;
            let cores = self.nodes.cores();
            let ask = |v: &View, tx: &mut crate::db::Tx| {
                answer = Some(nodes::join(v, tx, &q, &key, &self.installation, &cores));
            };
            if let Err(e) = self.change(ask).await {
                return e;
            }
            let over = !matches!(answer, Some(JoinAnswer::Pending { .. }));
            if answer != last
                && let Some(a) = &answer
                && link.out.send(ToNode::Joining(a.clone())).await.is_err()
            {
                return "the machine stopped waiting".into();
            }
            last = answer;
            if over {
                let _ = tokio::time::timeout(Duration::from_secs(2), link.inn.recv()).await;
                return "the machine has its answer".into();
            }
            tokio::select! {
                m = link.inn.recv() => if m.is_none() { return "the machine stopped waiting".into() },
                () = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        }
    }
    /// Two live machines with one key: one of them is a copy of the other, and nobody can tell which.
    async fn twin(&self, h: &Hello) -> Result<(), Over> {
        let now = self.db.world.now();
        let other = self.nodes.live.lock().unwrap().get(&h.node).is_some_and(|l| l.boot != h.boot);
        let fresh = self.nodes.last_pulse(&h.node).is_some_and(|at| at + 6_000 > now);
        if !other || !fresh {
            return Ok(()); // The old connection is what a restart left behind.
        }
        let why = "two live machines show the key of this node";
        self.change(|v, tx| {
            if let Some(m) = v.row::<MachineRow>(h.node.as_str()).filter(|m| m.blocked.is_none()) {
                tx.audit(None, why, Value::map([("node", m.name.as_str().into())]));
                tx.put(MachineRow { blocked: Some(why.into()), ..m });
            }
        })
        .await?;
        Err(why.into())
    }
    async fn talk(
        self,
        link: &mut Link<ToNode, FromNode>,
        key: Option<PublicKey>,
        from: Option<std::net::IpAddr>,
    ) -> Result<(), Over> {
        let first = tokio::time::timeout(FIRST, link.inn.recv()).await;
        let hello = match first.map_err(|_| "it did not say who it is")? {
            Some(FromNode::Hello(h)) => h,
            Some(FromNode::Join(q)) => {
                return Err(match key {
                    // One answer for each signature. The machine comes again with a new one.
                    Some(k) if q.proof.is_some() => {
                        let answer = self.prove(&q, &k, from).await;
                        let _ = link.out.send(ToNode::Joining(answer)).await;
                        let _ = tokio::time::timeout(Duration::from_secs(2), link.inn.recv()).await;
                        "the machine has its answer".into()
                    }
                    Some(k) => self.join(link, *q, k).await,
                    None => "a machine joins over the network, where it proves its key".into(),
                });
            }
            Some(_) => return Err("the first message was not Hello".into()),
            None => return Err("closed before Hello".into()),
        };
        let protocol = hello.protocol_max.min(PROTOCOL_MAX);
        let mut refusal = None;
        if !hello.program.works_with(&Program::this()) {
            refusal = Some(format!(
                "the agent is release {} and this core release {}. Only neighbours work together. Nothing on the \
                 node changes",
                hello.program.release,
                Program::this().release
            ));
        }
        if protocol < hello.protocol_min.max(PROTOCOL) {
            refusal = Some(format!(
                "this core speaks protocol {PROTOCOL} to {PROTOCOL_MAX}, the node {} to {}. Nothing on the node \
                 changes",
                hello.protocol_min, hello.protocol_max
            ));
        }
        if refusal.is_none() {
            let mut r = Ok(());
            self.change(|v, tx| r = nodes::admit(v, tx, &hello, key.as_ref())).await?;
            refusal = r.err();
        }
        if refusal.is_none() {
            refusal = self.twin(&hello).await.err();
        }
        if let Some(why) = refusal {
            let _ = link.out.send(ToNode::Refused { why: why.clone() }).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            return Err(why);
        }
        let now = self.db.world.now();
        let welcome = ToNode::Welcome {
            protocol,
            installation: self.installation.clone(),
            now,
            term: self.db.term(),
            history: self.history.clone(),
            program: Program::this(),
            format: self.db.view().format(),
            identity: self.db.view().identity().unwrap_or_default(),
        };
        link.out.send(welcome).await.map_err(gone)?;
        let held = match link.inn.recv().await {
            Some(FromNode::Holding(h)) => h,
            _ => return Err("the second message was not the list of copies".into()),
        };
        self.remember(&hello).await?;
        // Watch first, then look: nothing in between is missed.
        let mut watch = self.db.store().watch(self.db.view().revision()).map_err(|e| e.to_string())?;
        let connection = u64::from_str_radix(&Value::text(self.db.world.id().to_string()).digest()[..16], 16)
            .unwrap_or_default();
        let node = hello.node.clone();
        let strays = self.arrived(&node, &held).await?;
        self.nodes.live.lock().unwrap().insert(
            node.clone(),
            Live {
                connection,
                protocol,
                boot: hello.boot.clone(),
                name: hello.name.clone(),
                out: link.out.clone(),
                program: hello.program.clone(),
                pulse: Pulse::default(),
                strays,
                sent_edges: vec![],
                served: None,
                refused: None,
                left_out: Routes::new(),
                confirmed: 0,
                services_refused: None,
                network_refused: None,
                proxy: None,
                sessions: BTreeMap::new(),
            },
        );
        self.nodes.note(&node, self.db.world.now());
        let cores = self.nodes.cores();
        if protocol >= 2 && !cores.is_empty() {
            link.out.send(ToNode::Cores(cores)).await.map_err(gone)?;
        }
        // A node that holds an older revision, or cannot read what it has, gets the assignment again.
        let there = {
            let v = self.db.view();
            let fine =
                |h: &&Held| v.copy(&h.copy).is_none_or(|r| r.stop.is_some() || r.revision <= h.revision);
            held.iter().filter(fine).map(|h| h.copy.clone()).collect()
        };
        let moves = hello.features.iter().any(|f| f == MOVES);
        let speaks = hello.features.iter().any(|f| f == SPEAKS_BGP);
        let ways_out = hello.features.iter().any(|f| f == WAYS_OUT);
        let backs_up = hello.features.iter().any(|f| f == BACKS_UP);
        let proven = self.db.view().row::<MachineRow>(node.as_str()).map(|m| m.key);
        let mut c = Conversation {
            links: self.clone(),
            program: hello.program.clone(),
            name: hello.name.clone(),
            node: node.clone(),
            connection,
            out: link.out.clone(),
            there,
            stopped: BTreeSet::new(),
            drained: BTreeMap::new(),
            volumes: BTreeMap::new(),
            backs_up,
            backups: BTreeMap::new(),
            services: None,
            edge: None,
            moves,
            speaks,
            ways_out,
            moving: None,
            network: None,
            network_again: None,
            key: proven,
            protocol,
            applied: 0,
            same_until: 0,
        };
        let result = async {
            let v = self.db.view();
            for h in &held {
                if v.copy(&h.copy).is_some_and(|r| r.stop.is_none() && r.revision <= h.revision) {
                    c.send(ToNode::Keep { copy: h.copy.clone() }).await?;
                }
            }
            c.refresh().await?;
            // After the new list of services, which no longer names them.
            let over = v.row::<MachineRow>(node.as_str()).map(|m| m.over).unwrap_or_default();
            for copy in over {
                c.send(ToNode::Stop { copy: copy.clone(), reason: OVER.into() }).await?;
                c.stopped.insert(copy);
            }
            c.send(ToNode::AllSent { revision: v.revision() }).await?;
            // Drains and permissions end without any change of the store. What a node says in between must not
            // put this off.
            let mut round = Instant::now() + ROUND;
            loop {
                let waiting = c.drained.iter().filter(|(i, _)| !c.stopped.contains(*i)).map(|(_, d)| d.1 + CONFIRM);
                let waiting = waiting.chain(c.network_again.map(|a| a.0));
                let next = waiting.min().map_or(round, |w| w.min(round));
                tokio::select! {
                    m = link.inn.recv() => match m {
                        None => return Err("the node closed the connection".into()),
                        Some(m) => if c.hear(m).await? {
                            c.refresh().await?;
                        },
                    },
                    w = watch.recv() => {
                        if w.is_none() {
                            watch = self.db.store().watch(self.db.view().revision()).map_err(|e| e.to_string())?;
                        }
                        // Several changes often come together: one look is enough for all of them.
                        tokio::time::sleep(Duration::from_millis(10)).await;
                        while watch.try_recv().is_ok() {}
                        c.refresh().await?;
                    }
                    _ = tokio::time::sleep_until(next) => {
                        round = Instant::now() + ROUND;
                        c.refresh().await?;
                    }
                }
            }
        }
        .await;
        let mut live = self.nodes.live.lock().unwrap();
        if live.get(&node).is_some_and(|l| l.connection == connection) {
            live.remove(&node);
        }
        result
    }

    async fn remember(&self, h: &Hello) -> Result<(), Over> {
        self.change(|v, tx| {
            let old = v.row::<NodeRow>(h.node.as_str());
            let mut h = h.clone();
            if let Some(o) = old.as_ref().filter(|_| h.tunnel_key.is_empty()) {
                // It cannot read its key, and the kernel may still have it. The others go on asking for the node in
                // the tunnel, and see for themselves whether anything comes through (`node`, `neighbours.rs`).
                h.tunnel_key.clone_from(&o.hello.tunnel_key);
            }
            if old.as_ref().is_none_or(|o| o.hello != h) {
                let again = old.as_ref().is_some_and(|o| !o.hello.boot.is_empty() && o.hello.boot != h.boot);
                let booted = if again { tx.now } else { old.as_ref().map_or(0, |o| o.booted) };
                tx.put(NodeRow { rev: old.map_or(0, |o| o.rev), hello: h, booted });
            }
        })
        .await
    }
    /// Compares the complete list of a node with our rows. Returns what we do not know.
    async fn arrived(&self, node: &Id, held: &[Held]) -> Result<Vec<Id>, Over> {
        let there: BTreeSet<&Id> = held.iter().map(|h| &h.copy).collect();
        self.change(|v, tx| {
            for mut c in v.rows::<CopyRow>("").into_iter().filter(|c| c.node == *node && !c.is_over()) {
                let job_ran = c.run.is_some() && c.phase.is_some();
                if !there.contains(&c.id) && (c.stop.is_some() || job_ran) {
                    // The node is the authority for what it runs, and this is its complete list.
                    c.lost = true;
                    tx.put(c);
                }
            }
        })
        .await?;
        self.change(|v, tx| {
            let Some(mut m) = v.row::<MachineRow>(node.as_str()) else { return };
            let before = m.over.len();
            m.over.retain(|i| there.contains(i));
            if m.over.len() < before {
                tx.put(m);
            }
        })
        .await?;
        let v = self.db.view();
        Ok(held.iter().map(|h| &h.copy).filter(|i| v.copy(i).is_none()).cloned().collect())
    }
    pub(crate) async fn change(&self, mut f: impl FnMut(&View, &mut crate::db::Tx)) -> Result<(), Over> {
        loop {
            let v = self.db.view();
            let mut tx = self.db.tx("node");
            tx.urgent = true;
            f(&v, &mut tx);
            match self.db.commit(tx).await {
                Ok(_) => return Ok(()),
                Err(WriteError::Conflict(_)) => crate::world::sleep_ms(1).await,
                Err(e) => return Err(e.to_string()),
            }
        }
    }
}

/// An agent ends the connection at a word that it does not know, and then does nothing at all any more. Whoever plans
/// such an order asks for the feature first, so this is only for a place that forgot it.
fn readable(by: &Program, name: &str, m: &ToNode) -> bool {
    let word = crate::words::unreadable(by, "to-node", m);
    if let Some(w) = &word {
        eprintln!("core: {name} is not told `{w}`: its agent reads formats up to {}", by.format);
    }
    word.is_none()
}
/// Between what is wrong and what a person can do about it.
pub const UNNEEDED: &str = " If nobody needs it, ";
const OVER: &str = "it counts as over, and others may have its place";
/// 30 s, then longer up to 8 minutes. The node itself tries sooner.
fn again_after(n: u32) -> Duration {
    Duration::from_secs(30 << n.min(4))
}
impl Conversation {
    async fn send(&self, m: ToNode) -> Result<(), Over> {
        // `kermanich upgrade` brings a new agent, and its first question gets all of it again.
        if !readable(&self.program, &self.name, &m) {
            return Ok(());
        }
        self.out.send(m).await.map_err(gone)
    }
    async fn picture(&self) -> Arc<Picture> {
        // Whoever waits here finds what the one before has made.
        let mut last = self.links.nodes.picture.lock().await;
        let v = self.links.db.view();
        if let Some(p) = last.as_ref().filter(|p| p.v.revision() == v.revision() && p.at.elapsed() < PICTURE)
        {
            return p.clone();
        }
        let mut copies: BTreeMap<Id, Vec<CopyRow>> = BTreeMap::new();
        for c in v.rows::<CopyRow>("").into_iter().filter(|c| !c.is_over()) {
            copies.entry(c.node.clone()).or_default().push(c);
        }
        let installation = &self.links.installation;
        let new = Arc::new(Picture {
            at: Instant::now(),
            copies,
            network: network::picture(&v, &self.links.nodes.cores(), installation, self.links.db.world.now()),
            services: traffic::services(&v, installation),
            edge: traffic::edge(&v),
            moving: crate::builtin::moving::row(&v, self.links.db.world.now()),
            v,
        });
        *last = Some(new.clone());
        new
    }
    /// Sends everything that the node does not have yet.
    async fn refresh(&mut self) -> Result<(), Over> {
        let p = self.picture().await;
        let v = &p.v;
        self.still_ours(v)?;
        // After a restore a node may say hello, so that nobody takes it for dead. It gets no orders.
        if crate::backup::held(v).is_some() {
            return Ok(());
        }
        let placements = self.links.placements.update(v);
        placements.map_err(|e| format!("cannot write the placement table: {e}"))?;
        for r in traffic::volume_orders(v, &self.node) {
            if self.volumes.get(&r.volume).is_none_or(|sent| *sent < r.order) {
                let Some(want) = crate::builtin::volume::order(v, &r) else { continue };
                self.volumes.insert(r.volume.clone(), r.order);
                let o = VolumeOrder { volume: r.volume, revision: r.order, want, closed_for: r.closed_for };
                self.send(ToNode::Volume(o)).await?;
            }
        }
        if self.backs_up {
            for o in crate::histories::orders(v, &self.node) {
                let run = match &o {
                    BackupOrder::Make { run, .. } | BackupOrder::Stop { run } | BackupOrder::Test { run } => {
                        run.clone()
                    }
                };
                if self.backups.get(&run) != Some(&o) {
                    self.backups.insert(run, o.clone());
                    self.send(ToNode::Backup(o)).await?;
                }
            }
        }
        let mine: &[CopyRow] = p.copies.get(&self.node).map_or(&[], Vec::as_slice);
        for c in mine.iter().filter(|c| c.stop.is_none()) {
            if self.there.contains(&c.id) {
                continue;
            }
            let Some(t) = v.template(&c.workload, &c.version) else {
                return Err(format!("the template {} of copy {} is missing", c.version, c.id));
            };
            self.send(ToNode::Assign(Box::new(assignment(&t, c)))).await?;
            self.there.insert(c.id.clone());
        }
        // The way to a copy is open before anybody is told to call it.
        self.network(&p.network).await?;
        self.services(&p.services, v.revision()).await?;
        let keys = v.row::<MachineRow>(self.node.as_str()).is_some_and(|m| traffic::may_have_keys(v, &m));
        self.edge(&p.edge, keys).await?;
        self.moving(&p.moving).await?;

        // Out of the traffic first, then the order to stop.
        let mut never: Vec<Id> = vec![];
        for c in mine.iter().filter(|c| c.stop.is_some()) {
            if self.stopped.contains(&c.id) {
                continue;
            }
            if !self.there.contains(&c.id) {
                never.push(c.id.clone());
                continue;
            }
            let picture = self.services.as_ref().map_or(0, |s| s.revision);
            let (at, since) = *self.drained.entry(c.id.clone()).or_insert_with(|| (picture, Instant::now()));
            if self.applied >= at || since.elapsed() >= CONFIRM {
                let reason = c.stop.clone().unwrap_or_default();
                self.send(ToNode::Stop { copy: c.id.clone(), reason }).await?;
                self.stopped.insert(c.id.clone());
            }
        }
        // Those that count as over since the machine came back.
        let over = v.row::<MachineRow>(self.node.as_str()).map(|m| m.over).unwrap_or_default();
        for copy in over.into_iter().filter(|c| self.there.contains(c)) {
            if self.stopped.insert(copy.clone()) {
                self.send(ToNode::Stop { copy, reason: OVER.into() }).await?;
            }
        }
        if !never.is_empty() {
            // It was not there when the node connected, and nobody has sent it since.
            self.links
                .change(|v, tx| {
                    for mut c in never.iter().filter_map(|i| v.copy(i)) {
                        c.lost = true;
                        tx.put(c);
                    }
                })
                .await?;
        }
        self.drained.retain(|i, _| mine.iter().any(|c| c.id == *i));
        Ok(())
    }
    /// A machine that was taken out or blocked must hear nothing more about the others.
    fn still_ours(&self, v: &View) -> Result<(), Over> {
        match v.row::<MachineRow>(self.node.as_str()) {
            Some(m) if m.blocked.is_some() => Err(format!("{} is blocked", m.name)),
            Some(m) if self.key.as_ref().is_some_and(|k| *k != m.key) => {
                Err(format!("{} has another key now", m.name))
            }
            None if self.key.is_some() => Err("the node was removed".into()),
            _ => Ok(()),
        }
    }
    async fn services(&mut self, all: &Services, revision: u64) -> Result<(), Over> {
        let mut new = all.clone();
        let targets = new.services.iter_mut().flat_map(|s| &mut s.ports).flat_map(|p| &mut p.targets);
        targets.filter(|t| t.node.as_ref() == Some(&self.node)).for_each(|t| t.node = None);
        let same = self
            .services
            .as_ref()
            .is_some_and(|s| s.services == new.services && s.on_purpose_empty == new.on_purpose_empty);
        if !same {
            let old = self.services.replace(new.clone()).filter(|_| new.services.len() >= SMALL);
            self.send(match old.filter(|_| self.protocol >= 2) {
                Some(o) => ToNode::ServicesChange(Box::new(o.change_to(&new))),
                None => ToNode::Services(new),
            })
            .await?;
        }
        self.same_until = revision;
        self.confirm();
        Ok(())
    }
    fn confirm(&self) {
        if self.services.as_ref().is_some_and(|s| self.applied >= s.revision) {
            self.links.nodes.with(&self.node, self.connection, |l| l.confirmed = self.same_until);
        }
    }
    async fn network(&mut self, all: &NetworkState) -> Result<(), Over> {
        if self.protocol < 2 {
            return Ok(());
        }
        let mut new = network::for_node(all.clone(), &self.node);
        if !self.ways_out {
            new.ways_out.clear();
        }
        if let Some((at, n)) = self.network_again.filter(|a| a.0 <= Instant::now()) {
            // It refused the last one. Nothing has to change here for its reason to pass.
            self.network = None;
            self.network_again = Some((at + again_after(n + 1), n + 1));
        }
        if let Some(old) = &self.network {
            let revision = std::mem::replace(&mut new.revision, old.revision);
            if *old == new {
                return Ok(());
            }
            new.revision = revision;
        }
        let many = new.copies.len() + new.allows.len() + new.names.len() >= SMALL;
        let old = self.network.replace(new.clone()).filter(|_| many);
        self.send(match old {
            Some(o) => ToNode::NetworkChange(Box::new(o.change_to(&new))),
            None => ToNode::Network(Box::new(new)),
        })
        .await
    }
    async fn edge(&mut self, new: &Edge, keys: bool) -> Result<(), Over> {
        let same = self.edge.as_ref().is_some_and(|(e, with)| {
            // All but the revision.
            *with == keys && *e == Edge { revision: e.revision, ..new.clone() }
        });
        if !same {
            // Of the whole picture, so that all machines mean the same with it.
            let d = (new.revision, traffic::in_force(new));
            self.links.nodes.with(&self.node, self.connection, |l| l.sent_edges.push(d));
            self.edge = Some((new.clone(), keys));
            let mut new = new.clone();
            if !keys {
                new.hosts.iter_mut().for_each(|h| h.certificates.clear());
                new.proofs.clear();
            }
            self.send(ToNode::Edge(new)).await?;
        }
        Ok(())
    }

    async fn moving(&mut self, new: &Moving) -> Result<(), Over> {
        // It would settle by VRRP who has the addresses.
        let none = || Moving { revision: new.revision, on_purpose_empty: true, ..Moving::default() };
        let less = (new.bgp.is_some() && !self.speaks).then(none);
        let new = less.as_ref().unwrap_or(new);
        let same = self.moving.as_ref().is_some_and(|m| *m == Moving { revision: m.revision, ..new.clone() });
        if self.moves && !same {
            self.moving = Some(new.clone());
            self.send(ToNode::Moving(new.clone())).await?;
        }
        Ok(())
    }

    /// Writes down what a node says. `true`: there may be something to send now.
    async fn hear(&mut self, m: FromNode) -> Result<bool, Over> {
        let nodes = self.links.nodes.clone();
        match m {
            FromNode::Copy(s) => self.copy(s).await.map(|_| false),
            FromNode::Volume(s) => self.volume(s).await.map(|_| false),
            FromNode::Filling { volume, revision, waits } => {
                let node = &self.node;
                let change = self.links.change(|v, tx| {
                    let Some(r) = v.row::<VolumeRow>(volume.as_str()) else { return };
                    let over = r.state.is_some_and(|(order, _)| order >= revision);
                    if r.node == *node
                        && r.order == revision
                        && !over
                        && r.want.backup().is_some()
                        && r.text != waits
                    {
                        tx.put(VolumeRow { text: waits.clone(), ..r });
                    }
                });
                change.await.map(|_| false)
            }
            FromNode::Backup(s) => {
                let node = &self.node;
                self.links.change(|v, tx| crate::histories::said(v, tx, node, &s)).await?;
                // It is written down, or nobody waits for it. So the machine can forget it.
                self.backups.remove(&s.run);
                self.send(ToNode::Backup(BackupOrder::Stop { run: s.run })).await.map(|_| false)
            }
            FromNode::BackupMoves { run, moves } => {
                let node = &self.node;
                self.links
                    .change(|v, tx| crate::histories::moves(v, tx, node, &run, &moves))
                    .await
                    .map(|_| false)
            }
            FromNode::BackupTested(s) => {
                let node = &self.node;
                self.links.change(|v, tx| crate::histories::tested(v, tx, node, &s)).await?;
                self.backups.remove(&s.run);
                Ok(false)
            }
            FromNode::Pulse(mut p) => {
                let v = self.links.db.view();
                p.copies.retain(|c| v.copy(&c.copy).is_some_and(|r| r.node == self.node));
                let now = self.links.db.world.now();
                nodes.note(&self.node, now);
                nodes.usage.lock().unwrap().add(&self.node, &p, now);
                nodes.with(&self.node, self.connection, |l| l.pulse = p);
                Ok(false)
            }
            FromNode::Applied { services, edge, network, left_out } => {
                let fits = nodes.with(&self.node, self.connection, |l| {
                    let fits = l.network_refused.as_ref().is_some_and(|r| network >= r.0);
                    fits.then(|| l.network_refused = None).is_some()
                });
                if fits == Some(true) {
                    self.network_again = None;
                    self.wake_policies();
                }
                let more = services > self.applied;
                self.applied = self.applied.max(services);
                if more {
                    nodes.with(&self.node, self.connection, |l| l.services_refused = None);
                }
                self.confirm();
                let routes = nodes.with(&self.node, self.connection, |l| {
                    let last = l.sent_edges.iter().rposition(|(r, _)| *r <= edge)?;
                    l.refused = None;
                    l.sent_edges.drain(..last);
                    let mut new = l.sent_edges[0].1.clone();
                    let mut left = Routes::new();
                    for (of, why) in left_out {
                        for id in of.split(',') {
                            new.remove(id);
                            left.insert(id.into(), why.clone());
                        }
                    }
                    if l.served.as_ref() == Some(&new) && l.left_out == left {
                        return None;
                    }
                    let ids = new.keys().chain(left.keys()).chain(l.left_out.keys()).cloned().collect();
                    (l.served, l.left_out) = (Some(new), left);
                    Some::<Vec<_>>(ids)
                });
                self.wake(routes.flatten().unwrap_or_default());
                Ok(more)
            }
            FromNode::EdgeRefused { revision, why } => {
                let routes = nodes.with(&self.node, self.connection, |l| {
                    l.refused = Some(why);
                    let sent = l.sent_edges.iter().find(|(r, _)| *r == revision);
                    sent.map(|(_, d)| d.keys().cloned().collect::<Vec<_>>()).unwrap_or_default()
                });
                self.wake(routes.unwrap_or_default());
                Ok(false)
            }
            FromNode::Session { session, event } => {
                let ended = matches!(event, SessionEvent::Ended { .. });
                let to = nodes
                    .with(&self.node, self.connection, |l| {
                        if ended { l.sessions.remove(&session) } else { l.sessions.get(&session).cloned() }
                    })
                    .flatten();
                // A reader that does not keep up loses the session and nothing else waits for it.
                if let Some(to) = to
                    && to.try_send(event).is_err()
                {
                    nodes.close(&self.node, &session);
                }
                Ok(false)
            }
            FromNode::ServicesRefused { why, .. } => {
                nodes.with(&self.node, self.connection, |l| l.services_refused = Some(why));
                Ok(false)
            }
            FromNode::Proxy(p) => {
                nodes.with(&self.node, self.connection, |l| l.proxy = Some(p));
                Ok(false)
            }
            FromNode::Numbers(n) => {
                nodes.health.lock().unwrap().add(&self.node, *n, self.links.db.world.now());
                Ok(false)
            }
            FromNode::SendWhole(l) => {
                // A change did not fit. It gets everything, as at the beginning.
                match l {
                    List::Services => self.services = None,
                    List::Network => self.network = None,
                }
                Ok(true)
            }
            FromNode::NetworkRefused { revision, why } => {
                nodes.with(&self.node, self.connection, |l| l.network_refused = Some((revision, why)));
                self.network_again.get_or_insert_with(|| (Instant::now() + again_after(0), 0));
                self.wake_policies();
                Ok(false)
            }
            FromNode::Seen { question, seen, .. } => {
                nodes.answered(question, &self.node, seen);
                Ok(false)
            }
            FromNode::Hello(_) | FromNode::Holding(_) | FromNode::Join(_) => {
                Err("the node introduced itself twice".into())
            }
        }
    }
    fn wake_policies(&self) {
        let all = self.links.db.view().of_kind("NetworkPolicy");
        all.into_iter().for_each(|o| drop(self.links.nodes.wake.send(o.id)));
    }
    fn wake(&self, routes: Vec<String>) {
        for r in routes.iter().filter_map(|r| Id::parse(r)) {
            let _ = self.links.nodes.wake.send(r);
        }
    }
    /// A disk is held by a copy that the core does not know. Nobody but a person ends that, so it says how.
    fn who_holds(&self, text: String) -> String {
        let known =
            self.links.nodes.with(&self.node, self.connection, |l| (l.name.clone(), l.strays.clone()));
        let (machine, strays) = known.unwrap_or_default();
        match strays.iter().find(|i| text.contains(i.as_str())) {
            Some(i) => format!(
                "{text}. The core does not know that copy, so it is left alone.{UNNEEDED}on {machine}: \
                 kermanich-node copies, kermanich-node stop-copy {i}"
            ),
            None => text,
        }
    }
    async fn copy(&self, mut s: CopyState) -> Result<(), Over> {
        if self.links.db.view().copy(&s.copy).is_none() {
            let stray = s.copy.clone();
            self.links.nodes.with(&self.node, self.connection, |l| match s.phase {
                Phase::Gone => l.strays.retain(|x| *x != stray),
                _ if !l.strays.contains(&stray) => l.strays.push(stray),
                _ => {}
            });
            return Ok(());
        }
        s.text = self.who_holds(s.text);
        let mut output = s.last_output;
        if output.len() > OUTPUT {
            let from = (output.len() - OUTPUT..).find(|i| output.is_char_boundary(*i)).unwrap_or(0);
            output = output.split_off(from);
        }
        self.links
            .change(|v, tx| {
                let Some(old) = v.copy(&s.copy).filter(|c| !c.is_over() && s.revision >= c.revision) else {
                    return;
                };
                // Every node knows the copies of all the others. It speaks only for its own.
                if old.node != self.node {
                    return;
                }
                let mut c = old.clone();
                if s.ready && !c.ready {
                    c.ready_since = if s.at == 0 { tx.now } else { s.at.min(tx.now) };
                }
                (c.phase, c.ready, c.restarts) = (Some(s.phase), s.ready, s.restarts);
                let at = v.row::<MachineRow>(self.node.as_str()).map(|m| m.address);
                let own = |a: &Ipv4Addr| {
                    at.is_some_and(|m| nodes::range(m) == nodes::range(*a))
                        || c.slot.as_ref().is_some_and(|s| s.address == *a)
                };
                c.address = s.address.filter(own).or(c.address);
                c.exit_code = s.exit_code.or(c.exit_code);
                (c.reason, c.text) = (s.reason.clone(), s.text.clone());
                if !output.is_empty() {
                    c.last_output = output.clone();
                }
                if c != old {
                    tx.put(c);
                }
            })
            .await
    }
    async fn volume(&self, mut s: VolumeState) -> Result<(), Over> {
        s.text = self.who_holds(s.text);
        self.links
            .change(|v, tx| {
                let Some(old) = v.row::<VolumeRow>(s.volume.as_str()) else { return };
                let outdated = old.state.is_some_and(|(order, _)| order > s.revision);
                if old.node != self.node || outdated {
                    return;
                }
                let mut r = old.clone();
                if s.revision > old.order {
                    crate::builtin::newer::answered(&mut r, &s);
                    if r != old {
                        tx.put(r);
                    }
                    return;
                }
                reported(&mut r, s.revision, s.state, &s.text);
                r.encrypted = s.encrypted.or(r.encrypted);
                // Only what it says to the last order. Before that it may have been closed for another one.
                r.closed =
                    s.closed.clone().filter(|c| s.revision == r.order && r.closed_for.as_ref() == Some(c));
                // The gate reads these, so what was said to an earlier order does not count.
                r.copies = s.copies.clone().filter(|_| s.revision == r.order);
                r.snapshots = s.snapshots.clone().unwrap_or(r.snapshots);
                // A disk that came to another machine was not trimmed there yet.
                let at = |t: &Option<Trimmed>| t.as_ref().map_or(0, |t| t.at);
                if s.trim.is_some() && at(&s.trim) >= at(&r.trim) {
                    r.trim = s.trim.clone();
                }
                if r != old {
                    if s.state == kermanich_proto::node::VolumeIs::Ready {
                        crate::builtin::ceph::moved(v, tx, &r);
                    }
                    tx.put(r);
                }
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_those_who_were_asked_are_heard() {
        let (nodes, _wakes) = Nodes::new();
        let (a, b) = (Id::fresh(), Id::fresh());
        let (tx, mut rx) = mpsc::channel(3);
        nodes.questions.lock().unwrap().insert(5, ([a.clone()].into(), tx));
        nodes.answered(5, &b, false);
        assert!(rx.try_recv().is_err(), "nobody asked it");
        nodes.answered(5, &a, true);
        nodes.answered(5, &a, false);
        assert_eq!(
            (rx.try_recv().ok().map(|x| x.1), rx.try_recv().ok()),
            (Some(true), None),
            "one answer each"
        );
    }
}
