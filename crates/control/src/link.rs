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
    traffic::{self, Routes},
    usage::History,
};
use kermanich_model::{Id, Value};
use kermanich_proto::{
    node::{
        CopyState, Edge, FromNode, Held, Hello, PROTOCOL, Phase, Pulse, Services, SessionEvent, SessionOrder,
        ToNode, VolumeOrder, VolumeState,
    },
    wire::Link,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::mpsc, time::Instant};

/// A node that does not confirm within this time must not keep old copies alive for ever.
const CONFIRM: Duration = Duration::from_secs(10);
const OUTPUT: usize = 4_000;

/// What is known about connected nodes, in memory only.
pub struct Nodes {
    live: Mutex<BTreeMap<Id, Live>>,
    /// Objects that a driver should look at again.
    wake: mpsc::UnboundedSender<Id>,
    pub usage: Mutex<History>,
}
pub struct Live {
    connection: u64,
    pub name: String,
    out: mpsc::Sender<ToNode>,
    pub pulse: Pulse,
    /// Copies that the node has and the core does not know. They are left alone.
    pub strays: Vec<Id>,
    sent_edges: Vec<(u64, Routes)>,
    served: Option<Routes>,
    refused: Option<String>,
    sessions: BTreeMap<Id, mpsc::Sender<SessionEvent>>,
}
impl Nodes {
    pub fn new() -> (Arc<Nodes>, mpsc::UnboundedReceiver<Id>) {
        let (wake, wakes) = mpsc::unbounded_channel();
        (Arc::new(Nodes { live: Mutex::default(), wake, usage: Mutex::default() }), wakes)
    }
    pub fn each<T>(&self, mut f: impl FnMut(&Id, &Live) -> T) -> Vec<T> {
        self.live.lock().unwrap().iter().map(|(i, l)| f(i, l)).collect()
    }
    fn with<T>(&self, node: &Id, connection: u64, f: impl FnOnce(&mut Live) -> T) -> Option<T> {
        self.live.lock().unwrap().get_mut(node).filter(|l| l.connection == connection).map(f)
    }
    /// Hash of what the proxies serve for this route, and why they refused something newer.
    pub fn route(&self, id: &str) -> (Option<String>, Option<String>) {
        let live = self.live.lock().unwrap();
        let served = live.values().find_map(|l| l.served.as_ref());
        let refused = live.values().find_map(|l| l.refused.clone());
        (served.map(|s| s.get(id).cloned().unwrap_or_default()), refused)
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
        let out = {
            let mut live = self.live.lock().unwrap();
            let l = live.get_mut(node)?;
            l.sessions.insert(session.clone(), tx);
            l.out.clone()
        };
        out.send(ToNode::Session { session: session.clone(), order }).await.ok()?;
        Some(rx)
    }
    pub async fn order(&self, node: &Id, session: &Id, order: SessionOrder) {
        let out = self.live.lock().unwrap().get(node).map(|l| l.out.clone());
        if let Some(out) = out {
            let _ = out.send(ToNode::Session { session: session.clone(), order }).await;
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
    pub placements: Arc<PlacementFile>,
    pub installation: String,
}
/// What this connection has sent, so that nothing is sent twice.
struct Conversation {
    links: Links,
    node: Id,
    connection: u64,
    out: mpsc::Sender<ToNode>,
    /// On the node when it connected, or sent since.
    there: BTreeSet<Id>,
    stopped: BTreeSet<Id>,
    /// For copies that have to stop: the picture of services that no longer has them, and since when.
    drained: BTreeMap<Id, (u64, Instant)>,
    volumes: BTreeMap<Id, u64>,
    services: Option<Services>,
    edge: Option<Edge>,
    applied: u64,
}
type Over = String;
fn gone<T>(_: mpsc::error::SendError<T>) -> Over {
    "the node closed the connection".into()
}

impl Links {
    /// Talks to one node until either side ends it. The result says why.
    pub async fn serve(self, mut link: Link<ToNode, FromNode>) -> Over {
        self.talk(&mut link).await.err().unwrap_or_default()
    }
    async fn talk(self, link: &mut Link<ToNode, FromNode>) -> Result<(), Over> {
        let hello = match link.inn.recv().await {
            Some(FromNode::Hello(h)) => h,
            Some(_) => return Err("the first message was not Hello".into()),
            None => return Err("closed before Hello".into()),
        };
        if !(hello.protocol_min..=hello.protocol_max).contains(&PROTOCOL) {
            let why = format!(
                "this core speaks protocol {PROTOCOL}, the node {} to {}. Nothing on the node changes",
                hello.protocol_min, hello.protocol_max
            );
            let _ = link.out.send(ToNode::Refused { why: why.clone() }).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            return Err(why);
        }
        let now = self.db.world.now();
        let welcome = ToNode::Welcome {
            protocol: PROTOCOL,
            installation: self.installation.clone(),
            now,
            term: 0,
            history: String::new(),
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
                name: hello.name.clone(),
                out: link.out.clone(),
                pulse: Pulse::default(),
                strays,
                sent_edges: vec![],
                served: None,
                refused: None,
                sessions: BTreeMap::new(),
            },
        );
        let mut c = Conversation {
            links: self.clone(),
            node: node.clone(),
            connection,
            out: link.out.clone(),
            there: held.iter().map(|h| h.copy.clone()).collect(),
            stopped: BTreeSet::new(),
            drained: BTreeMap::new(),
            volumes: BTreeMap::new(),
            services: None,
            edge: None,
            applied: 0,
        };
        let result = async {
            let v = self.db.view();
            for h in &held {
                if v.copy(&h.copy).is_some_and(|r| r.stop.is_none() && r.revision <= h.revision) {
                    c.send(ToNode::Keep { copy: h.copy.clone() }).await?;
                }
            }
            c.refresh().await?;
            c.send(ToNode::AllSent { revision: v.revision() }).await?;
            loop {
                let waiting = c.drained.iter().filter(|(i, _)| !c.stopped.contains(*i)).map(|(_, d)| d.1 + CONFIRM);
                let next = waiting.min().unwrap_or_else(|| Instant::now() + Duration::from_secs(60));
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
                    _ = tokio::time::sleep_until(next) => c.refresh().await?,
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
            if old.as_ref().is_none_or(|o| o.hello != *h) {
                tx.put(NodeRow { rev: old.map_or(0, |o| o.rev), hello: h.clone() });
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
        let v = self.db.view();
        Ok(held.iter().map(|h| &h.copy).filter(|i| v.copy(i).is_none()).cloned().collect())
    }
    async fn change(&self, mut f: impl FnMut(&View, &mut crate::db::Tx)) -> Result<(), Over> {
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

impl Conversation {
    async fn send(&self, m: ToNode) -> Result<(), Over> {
        self.out.send(m).await.map_err(gone)
    }
    /// Sends everything that the node does not have yet.
    async fn refresh(&mut self) -> Result<(), Over> {
        let v = self.links.db.view();
        let placements = self.links.placements.update(&v);
        placements.map_err(|e| format!("cannot write the placement table: {e}"))?;
        for r in traffic::volume_orders(&v, &self.node) {
            if self.volumes.get(&r.volume).is_none_or(|sent| *sent < r.order) {
                self.volumes.insert(r.volume.clone(), r.order);
                let o = VolumeOrder { volume: r.volume, revision: r.order, want: r.want };
                self.send(ToNode::Volume(o)).await?;
            }
        }
        let mine: Vec<CopyRow> =
            v.rows::<CopyRow>("").into_iter().filter(|c| c.node == self.node && !c.is_over()).collect();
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
        self.services(&v).await?;
        self.edge(&v).await?;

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
    async fn services(&mut self, v: &View) -> Result<(), Over> {
        let new = traffic::services(v, &self.links.installation);
        let same = self
            .services
            .as_ref()
            .is_some_and(|s| s.services == new.services && s.on_purpose_empty == new.on_purpose_empty);
        if !same {
            self.services = Some(new.clone());
            self.send(ToNode::Services(new)).await?;
        }
        Ok(())
    }
    async fn edge(&mut self, v: &View) -> Result<(), Over> {
        let new = traffic::edge(v);
        let same = self.edge.as_ref().is_some_and(|e| {
            (&e.hosts, e.http_port, e.https_port) == (&new.hosts, new.http_port, new.https_port)
        });
        if !same {
            let d = (new.revision, traffic::digests(&new));
            self.links.nodes.with(&self.node, self.connection, |l| l.sent_edges.push(d));
            self.edge = Some(new.clone());
            self.send(ToNode::Edge(new)).await?;
        }
        Ok(())
    }

    /// Writes down what a node says. `true`: there may be something to send now.
    async fn hear(&mut self, m: FromNode) -> Result<bool, Over> {
        let nodes = self.links.nodes.clone();
        match m {
            FromNode::Copy(s) => self.copy(s).await.map(|_| false),
            FromNode::Volume(s) => self.volume(s).await.map(|_| false),
            FromNode::Pulse(p) => {
                let now = self.links.db.world.now();
                nodes.usage.lock().unwrap().add(&self.node, &p, now);
                nodes.with(&self.node, self.connection, |l| l.pulse = p);
                Ok(false)
            }
            FromNode::Applied { services, edge, .. } => {
                let more = services > self.applied;
                self.applied = self.applied.max(services);
                let routes = nodes.with(&self.node, self.connection, |l| {
                    let last = l.sent_edges.iter().rposition(|(r, _)| *r <= edge)?;
                    l.refused = None;
                    l.sent_edges.drain(..last);
                    let new = Some(l.sent_edges[0].1.clone());
                    if l.served == new {
                        return None;
                    }
                    l.served = new;
                    l.served.as_ref().map(|s| s.keys().cloned().collect::<Vec<_>>())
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
            FromNode::ServicesRefused { .. }
            | FromNode::NetworkRefused { .. }
            | FromNode::Proxy(_)
            | FromNode::Numbers(_)
            | FromNode::SendWhole(_)
            | FromNode::Seen { .. } => Ok(false),
            FromNode::Hello(_) | FromNode::Holding(_) | FromNode::Join(_) => {
                Err("the node introduced itself twice".into())
            }
        }
    }
    fn wake(&self, routes: Vec<String>) {
        for r in routes.iter().filter_map(|r| Id::parse(r)) {
            let _ = self.links.nodes.wake.send(r);
        }
    }
    async fn copy(&self, s: CopyState) -> Result<(), Over> {
        if self.links.db.view().copy(&s.copy).is_none() {
            let stray = s.copy.clone();
            self.links.nodes.with(&self.node, self.connection, |l| match s.phase {
                Phase::Gone => l.strays.retain(|x| *x != stray),
                _ if !l.strays.contains(&stray) => l.strays.push(stray),
                _ => {}
            });
            return Ok(());
        }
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
                let mut c = old.clone();
                if s.ready && !c.ready {
                    c.ready_since = if s.at == 0 { tx.now } else { s.at.min(tx.now) };
                }
                (c.phase, c.ready, c.restarts) = (Some(s.phase), s.ready, s.restarts);
                c.address = s.address.or(c.address);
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
    async fn volume(&self, s: VolumeState) -> Result<(), Over> {
        self.links
            .change(|v, tx| {
                let Some(old) = v.row::<VolumeRow>(s.volume.as_str()) else { return };
                let outdated = old.state.is_some_and(|(order, _)| order > s.revision);
                if old.node != self.node || s.revision > old.order || outdated {
                    return;
                }
                let mut r = old.clone();
                reported(&mut r, s.revision, s.state, &s.text);
                if r != old {
                    tx.put(r);
                }
            })
            .await
    }
}
