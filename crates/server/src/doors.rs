//! The ways in: two sockets on this machine, and one port for nodes, people and other members.
//!
//! Only the leader answers. Another member passes questions of people on to it, and tells nodes
//! where it is. Without a leader questions are answered from what this member has.
use crate::{
    leader::{self, Crown, Places},
    members::{self, Here},
    name_of, on_behalf, openbao,
};
use kermanich_control::{
    api::Api,
    courier::{Courier, Socket},
    link::FIRST,
    newcomers::{self, Stage},
    nodes, people,
    signin::COMPUTER,
    words,
};
use kermanich_model::{Id, Value};
use kermanich_proto::{
    Fault,
    client::{Input, Reply, Request},
    cluster::{
        AskAnswer, AskingView, ClusterReply, ClusterRequest, JoinMember, MemberToken, MemberView, SecretsOf,
        token_hash,
    },
    join::JoinToken,
    node::{CoreAt, FromNode, ToNode},
    secrets, signin,
    tls::{Accepted, Answerer, Dialer, PublicKey, Purpose, SecretKey},
    version::FORMAT,
    wire::{self, Link},
};
use kermanich_store::{DiskStore, MemberError, Place, Store, net::Strangers};
use std::{
    collections::BTreeMap,
    os::unix::fs::MetadataExt,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, UnixListener, UnixStream},
    sync::{mpsc, watch},
};

/// An election takes about two seconds. People wait this long before they get old answers.
const PATIENCE: Duration = Duration::from_secs(8);
const LEADER: Duration = Duration::from_secs(1);

/// Connections at once with one key that we know. A member passes on what people ask it.
const EACH_KEY: usize = 64;
const MEMBER: usize = 1024;
/// What one node says at once. The output of programs comes in pieces.
const NODE_FRAME: usize = 8 << 20;

#[derive(Clone, Default)]
struct Known(Arc<Mutex<BTreeMap<PublicKey, usize>>>);
/// Is given back when it goes.
struct Line(Known, PublicKey);
impl Known {
    fn enter(&self, key: PublicKey, limit: usize) -> Option<Line> {
        let mut all = self.0.lock().unwrap();
        let n = all.entry(key).or_default();
        if *n >= limit {
            return None;
        }
        *n += 1;
        Some(Line(self.clone(), key))
    }
}
impl Drop for Line {
    fn drop(&mut self) {
        let mut all = self.0.0.lock().unwrap();
        if let Some(n) = all.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                all.remove(&self.1);
            }
        }
    }
}

#[derive(Clone)]
pub struct Doors {
    pub store: DiskStore,
    pub crown: watch::Receiver<Option<Arc<Crown>>>,
    pub at: Places,
    pub here: Here,
}
/// Whether another one leads now than the one that a conversation began with. The term does not say it: after
/// `kermanich backup release` this member leads on in the same term, with a new picture of all nodes. A node
/// that kept its connection to the old one would be heard by nobody, and count as silent for ever. Nor may we
/// wait for the moment without a leader, because a watch shows only the last value.
fn replaced<T>(now: &Option<Arc<T>>, mine: &T) -> bool {
    now.as_ref().is_none_or(|x| !std::ptr::eq(&**x, mine))
}

/// Who asks.
#[derive(Clone, Debug)]
enum Caller {
    /// Somebody on this machine, by the name of the user.
    Local(String),
    /// Another member, which has checked who asks.
    Member,
    Stranger(PublicKey),
}

impl Doors {
    fn leader(&self) -> Option<CoreAt> {
        self.store.leading().borrow().leader.as_ref().and_then(members::core_at)
    }
    pub async fn sockets(self, client: UnixListener, node: UnixListener) -> String {
        let own = std::fs::metadata(self.at.run.join("node.sock")).map_or(0, |m| m.uid());
        loop {
            tokio::select! {
                s = client.accept() => {
                    let Ok((s, _)) = s else { tokio::time::sleep(Duration::from_millis(100)).await; continue };
                    let Ok(who) = s.peer_cred() else { continue };
                    let me = self.clone();
                    tokio::spawn(async move { me.person(s, Caller::Local(name_of(who.uid())), false).await });
                }
                s = node.accept() => {
                    let Ok((s, _)) = s else { tokio::time::sleep(Duration::from_millis(100)).await; continue };
                    // The mode of the socket keeps others out already. This also holds if somebody changes it.
                    if !s.peer_cred().is_ok_and(|p| p.uid() == 0 || p.uid() == own) {
                        continue;
                    }
                    let me = self.clone();
                    tokio::spawn(async move { me.node(Link::new(s), None, None).await });
                }
            }
        }
    }
    /// Both ports of this machine.
    pub async fn network(self) -> String {
        let Some(address) = self.here.address else { return std::future::pending().await };
        let mut people = address;
        people.set_port(address.port().saturating_sub(1));
        let bind = async |a| TcpListener::bind(a).await.map_err(|e| format!("cannot listen on {a}: {e}"));
        let (for_members, for_others) = match (bind(address).await, bind(people).await) {
            (Ok(a), Ok(b)) => (a, b),
            (Err(e), _) | (_, Err(e)) => return e,
        };
        let purposes = [Purpose::Node, Purpose::Person, Purpose::Courier];
        let answerer = match Answerer::new(&self.here.key, &purposes) {
            Ok(a) => a,
            Err(e) => return format!("cannot use the key of this machine: {e}"),
        };
        let (strangers, known) = (Strangers::default(), Known::default());
        let others = async {
            loop {
                let Ok((tcp, from)) = for_others.accept().await else {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                let Some(place) = strangers.enter(from.ip()) else { continue };
                let (me, answerer, known) = (self.clone(), answerer.clone(), known.clone());
                tokio::spawn(async move {
                    if let Ok((s, key, what)) = answerer.accept(tcp).await {
                        if !me.knows(&key, what) {
                            me.guest(s, key, what, Some(from.ip())).await;
                            drop(place);
                            return;
                        }
                        // Somebody known makes room, so that strangers cannot keep them out for long.
                        drop(place);
                        let limit = if members::known(&me.store, &key) { MEMBER } else { EACH_KEY };
                        let Some(_line) = known.enter(key, limit) else { return };
                        me.guest(s, key, what, None).await;
                    }
                });
            }
        };
        tokio::select! {
            r = kermanich_store::net::serve(for_members, &self.here.key, self.store.clone()) => {
                r.err().map_or_else(|| "the store has stopped".into(), |e| e.to_string())
            }
            never = others => never,
        }
    }
    fn view(&self) -> kermanich_control::db::View {
        let world = kermanich_control::world::World::real();
        kermanich_control::db::Db::new(Arc::new(self.store.clone()), world).view()
    }
    /// Whether this key has something to ask here. A node is nobody where people ask.
    fn knows(&self, key: &PublicKey, what: Purpose) -> bool {
        let v = self.view();
        let node = || nodes::by_key(&v, key).is_some_and(|m| m.blocked.is_none());
        match what {
            Purpose::Node | Purpose::Courier => node(),
            Purpose::Person | Purpose::Member => {
                members::known(&self.store, key) || people::by_key(&v, key, now()).is_some()
            }
        }
    }
    /// `stranger`: where somebody comes from who has nothing to ask here yet.
    async fn guest(&self, s: Accepted, key: PublicKey, what: Purpose, stranger: Option<std::net::IpAddr>) {
        let (from, stranger) = (stranger, stranger.is_some());
        let limit = if stranger { wire::FIRST_FRAME } else { NODE_FRAME };
        match what {
            Purpose::Node => self.node(Link::up_to(s, limit), Some(key), from).await,
            Purpose::Person => {
                let who =
                    if members::known(&self.store, &key) { Caller::Member } else { Caller::Stranger(key) };
                // The other half is an ordinary caller, so that everything behind it exists once.
                let Ok((a, b)) = UnixStream::pair() else { return };
                let work = async {
                    self.person(b, who, stranger).await;
                    // The end of the answer is still on its way. A caller that never closes is cut off.
                    tokio::time::sleep(Duration::from_secs(5)).await;
                };
                // A key that somebody removes ends what was opened with it.
                let person = people::by_key(&self.view(), &key, now());
                let removed = async {
                    loop {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        if person.is_some() && people::by_key(&self.view(), &key, now()) != person {
                            return;
                        }
                    }
                };
                tokio::select! { () = splice(s, a) => {}, () = work => {}, () = removed => {} }
            }
            Purpose::Courier => {
                let Some(m) = nodes::by_key(&self.view(), &key).filter(|m| m.blocked.is_none()) else {
                    return;
                };
                let Ok((a, b)) = UnixStream::pair() else { return };
                let work = async {
                    self.courier(b, &m.node, key).await;
                    tokio::time::sleep(Duration::from_secs(5)).await;
                };
                tokio::select! { () = splice(s, a) => {}, () = work => {} }
            }
            Purpose::Member => {}
        }
    }

    /// The courier takes our word for who asks, so a node gets only what belongs to it. Everything else
    /// that the courier does for the core stays closed.
    async fn courier(&self, s: UnixStream, node: &Id, key: PublicKey) {
        let q = wire::question_up_to::<secrets::Request>(s, wire::FIRST_FRAME);
        let Some((mut s, mut q)) = q.await else { return };
        if let secrets::Request::NodeKey { identity, .. } = &mut q {
            *identity = Some(key);
        }
        if !own_question(&q, node) {
            return wire::refuse(s, Fault::new("NotAllowed", "a node may not ask this")).await;
        }
        let mut c = match UnixStream::connect(self.at.run.join("courier.sock")).await {
            Ok(c) => c,
            Err(e) => {
                let f = Fault::new("Unreachable", format!("the courier does not answer: {e}"));
                return wire::refuse(s, f).await;
            }
        };
        if wire::send(&mut c, &q).await.is_ok() {
            let _ = tokio::io::copy_bidirectional(&mut s, &mut c).await;
        }
    }

    async fn node(
        &self,
        mut link: Link<ToNode, FromNode>,
        key: Option<PublicKey>,
        from: Option<std::net::IpAddr>,
    ) {
        let mut crown = self.crown.clone();
        let now = crown.borrow_and_update().clone();
        let Some(c) = now else {
            // During an election the answer is a moment away, and a node has nowhere else to go.
            let wait = tokio::time::timeout(LEADER, crown.wait_for(Option::is_some));
            if !matches!(wait.await, Ok(Ok(_))) || crown.borrow().is_none() {
                let _ = tokio::time::timeout(FIRST, link.inn.recv()).await;
                let _ = link.out.send(ToNode::NotLeader { leader: self.leader() }).await;
                tokio::time::sleep(Duration::from_millis(100)).await;
                return;
            }
            return Box::pin(self.node(link, key, from)).await;
        };
        eprintln!("core: a node connected");
        let out = link.out.clone();
        let lost = async { crown.wait_for(|x| replaced(x, &c)).await.is_ok() };
        tokio::select! {
            why = c.links.clone().serve(link, key, from) => eprintln!("core: the connection to a node ended: {why}"),
            _ = lost => {
                // Its writes would be refused from now on. The node goes to whoever leads.
                let _ = out.try_send(ToNode::NotLeader { leader: self.leader() });
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }

    /// For the backup. Only the leader does it, so that there is one for each moment.
    async fn save(&self, who: &str, local: bool) -> Result<ClusterReply, Fault> {
        if !local || who != "root" {
            return Err(Fault::new("NotAllowed", "only root on this machine saves the store"));
        }
        if self.crown.borrow().is_none() {
            return Err(Fault::new("NotLeader", "another member leads, and it makes the backups"));
        }
        // Looked at first: what is written meanwhile is in the file, or counts as changed the next time.
        let (last, changed) = kermanich_control::backup::last(&self.view());
        let (path, revision) = match self.store.save().await {
            Ok(x) => x,
            Err(e) => return Err(Fault::new("Store", format!("the store cannot be saved: {e}"))),
        };
        Ok(ClusterReply::Saved { path: path.display().to_string(), revision, changed, last })
    }

    async fn person(&self, s: UnixStream, who: Caller, stranger: bool) {
        // Only who may change what runs may say much.
        let known = match &who {
            Caller::Member => true,
            Caller::Local(name) => people::sends_files(&self.view(), name),
            Caller::Stranger(key) => {
                let v = self.view();
                !stranger && people::by_key(&v, key, now()).is_some_and(|name| people::sends_files(&v, &name))
            }
        };
        let limit = if known { wire::MAX_FRAME } else { wire::FIRST_FRAME };
        let q = wire::question_up_to::<Request>(s, limit).await;
        let Some((s, q)) = q else { return };
        let local = matches!(who, Caller::Local(_));
        let checked = match who {
            Caller::Local(name) => on_behalf(name, q),
            Caller::Member => match q {
                Request::As { person, request } => Ok((person, *request)),
                q if from_a_newcomer(&q) => Ok(("a new member".into(), q)),
                _ => Err(Fault::new("BadRequest", "a member says for whom it asks")),
            },
            Caller::Stranger(key) => match q {
                // It shows a secret, which is checked where the list of members is.
                Request::Cluster(ClusterRequest::JoinMember(ref j)) if j.key == key => {
                    Ok(("a new member".into(), q))
                }
                Request::Cluster(ClusterRequest::AskMember(ref a)) if a.is.key == key => {
                    Ok(("a new member".into(), q))
                }
                Request::Cluster(ClusterRequest::StillMember { key: k }) if k == key => {
                    Ok(("a member of before".into(), q))
                }
                // A computer that somebody allows at the console. TLS has proven its key.
                Request::SignIn(
                    signin::Request::Computer { key: k, .. }
                    | signin::Request::Leave { key: k }
                    | signin::Request::Machine { key: k, .. }
                    | signin::Request::Job { key: k, .. },
                ) if k == key => Ok((COMPUTER.into(), q)),
                Request::As { .. } | Request::AsSignedIn { .. } | Request::SignIn(_) => {
                    Err(Fault::new("NotAllowed", "only the web console asks for somebody else"))
                }
                q => match people::by_key(&self.view(), &key, now()) {
                    Some(name) => Ok((name, q)),
                    None => Err(Fault::new("NotAllowed", format!("nobody here knows the key {key}"))
                        .fix("kermanich key add <login> <key>, on one of the machines of the core")),
                },
            },
        };
        let (name, q) = match checked {
            Ok(x) => x,
            Err(f) => return wire::refuse(s, f).await,
        };
        if matches!(q, Request::Cluster(ClusterRequest::Content)) {
            if let Err(f) = people::check(&self.view(), &name, &q) {
                return wire::refuse(s, f).await;
            }
            let store = self.store.clone();
            let found = tokio::task::spawn_blocking(move || store.content()).await;
            let found = found.unwrap_or_else(|e| Err(e.to_string()));
            return wire::answer(s, |_, _: mpsc::Receiver<Input>| async {
                let (revision, hash) = found.map_err(|e| Fault::new("Damaged", e))?;
                let (member, hash) = (self.here.name.clone(), format!("{hash:032x}"));
                Ok(Reply::Cluster(ClusterReply::Content { member, revision, hash }))
            })
            .await;
        }
        if matches!(q, Request::Cluster(ClusterRequest::SaveStore)) {
            let r = self.save(&name, local).await;
            return wire::answer(s, |_, _: mpsc::Receiver<Input>| async { r.map(Reply::Cluster) }).await;
        }
        // Whoever asks for the status wants to know now that nobody leads.
        let patience = if matches!(q, Request::Status) { LEADER } else { PATIENCE };
        let end = tokio::time::Instant::now() + patience;
        loop {
            let now = self.crown.borrow().clone();
            // One that slept through an election still believes that it leads, and would answer with old data.
            if let Some(c) = now
                && matches!(tokio::time::timeout_at(end, self.store.confirmed()).await, Ok(Ok(_)))
            {
                return self.answer(s, &c, name, q).await;
            }
            // A leader that is alive gives up its place before anybody else takes it, so this cannot go
            // round in circles for long.
            let mut leading = self.store.leading();
            let at = leading.borrow_and_update().leader.as_ref().and_then(members::core_at);
            if let Some(at) = at.filter(|l| l.key != self.here.key.public())
                && let Ok(dial) = Dialer::new(&self.here.key)
            {
                // A machine that hangs still takes connections. Once the others have another leader, or none,
                // nothing more is expected from it.
                let key = at.key;
                let gone = leading.wait_for(|l| l.leader.as_ref().is_none_or(|p| p.key != key));
                tokio::pin!(gone);
                let (address, keys) = (at.address.to_string(), [at.key]);
                let far = tokio::select! {
                    f = dial.dial(&address, &keys, Purpose::Person) => f.ok(),
                    _ = &mut gone => None,
                    // A machine that is off refuses nothing, and without a majority nobody ever takes its place.
                    () = tokio::time::sleep_until(end) => None,
                };
                if let Some(mut far) = far {
                    let joins = from_a_newcomer(&q);
                    let q = if joins { q } else { Request::As { person: name, request: Box::new(q) } };
                    if wire::send(&mut far, &q).await.is_ok() {
                        let gone = async {
                            let _ = gone.await;
                            // What it has answered already may still be on its way.
                            tokio::time::sleep(Duration::from_millis(500)).await;
                        };
                        tokio::select! { () = splice(s, far) => {}, () = gone => {} }
                    }
                    return;
                }
            }
            if tokio::time::Instant::now() >= end {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // Old data may not know a machine that is there. Whoever takes it apart then would be wrong.
        if matches!(q, Request::SignIn(signin::Request::Machine { .. })) {
            return wire::refuse(s, Fault::new("NoLeader", "no core leads, so nobody can tell")).await;
        }
        match leader::reader(&self.store, &self.at) {
            Ok(api) => {
                let members = matches!(q, Request::Cluster(ClusterRequest::Members));
                wire::answer(s, |early, more| async move {
                    let r = match members {
                        true => people::check(&self.view(), &name, &q)
                            .map(|()| Reply::Cluster(ClusterReply::Members(self.known_members()))),
                        false => ask(&api, &name, q, early, more).await,
                    };
                    let (strangers, reaches) = (self.store.unknown_to(), self.store.reaches());
                    let r = r.map(|r| without_leader(r, &strangers, reaches));
                    // Reading works on what this member has. Anything else says why it does not.
                    r.map_err(|f| match f.code.as_str() {
                        "NotLeader" | "Unclear" => Fault::new(
                            "NoLeader",
                            format!("{}, so nothing can be changed now", why_none(&strangers)),
                        )
                        .fix(match strangers.is_empty() {
                            true => "bring one of them back. Everything that runs goes on meanwhile",
                            false => "kermanich doctor. Everything that runs goes on meanwhile",
                        }),
                        _ => f,
                    })
                })
                .await;
            }
            Err(why) => wire::refuse(s, Fault::new("NoLeader", why)).await,
        }
    }
    async fn answer(&self, s: UnixStream, c: &Crown, name: String, q: Request) {
        let (name, q) = match kermanich_control::signin::unwrap(&c.links.db.view(), now(), &name, q) {
            Ok(x) => x,
            Err(f) => return wire::refuse(s, f).await,
        };
        let mut crown = self.crown.clone();
        wire::answer(s, |early, more| async move {
            // Passing the lead on ends with another leader, and its answer comes a moment later.
            let lost = async {
                let _ = crown.wait_for(|x| replaced(x, c)).await;
                tokio::time::sleep(Duration::from_secs(1)).await;
            };
            let work = async {
                let token = matches!(
                    &q,
                    Request::Cluster(
                        ClusterRequest::AddMember { .. }
                            | ClusterRequest::AddNode { .. }
                            | ClusterRequest::ReplaceKey { .. }
                    )
                );
                if token {
                    people::check(&c.links.db.view(), &name, &q)?;
                    self.can_be_found(c).await?;
                }
                match q {
                    Request::Cluster(q) if about_members(&q) => {
                        people::check(&c.links.db.view(), &name, &Request::Cluster(q.clone()))?;
                        self.members(c, &name, q).await.map(Reply::Cluster)
                    }
                    q => ask(&c.api, &name, q, early, more).await,
                }
            };
            tokio::select! {
                biased;
                r = work => r,
                () = lost => Err(Fault::new("Interrupted", "another member leads now. The request may have been done")
                    .fix("look, and ask again")),
            }
        })
        .await;
    }

    /// A token names the members. Right after `setup --address` the store may still have this one as `local`, and
    /// a machine with a token that names nobody would take itself for the first one.
    async fn can_be_found(&self, c: &Crown) -> Result<(), Fault> {
        if self.here.address.is_none() {
            return Err(Fault::new("NoAddress", "this machine has no address for other machines")
                .fix("kermanich setup --address <an address that the others reach>"));
        }
        for _ in 0..32 {
            let all = members::cores(&self.store.members());
            if all.iter().any(|m| m.key == self.here.key.public()) {
                c.links.nodes.set_cores(all);
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        Err(Fault::new("NoAddress", "the store does not have the address of this machine yet")
            .fix("wait a moment, and do it again. kermanich member list shows the address"))
    }
    async fn members(&self, c: &Crown, who: &str, q: ClusterRequest) -> Result<ClusterReply, Fault> {
        let db = &c.links.db;
        match q {
            ClusterRequest::AddMember { name } => {
                if self.store.members().iter().any(|m| m.place.name == name) {
                    return Err(Fault::new("NameTaken", format!("there is a member {name} already")));
                }
                let (mut secret, mut node) = (Ok(String::new()), Err(Fault::new("Bug", "")));
                change(db, who, |v, tx| {
                    secret = nodes::token(v, tx, &name, BTreeMap::new(), true, None);
                    node = nodes::token(v, tx, &name, BTreeMap::new(), false, None);
                })
                .await?;
                // Without it the name belongs to a node already, which stays one.
                let node = node.ok().map(|secret| JoinToken {
                    cores: members::cores(&self.store.members()),
                    name: name.clone(),
                    secret,
                });
                let node =
                    node.map(|t| t.write()).transpose().map_err(|e| Fault::new("Bug", e.to_string()))?;
                let cores = members::cores(&self.store.members());
                let t = MemberToken {
                    cores,
                    installation: self.at.installation.clone(),
                    name,
                    secret: secret?,
                    node,
                    asks: true,
                    mode: db.mode.word().into(),
                };
                return t.write().map(ClusterReply::Token).map_err(|e| Fault::new("Bug", e.to_string()));
            }
            ClusterRequest::AskMember(a) => {
                let mut stage = Ok(Stage::Waits);
                change(db, who, |v, tx| stage = newcomers::ask(v, tx, &a)).await?;
                let (stage, token) = (stage?, token_hash(&a.secret));
                let mut given = c.given.lock().unwrap();
                return Ok(ClusterReply::Ask(match stage {
                    Stage::Waits => AskAnswer::Waiting,
                    // After a change of the leader they come again from where they were made.
                    Stage::Accepted => match given.get(&token) {
                        Some((_, keys)) => AskAnswer::Accepted(Some(keys.clone())),
                        None if a.is.receiving.is_empty() => AskAnswer::Accepted(None),
                        None => AskAnswer::Waiting,
                    },
                    Stage::Done => {
                        given.remove(&token);
                        AskAnswer::Accepted(None)
                    }
                }));
            }
            ClusterRequest::StillMember { key } => {
                // Somebody deletes what they have after a no. So one that slept through an election says nothing.
                self.store.confirmed().await.map_err(|_| Fault::new("NotLeader", "nobody leads now"))?;
                return Ok(ClusterReply::StillMember(members::known(&self.store, &key)));
            }
            ClusterRequest::Asking => return Ok(self.asking(c)),
            ClusterRequest::AcceptMember { name, code, keys } => {
                let mut token = Ok(String::new());
                let its = &self.at.installation;
                change(db, who, |v, tx| {
                    token = newcomers::accept(v, tx, who, its, &name, &code, keys.is_some());
                })
                .await?;
                let token = token?;
                let done = self.asking_now(c).iter().any(|a| a.token == token && a.done);
                if let Some(k) = keys.filter(|_| !done) {
                    let mut given = c.given.lock().unwrap();
                    given.retain(|_, (until, _)| *until > now());
                    given.insert(token, (now() + newcomers::GIVEN_MS, k));
                }
                return Ok(self.asking(c));
            }
            ClusterRequest::JoinMember(j) => {
                let mut allowed = Ok(());
                let member = self.store.members().iter().any(|m| m.place.key == j.key);
                let its = &self.at.installation;
                let proven = self.proves(&j);
                change(db, who, |v, tx| {
                    allowed = newcomers::join(v, tx, &j, its, proven, member);
                })
                .await?;
                allowed?;
                let JoinMember { id, name, address, key, program, .. } = *j;
                self.store.add_member(id, Place { name, address, key }, &program).await.map_err(no)?;
                let members = self.store.members().iter().map(|m| m.place.key).collect();
                return Ok(ClusterReply::Joined { installation: self.at.installation.clone(), members });
            }
            ClusterRequest::RetireMember { name } => self.retire(db, who, vec![name]).await?,
            ClusterRequest::RetireMembers { names } => self.retire(db, who, names).await?,
            ClusterRequest::HandOver => self.store.hand_over().await.map_err(no)?,
            ClusterRequest::HandOverTo { name, plan } => {
                let no = |e| match e {
                    MemberError::NotLeader(Some(l)) => {
                        let text =
                            format!("{l} leads now, and {name} was not asked. Another order was faster");
                        Fault::new("Refused", text).fix("kermanich member list")
                    }
                    e => no(e),
                };
                let mut before = self.here.name.clone();
                let moves = self.store.may_lead(&name).await.map_err(no)?;
                if moves && !plan {
                    // Before it, because afterwards this one writes nothing.
                    let detail = Value::map([("from", before.as_str().into()), ("to", name.as_str().into())]);
                    change(db, who, |_, tx| tx.audit(None, "lead ordered to a member", detail.clone()))
                        .await?;
                    let (store, to) = (self.store.clone(), name.clone());
                    // It goes on to its end, also when nobody waits for the answer any more.
                    let r = tokio::spawn(async move {
                        let r = store.hand_over_to(&to).await;
                        eprintln!("core: the lead was ordered to {to}: {r:?}");
                        r
                    });
                    if !r.await.map_err(|e| Fault::new("Bug", e.to_string()))?.map_err(no)? {
                        before = name.clone();
                    }
                } else if !moves {
                    before = name.clone();
                }
                return Ok(ClusterReply::Lead { before, now: name });
            }
            ClusterRequest::Format => {
                let (now, behind) = (self.store.format(), self.behind(c).await);
                return Ok(ClusterReply::Format { now, members: self.known_members(), behind });
            }
            ClusterRequest::RaiseFormat { to } => {
                let before = self.store.format();
                // The store itself asks only the members.
                let behind = if to > before { self.behind(c).await } else { vec![] };
                if !behind.is_empty() {
                    let text = format!("format {to} is not allowed yet: {}", behind.join("; "));
                    return Err(Fault::new("Refused", text).fix("kermanich upgrade"));
                }
                let now = self.store.raise_format(to).await.map_err(no)?;
                if now > before {
                    let detail =
                        Value::map([("from", i64::from(before).into()), ("to", i64::from(now).into())]);
                    change(db, who, |_, tx| tx.audit(None, "newer format allowed", detail.clone())).await?;
                    // What waited for it. If this member dies before, the next one that leads does the same.
                    db.upgrade().await?;
                }
                return Ok(ClusterReply::Format { now, members: self.known_members(), behind });
            }
            _ => {}
        }
        Ok(ClusterReply::Members(self.known_members()))
    }
    /// Has this machine the key that all members sign with? It got it with all the others.
    fn proves(&self, j: &JoinMember) -> bool {
        let at = self.at.data.join("state.key");
        // Never makes one: a missing key proves nothing.
        let own = at.is_file().then(|| SecretKey::load_or_create(&at).ok()).flatten();
        own.is_some_and(|k| k.public().signed(&j.statement(&self.at.installation), &j.proof))
    }
    fn asking_now(&self, c: &Crown) -> Vec<AskingView> {
        let given = c.given.lock().unwrap();
        let is = |t: &str| given.get(t).is_some_and(|(until, _)| *until > now());
        newcomers::asking(&c.links.db.view(), now(), &self.at.installation, &is)
    }
    fn asking(&self, c: &Crown) -> ClusterReply {
        ClusterReply::Asking(self.asking_now(c))
    }
    /// Takes members out, all in one step.
    async fn retire(
        &self,
        db: &kermanich_control::db::Db,
        who: &str,
        names: Vec<String>,
    ) -> Result<(), Fault> {
        if names.is_empty() {
            return Err(Fault::new("BadRequest", "no member is named"));
        }
        let (mut ids, mut addresses) = (vec![], vec![]);
        let all = self.store.members();
        for name in &names {
            // An address: the store has forgotten the machine already, and OpenBao has not.
            if let Ok(a) = name.parse::<std::net::Ipv4Addr>()
                && !all.iter().any(|m| m.place.address.starts_with(name))
            {
                addresses.push(a);
                continue;
            }
            let m = all.iter().find(|m| m.place.name == *name);
            let m = m.ok_or_else(|| Fault::new("NotFound", format!("there is no member {name}")))?;
            ids.push((m.id, name, m.place.key));
            addresses.push(match m.place.address.parse() {
                Ok(std::net::SocketAddr::V4(a)) => *a.ip(),
                _ => std::net::Ipv4Addr::LOCALHOST,
            });
        }
        if !ids.is_empty() {
            self.others_have_the_secrets(&ids.iter().map(|x| x.0).collect::<Vec<_>>()).await?;
            // First, so that none can come back if we stop in between.
            change(db, who, |v, tx| {
                ids.iter().for_each(|(_, name, key)| nodes::forget_member_tokens(v, tx, name, key));
            })
            .await?;
            let ids: Vec<u64> = ids.iter().map(|x| x.0).collect();
            self.store.retire_members(&ids).await.map_err(|e| match e {
                MemberError::NotLeader(l) => {
                    let who = l.map_or("the lead was lost".into(), |l| format!("{l} leads now"));
                    Fault::new("Interrupted", format!("{who}, and the order was cut off"))
                }
                e => no(e),
            })?;
        }
        // Members on one machine, as in tests, have no OpenBao each.
        addresses.retain(|a| !a.is_loopback());
        while let Some(address) = addresses.first() {
            let up = Some(openbao::answers(&self.store.members()).await);
            let q = secrets::Request::RetireMember { address: address.to_string(), up };
            let done = Courier::ask(&Socket(self.at.run.join("courier.sock")), q).await;
            done.map_err(|f| {
                let left: Vec<_> = addresses.iter().map(|a| a.to_string()).collect();
                let text = format!("the store counts without it now, but OpenBao does not: {}", f.text);
                Fault::new(&f.code, text).fix(format!("kermanich member retire {}", left.join(" ")))
            })?;
            addresses.remove(0);
        }
        Ok(())
    }
    /// Whoever goes may be the last one that has a secret, or whose vote OpenBao needs. One that is silent as a whole is
    /// the business of the store, which counts the same way.
    async fn others_have_the_secrets(&self, gone: &[u64]) -> Result<(), Fault> {
        // Longer than a new one needs for its vote.
        let end = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let all = self.store.members();
            let heard =
                |m: &&kermanich_store::MemberState| m.applied.is_some_and(|a| a.1 < Duration::from_secs(5));
            let not = all.iter().filter(|m| !gone.contains(&m.id)).filter(heard).filter_map(|m| {
                let s = openbao::secrets_of(m, &all).filter(|s| *s != SecretsOf::Whole)?;
                Some(format!("{} ({s})", m.place.name))
            });
            let mut not: Vec<String> = not.collect();
            if not.is_empty() {
                // An OpenBao needs seconds to notice that it is cut off, and its core some more to tell it. So the way
                // is tried now as well.
                let up = openbao::answers(&all).await;
                let stay = all.iter().filter(|m| !gone.contains(&m.id)).filter(heard);
                not.extend(stay.filter_map(|m| {
                    let at = m.place.address.parse::<std::net::SocketAddr>().ok()?.ip();
                    let closed = !at.is_loopback() && !up.contains(&at.to_string());
                    closed.then(|| format!("{} (OpenBao: no connection to {at}:8201)", m.place.name))
                }));
            }
            if not.is_empty() {
                return Ok(());
            }
            if tokio::time::Instant::now() >= end {
                let text = format!(
                    "a member that stays may not have all secrets: {}. Whoever goes now could be the last one that has \
                     them",
                    not.join(", ")
                );
                return Err(Fault::new("Refused", text).fix(
                    "kermanich member list, until all others are `up to date`. On a member with a fault: kermanich doctor",
                ));
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
    /// Everybody who cannot read the newest format of this program, or has not said it.
    async fn behind(&self, c: &Crown) -> Vec<String> {
        let mut no = vec![];
        for m in self.known_members() {
            let who = format!("the core of {}", m.name);
            match &m.program {
                Some(p) if p.format >= FORMAT => {}
                Some(p) => no.push(words::reads(&who, p)),
                None => no.push(format!("{who} has not said yet what it reads")),
            }
        }
        no.extend(words::behind(&c.links.db.view(), &c.links.engines).await);
        no
    }
    fn known_members(&self) -> Vec<MemberView> {
        let all = self.store.members();
        let view = |m: &kermanich_store::MemberState| MemberView {
            secrets: openbao::secrets_of(m, &all),
            name: m.place.name.clone(),
            id: m.id,
            address: m.place.address.clone(),
            leads: m.leads,
            votes: m.voter,
            applied: m.applied.map(|(r, ago)| (r, ago.as_millis() as u64)),
            program: m.program.clone(),
        };
        all.iter().map(view).collect()
    }
}
fn no(e: MemberError) -> Fault {
    match e {
        MemberError::NotLeader(_) => Fault::new("NotLeader", e.to_string()),
        MemberError::Refused(_) => Fault::new("Refused", e.to_string()),
    }
}
/// Why nobody leads, as far as this member can tell. `strangers` are there and do not know it.
fn why_none(strangers: &[String]) -> String {
    match strangers {
        [] => "more than half of the members are missing".into(),
        l => format!(
            "the votes of others are missing, and {} is there and does not know this member",
            l.join(", ")
        ),
    }
}
/// What was true when somebody led must not look as if it were true now.
fn without_leader(r: Reply, strangers: &[String], (term, number): (u64, u64)) -> Reply {
    match r {
        Reply::Status(Value::Map(mut m)) => {
            m.insert("settled".into(), false.into());
            let mut notes = match m.remove("notes") {
                Some(Value::List(l)) => l,
                _ => vec![],
            };
            let text = format!(
                "no core leads: {}. All of this is old, and nothing can be changed. Programs go on. The last record \
                 here is {term}-{number}",
                why_none(strangers)
            );
            notes.insert(0, text.into());
            m.insert("notes".into(), Value::List(notes));
            Reply::Status(Value::Map(m))
        }
        Reply::Cluster(ClusterReply::Nodes(mut l)) => {
            for n in l.iter_mut().filter(|n| !matches!(n.state.as_str(), "joining" | "dead" | "off")) {
                n.why = format!("no core leads, so nobody knows. It was {} before", n.state);
                n.state = "unknown".into();
            }
            Reply::Cluster(ClusterReply::Nodes(l))
        }
        // The last vote still names the one that led before.
        Reply::Cluster(ClusterReply::Members(mut l)) => {
            l.iter_mut().for_each(|m| m.leads = false);
            Reply::Cluster(ClusterReply::Members(l))
        }
        r => r,
    }
}
fn own_question(q: &secrets::Request, me: &Id) -> bool {
    use secrets::Request::{BackupFile, Certificate, Envelope, NodeKey, Token};
    matches!(q, Envelope { node, .. } | Certificate { node, .. } | Token { node, .. } | NodeKey { node, .. } | BackupFile { node, .. } if node == me)
}
/// They show a token, which is checked where the list of members is, and TLS has proven their key.
fn from_a_newcomer(q: &Request) -> bool {
    matches!(
        q,
        Request::Cluster(
            ClusterRequest::JoinMember(_) | ClusterRequest::AskMember(_) | ClusterRequest::StillMember { .. }
        )
    )
}
fn about_members(q: &ClusterRequest) -> bool {
    use ClusterRequest::{
        AcceptMember, AddMember, AskMember, Asking, Format, HandOver, HandOverTo, JoinMember, Members,
        RaiseFormat, RetireMember, RetireMembers, StillMember,
    };
    matches!(
        q,
        Members
            | Format
            | RaiseFormat { .. }
            | AddMember { .. }
            | JoinMember(_)
            | AskMember(_)
            | StillMember { .. }
            | Asking
            | AcceptMember { .. }
            | RetireMember { .. }
            | RetireMembers { .. }
            | HandOver
            | HandOverTo { .. }
    )
}
async fn change(
    db: &kermanich_control::db::Db,
    who: &str,
    mut f: impl FnMut(&kermanich_control::db::View, &mut kermanich_control::db::Tx),
) -> Result<(), Fault> {
    loop {
        let mut tx = db.tx(who);
        f(&db.view(), &mut tx);
        match db.commit(tx).await {
            Ok(_) => return Ok(()),
            Err(kermanich_control::db::WriteError::Conflict(_)) => {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Err(e) => return Err(e.into()),
        }
    }
}
fn now() -> u64 {
    kermanich_control::world::World::real().now()
}
async fn ask(
    api: &Api,
    name: &str,
    q: Request,
    early: wire::Early<Reply>,
    more: mpsc::Receiver<Input>,
) -> Result<Reply, Fault> {
    let (tx, mut rx) = mpsc::channel(16);
    let work = api.talk(name, q, &tx, more);
    tokio::pin!(work);
    let last = loop {
        tokio::select! {
            biased;
            Some(r) = rx.recv() => if !early.send(r).await { break None },
            r = &mut work => break Some(r),
        }
    };
    while let Ok(r) = rx.try_recv() {
        early.send(r).await;
    }
    last.unwrap_or_else(|| Err(Fault::new("Interrupted", "nobody listens any more")))
}
/// Passes bytes on in both directions until one side has closed.
async fn splice(a: impl AsyncRead + AsyncWrite, b: impl AsyncRead + AsyncWrite) {
    tokio::pin!(a, b);
    let _ = tokio::io::copy_bidirectional(&mut a, &mut b).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_new_picture_in_the_same_term_ends_old_conversations() {
        let (first, second) = (Arc::new(7), Arc::new(7));
        let (to, mut seen) = watch::channel(Some(first.clone()));
        assert!(!replaced(&seen.borrow_and_update(), &first));
        // So fast that nobody sees the moment in between.
        to.send_replace(None);
        to.send_replace(Some(second));
        let ends = tokio::time::timeout(Duration::from_secs(5), seen.wait_for(|x| replaced(x, &first)));
        assert!(ends.await.is_ok());
        to.send_replace(None);
        assert!(replaced(&seen.borrow(), &first));
    }
}
