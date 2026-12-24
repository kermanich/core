//! Machines: how they join, what people decide about them, and what we remember of both.
//!
//! What a node says about itself is its `NodeRow`. What the core and people decided is its
//! `MachineRow`, and a node cannot change that.
use crate::{
    db::{CopyRow, Db, NodeRow, Row, Tx, View},
    link::Nodes,
};
use kermanich_model::{Id, Object, Value};
use kermanich_proto::{
    Fault,
    cluster::{
        AboutNode, ClusterReply, ClusterRequest, Newcomer, NodeView, node_code, same_code, token_hash,
    },
    mode::Says,
    network::is_tunnel_key,
    node::{Accepted, CoreAt, Hello, JoinAnswer, JoinRequest, JoinToken},
    tls::PublicKey,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::Ipv4Addr,
};

/// How long a token is good.
pub(crate) const TOKEN_MS: u64 = 15 * 60_000;
const LONGEST_DRAIN_MS: u64 = 30 * 86_400_000;
/// Label that says which nodes fail together.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeState {
    Ready,
    /// No pulse for 15 s: gets no new copies.
    Silent,
    /// No pulse for 30 s, and a neighbour still sees it. Its copies work.
    Unreachable,
    /// No pulse for 30 s, and no neighbour sees it.
    Lost,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Drain {
    pub reason: String,
    pub by: String,
    pub until: u64,
}
/// The word of a person that a machine is off, for one boot of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Dead {
    pub boot: String,
    pub by: String,
    pub reason: String,
    pub at: u64,
    /// The core has switched it off and read that back. It may be switched on again, so its disks still count.
    #[serde(default)]
    pub off: bool,
}
/// No programs here, for as long as a person wants: for machines that only keep the store. Kubernetes has
/// the taint `node-role.kubernetes.io/control-plane:NoSchedule` for it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Closed {
    pub reason: String,
    pub by: String,
    pub at: u64,
}
/// Its agent speaks, but the keys of the node do not open: no secrets, no certificates, no way to the others
/// after a reboot. What runs there stays.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Locked {
    pub why: String,
    pub since: u64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MachineRow {
    #[serde(skip)]
    pub rev: u64,
    pub node: Id,
    pub name: String,
    /// `None`: it came over the socket of a core's own machine and showed no key.
    pub key: Option<PublicKey>,
    /// First address of its range of 256 for copies.
    pub address: Ipv4Addr,
    pub labels: BTreeMap<String, String>,
    pub state: NodeState,
    pub since: u64,
    /// Why it is not `Ready`, or why nothing follows from that.
    pub why: String,
    pub drain: Option<Drain>,
    pub dead: Option<Dead>,
    /// Two machines show the same key. Neither gets anything new until a person has looked.
    pub blocked: Option<String>,
    /// Copies that a person declared to be over while the machine could not be asked. If it comes back
    /// with them, it has to stop them: others may have their place.
    #[serde(default)]
    pub over: Vec<Id>,
    #[serde(default)]
    pub closed: Option<Closed>,
    /// There is no mains, and it takes nothing new. In words, for whoever asks.
    #[serde(default)]
    pub battery: Option<String>,
    /// Its last hello says so. A hello of an agent whose keys open ends it.
    #[serde(default)]
    pub locked: Option<Locked>,
}
impl Row for MachineRow {
    const TABLE: &'static str = "machines";
    fn key(&self) -> String {
        self.node.to_string()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}
impl MachineRow {
    /// Takes new copies of programs that could as well run elsewhere.
    pub fn free(&self, now: u64) -> Result<(), String> {
        let closed = |c: &Closed| Err(format!("is closed for programs: {}", c.reason));
        self.open(now).and_then(|()| self.closed.as_ref().map_or(Ok(()), closed))
    }
    /// Takes copies that belong on this machine, because their disk lies there or they run on every node.
    pub fn open(&self, now: u64) -> Result<(), String> {
        match (&self.drain, &self.blocked) {
            (_, Some(why)) => Err(why.clone()),
            _ if self.barred() => Err("came back in a boot that counts as over, so start it again".into()),
            (Some(d), _) if d.until > now => Err(format!("is drained: {}", d.reason)),
            _ if self.state != NodeState::Ready => Err(format!("is {}", self.word())),
            _ => match &self.locked {
                Some(l) => Err(format!("cannot open its keys: {}", l.why)),
                None => self.battery.clone().map_or(Ok(()), Err),
            },
        }
    }
    pub fn draining(&self, now: u64) -> bool {
        self.drain.as_ref().is_some_and(|d| d.until > now)
    }
    /// It speaks, in the boot that a person or its controller called over. Others may have its work, so it gets
    /// nothing until it has started again.
    pub fn barred(&self) -> bool {
        self.state != NodeState::Lost && self.dead.is_some()
    }
    /// It is off and does not come back, says a person.
    pub fn gone(&self) -> bool {
        self.dead.as_ref().is_some_and(|d| !d.off)
    }
    pub fn word(&self) -> &'static str {
        match self.state {
            _ if self.barred() => "barred",
            NodeState::Ready if self.locked.is_some() => "locked",
            NodeState::Ready => "ready",
            NodeState::Silent => "silent",
            NodeState::Unreachable => "unreachable",
            NodeState::Lost if self.gone() => "dead",
            NodeState::Lost if self.dead.is_some() => "off",
            NodeState::Lost => "lost",
        }
    }
}

/// Permission for one machine to join. Its row is found by the hash of the secret.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TokenRow {
    #[serde(skip)]
    pub rev: u64,
    pub hash: String,
    pub name: String,
    /// For a member of the store, and not for a node.
    pub member: bool,
    pub labels: BTreeMap<String, String>,
    pub until: u64,
    /// The key that used it. The same key may ask again, another one never.
    pub used: Option<PublicKey>,
    /// What the machine said about itself.
    pub asks: Option<Box<JoinRequest>>,
    pub refused: Option<String>,
    /// The machine begins closed.
    #[serde(default)]
    pub closed: Option<Closed>,
    /// The machine is this node already and only gets a new key.
    #[serde(default)]
    pub replace: Option<Id>,
    /// For a member: the machine that asks for the keys, or that came with them from an older release.
    #[serde(default)]
    pub is: Option<Box<Newcomer>>,
    /// Its code was typed by this person.
    #[serde(default)]
    pub accepted: Option<String>,
    /// It has written down the keys that it got.
    #[serde(default)]
    pub done: bool,
    /// For a node: this key was part of the code of a member, so its machine is accepted already.
    #[serde(default)]
    pub expects: Option<PublicKey>,
    /// Another machine came with this token after the right one was known. It is written down once.
    #[serde(default)]
    pub rival: bool,
}
impl Row for TokenRow {
    const TABLE: &'static str = "join_tokens";
    fn key(&self) -> String {
        self.hash.clone()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}
fn secret() -> String {
    // 256 bits from the system.
    kermanich_proto::tls::SecretKey::fresh().public().0.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn machines(v: &View) -> Vec<MachineRow> {
    v.rows("")
}
pub fn by_key(v: &View, key: &PublicKey) -> Option<MachineRow> {
    machines(v).into_iter().find(|m| m.key.as_ref() == Some(key))
}
fn plain(name: &str) -> Result<(), Fault> {
    let ok = !name.is_empty()
        && name.len() <= 63
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
        && !name.ends_with('-');
    let text = "a name has up to 63 lower case letters, digits and `-`";
    if ok { Ok(()) } else { Err(Fault::new("BadName", text)) }
}
/// The 256 addresses that belong to one node.
pub(crate) fn range(a: Ipv4Addr) -> [u8; 3] {
    let [a, b, c, _] = a.octets();
    [a, b, c]
}
/// `100.64.1.1` and further. The machine that the installation began on has chosen its own.
fn free_address(v: &View) -> Option<Ipv4Addr> {
    let taken: BTreeSet<[u8; 3]> = machines(v).iter().map(|m| range(m.address)).collect();
    (1..=255).map(|n| Ipv4Addr::new(100, 64, n, 1)).find(|a| !taken.contains(&range(*a)))
}

/// Every node gets every key, and a list with a wrong or a double one is refused by all of them. Also, all
/// would send to one of the two what belongs to the other.
fn tunnel_key_is_free(v: &View, key: &str, me: Option<&Id>) -> Result<(), String> {
    if key.is_empty() {
        return Ok(());
    }
    if !is_tunnel_key(key) {
        return Err("its tunnel key is not a key".into());
    }
    let same = |n: &NodeRow| Some(&n.hello.node) != me && n.hello.tunnel_key == key;
    let taken = v.rows::<NodeRow>("").into_iter().filter(same);
    match taken.filter_map(|n| v.row::<MachineRow>(n.hello.node.as_str())).next() {
        Some(m) => Err(format!("its tunnel key belongs to the node {}", m.name)),
        None => Ok(()),
    }
}
/// A node that says hello. `key` is what TLS has proven; without it the node came over the socket of
/// this machine, which only the administrator can open.
pub fn admit(v: &View, tx: &mut Tx, h: &Hello, key: Option<&PublicKey>) -> Result<(), String> {
    if key.is_some() && key != h.key.as_ref() {
        return Err("this connection does not belong to the key that the node names".into());
    }
    tunnel_key_is_free(v, &h.tunnel_key, Some(&h.node))?;
    let old = v.row::<MachineRow>(h.node.as_str());
    match (old, key) {
        (Some(m), k) => {
            if let (Some(k), known) = (k, &m.key)
                && known.as_ref() != Some(k)
            {
                return Err(format!("this key does not belong to the node {}", m.name));
            }
            if m.address != h.address {
                return Err(format!("the node {} has the addresses from {}", m.name, m.address));
            }
            let mut new = m.clone();
            // Over the socket of this machine it may say its key, and prove it later on a network. Only root
            // opens that socket, so a new key is the word of its administrator (`kermanich-node new-keys`).
            new.key = h.key.or(m.key);
            if m.key.is_some() && new.key != m.key {
                let f = new.key.map(|k| k.fingerprint()).unwrap_or_default();
                let detail = [("name", m.name.as_str().into()), ("key", f.into())];
                tx.audit(None, "the key of a node was replaced on its machine", Value::map(detail));
            }
            if m.dead.as_ref().is_some_and(|d| d.boot != h.boot) {
                // It has started again, so whatever it wrote to before is closed.
                new.dead = None;
            }
            new.locked = locked(h, &m, tx.now);
            if new.locked.is_some() != m.locked.is_some() {
                let what = if new.locked.is_some() {
                    "the keys of a node do not open"
                } else {
                    "the keys of a node open again"
                };
                let why = new.locked.as_ref().map_or("", |l| &l.why);
                tx.audit(None, what, Value::map([("node", m.name.as_str().into()), ("why", why.into())]));
            }
            if new != m {
                tx.put(new);
            }
            Ok(())
        }
        (None, Some(_)) => Err("this node is not known. Join it with a token of `kermanich node add`".into()),
        (None, None) => {
            let same = machines(v).into_iter().find(|m| range(m.address) == range(h.address));
            // After a restore on an empty machine: the range belonged to one that is confirmed dead. That
            // one is refused if it comes back after all, because it still names the old range.
            if let Some(m) = same.as_ref().filter(|m| m.gone() && copies_over(v, &m.node)) {
                let address = free_address(v).ok_or("there is no free range of addresses")?;
                tx.put(MachineRow { address, ..m.clone() });
            } else if let Some(m) = same {
                return Err(format!(
                    "the addresses from {} belong to the node {}. Join this one with a token of `kermanich node add`",
                    h.address, m.name
                ));
            }
            tx.put(MachineRow {
                rev: 0,
                node: h.node.clone(),
                name: h.name.clone(),
                key: h.key,
                address: h.address,
                labels: BTreeMap::new(),
                state: NodeState::Ready,
                since: tx.now,
                why: String::new(),
                drain: None,
                battery: None,
                dead: None,
                blocked: None,
                over: vec![],
                closed: h.closed.then(|| by_its_settings(tx.now)),
                locked: locked_now(h, false, tx.now),
            });
            Ok(())
        }
    }
}
fn locked_now(h: &Hello, had_key: bool, now: u64) -> Option<Locked> {
    // An agent from before the field only leaves its key out.
    let old =
        || (had_key && h.key.is_none()).then(|| "its agent does not show the key of the node".to_owned());
    let why =
        Some(&h.locked).filter(|l| !l.is_empty()).map(|l| l.chars().take(600).collect()).or_else(old)?;
    Some(Locked { why, since: now })
}
fn locked(h: &Hello, m: &MachineRow, now: u64) -> Option<Locked> {
    let new = locked_now(h, m.key.is_some(), now)?;
    Some(Locked { since: m.locked.as_ref().map_or(now, |l| l.since), ..new })
}

fn copies_over(v: &View, node: &Id) -> bool {
    v.rows::<crate::db::CopyRow>("").iter().all(|c| c.node != *node || c.lost || c.is_over())
}
fn by_its_settings(at: u64) -> Closed {
    Closed { reason: "set up without programs".into(), by: "setup".into(), at }
}
/// Why this machine cannot take part, apart from who it is.
pub(crate) fn unfit(q: &JoinRequest) -> Option<String> {
    let overlaps = |r: &&String| {
        let mut p = r.split('/');
        let (Some(Ok(a)), bits) = (p.next().map(str::parse::<Ipv4Addr>), p.next()) else { return false };
        let bits: u32 = bits.and_then(|b| b.parse().ok()).unwrap_or(32);
        // 100.64.0.0/10 holds nodes and services. A default route overlaps with everything and harms nothing.
        let wide = bits.min(10);
        bits > 0 && (u32::from(a) ^ 0x6440_0000) >> (32 - wide.max(1)) == 0
    };
    q.routes.iter().find(overlaps).map(|r| {
        format!("the machine has a route to {r}, and 100.64.0.0/10 is used for the addresses of copies")
    })
}
/// What a machine is told that has been taken in.
pub(crate) fn known(v: &View, key: &PublicKey, installation: &str, cores: &[CoreAt]) -> Option<JoinAnswer> {
    let m = by_key(v, key)?;
    Some(JoinAnswer::Accepted(Box::new(Accepted {
        node: m.node.clone(),
        name: m.name.clone(),
        installation: installation.into(),
        cores: cores.to_vec(),
        address: m.address,
        packet_size: 0,
        // What the store says for ever. The machine writes it down, and says it from then on.
        mode: Says::of_identity(v.identity().as_deref()).word().into(),
    })))
}
/// One question of a machine that is no node yet. Asking again gives the same answer.
pub fn join(
    v: &View,
    tx: &mut Tx,
    q: &JoinRequest,
    key: &PublicKey,
    installation: &str,
    cores: &[CoreAt],
) -> JoinAnswer {
    let no = |why: &str| JoinAnswer::Refused { why: why.into() };
    let waits = || JoinAnswer::Pending { fingerprint: key.fingerprint(), why: String::new(), now: 0 };
    if let Some(a) = known(v, key, installation, cores) {
        return a;
    }
    let Some(t) = v.row::<TokenRow>(&token_hash(&q.secret)).filter(|t| !t.member) else {
        return no("this token is not known here");
    };
    if let Some(why) = &t.refused {
        return no(why);
    }
    if t.until <= tx.now {
        let again = if t.replace.is_some() { "replace-key" } else { "add" };
        return no(&format!("this token is too old. Make a new one with `kermanich node {again}`"));
    }
    if t.expects.is_some_and(|k| k != *key) {
        // The machine whose code was typed is known, so its token still counts for it.
        return no("another machine was accepted under this name");
    }
    match &t.used {
        Some(k) if k == key => return waits(),
        Some(_) => {
            // One of the two is false, and nobody can tell which.
            let why = "two machines have used this token. Make a new one, and find out who the other was";
            tx.audit(None, "a token was used twice", Value::map([("name", t.name.as_str().into())]));
            tx.put(TokenRow { refused: Some(why.into()), ..t });
            return no(why);
        }
        None => {}
    }
    if let Some(why) =
        unfit(q).or_else(|| tunnel_key_is_free(v, &q.facts.tunnel_key, t.replace.as_ref()).err())
    {
        return no(&why);
    }
    if t.expects.is_some() {
        if let Err(f) = take_in(v, tx, t, *key, q) {
            return no(&f.text);
        }
        // It is known once this is written, and asks again.
        return waits();
    }
    tx.audit(
        None,
        "a machine asks to join",
        Value::map([("name", t.name.as_str().into()), ("key", key.fingerprint().into())]),
    );
    tx.put(TokenRow { used: Some(*key), asks: Some(Box::new(q.clone())), ..t });
    waits()
}

fn unknown(name: &str) -> Fault {
    Fault::new("NotFound", format!("there is no node {name}"))
}
/// By name, or by ID. After a restore on a new machine two can have one name: then the one that is not dead is meant.
pub(crate) fn named(v: &View, name: &str) -> Result<MachineRow, Fault> {
    let mut all = called(v, name);
    if all.len() > 1 && all.iter().any(|m| m.dead.is_none()) {
        all.retain(|m| m.dead.is_none());
    }
    the_only_one(name, all)
}
/// For an order that cannot be taken back: nobody guesses which one is meant.
fn exactly(v: &View, name: &str) -> Result<MachineRow, Fault> {
    the_only_one(name, called(v, name))
}
fn called(v: &View, name: &str) -> Vec<MachineRow> {
    machines(v).into_iter().filter(|m| m.name == name || m.node.as_str() == name).collect()
}
fn the_only_one(name: &str, mut all: Vec<MachineRow>) -> Result<MachineRow, Fault> {
    if all.len() < 2 {
        return all.pop().ok_or_else(|| unknown(name));
    }
    let which: Vec<String> = all.iter().map(|m| format!("{} ({})", m.node, m.word())).collect();
    let text = format!("{} machines are called {name}: {}", all.len(), which.join(", "));
    Err(Fault::new("NotClear", text).fix("the same command with the ID in place of the name"))
}
/// Makes a token for a node or a member, and gives its secret once.
pub fn token(
    v: &View,
    tx: &mut Tx,
    name: &str,
    labels: BTreeMap<String, String>,
    member: bool,
    replace: Option<Id>,
) -> Result<String, Fault> {
    plain(name)?;
    if !member && replace.is_none() && machines(v).iter().any(|m| m.name == name) {
        return Err(Fault::new("NameTaken", format!("there is a node {name} already")));
    }
    for t in v.rows::<TokenRow>("") {
        // A new token replaces one that nobody used, and old ones go.
        if t.until <= tx.now || (t.name == name && t.member == member) {
            tx.drop_row(t);
        }
    }
    let secret = secret();
    tx.put(TokenRow {
        rev: 0,
        hash: token_hash(&secret),
        name: name.into(),
        member,
        labels,
        until: tx.now + TOKEN_MS,
        used: None,
        asks: None,
        refused: None,
        closed: None,
        replace: replace.clone(),
        is: None,
        accepted: None,
        done: false,
        expects: None,
        rival: false,
    });
    let what = match (member, replace) {
        (true, _) => "token for a member of the store",
        (_, Some(_)) => "token for a new key of a node",
        _ => "token for a node",
    };
    tx.audit(None, what, Value::map([("name", name.into())]));
    Ok(secret)
}
/// What once let this machine in must not let it in again.
pub fn forget_member_tokens(v: &View, tx: &mut Tx, name: &str, key: &PublicKey) {
    let its = |t: &TokenRow| t.member && (t.name == name || t.used == Some(*key));
    v.rows::<TokenRow>("").into_iter().filter(its).for_each(|t| tx.drop_row(t));
    tx.audit(None, "a member is taken out", Value::map([("name", name.into())]));
}
/// What a person has typed: the code from the screen of the machine, or the whole fingerprint of its key.
fn vouches(name: &str, key: &PublicKey, typed: &str) -> bool {
    typed == key.fingerprint() || same_code(typed, &node_code(name, key))
}
fn accept(v: &View, tx: &mut Tx, name: &str, fingerprint: &str) -> Result<(), Fault> {
    let waiting = v.rows::<TokenRow>("").into_iter().filter(|t| !t.member && t.name == name);
    let Some(t) = waiting.into_iter().find(|t| t.used.is_some() && t.refused.is_none()) else {
        return match named(v, name) {
            Ok(m) if m.key.is_some_and(|k| vouches(name, &k, fingerprint)) => Ok(()),
            _ => Err(Fault::new("NotFound", format!("no machine asks to join as {name}"))),
        };
    };
    let (key, q) = (t.used.expect("just checked"), t.asks.clone().expect("written together"));
    if !vouches(name, &key, fingerprint) {
        if !fingerprint.starts_with("SHA256:") {
            return Err(Fault::new("WrongCode", "this is not the code of the machine that asks").fix(
                "read it from the screen of the new machine. If it is the same there, somebody else is asking",
            ));
        }
        let text = format!("the machine that asks has the key {key}. Compare it with the machine's screen");
        return Err(Fault::new("WrongKey", text));
    }
    take_in(v, tx, t, key, &q)
}
/// Somebody has vouched for this machine and this key: a person who compared it, or a proof.
fn take_in(v: &View, tx: &mut Tx, t: TokenRow, key: PublicKey, q: &JoinRequest) -> Result<(), Fault> {
    let name = t.name.clone();
    let name = name.as_str();
    // Another one may have come with the same key since it asked.
    tunnel_key_is_free(v, &q.facts.tunnel_key, t.replace.as_ref())
        .map_err(|why| Fault::new("BadTunnelKey", why))?;
    if let Some(node) = &t.replace {
        // Its copies, disks, labels and addresses stay. The connection with the old key ends (`still_ours`).
        let m = v.row::<MachineRow>(node.as_str()).filter(|m| m.name == name).ok_or_else(|| unknown(name))?;
        tx.put(MachineRow { key: Some(key), blocked: None, ..m });
        let detail = [("name", name.into()), ("key", key.fingerprint().into())];
        tx.audit(None, "the key of a node was replaced", Value::map(detail));
        tx.drop_row(t);
        return Ok(());
    }
    // An older core may have lost the mark that this is a new key and no new machine.
    enroll(v, tx, name, t.labels.clone(), t.closed.clone(), key, q)?;
    tx.drop_row(t);
    Ok(())
}
/// The one way in for a new node, whoever has vouched for it.
pub(crate) fn enroll(
    v: &View,
    tx: &mut Tx,
    name: &str,
    labels: BTreeMap<String, String>,
    closed: Option<Closed>,
    key: PublicKey,
    q: &JoinRequest,
) -> Result<Id, Fault> {
    tunnel_key_is_free(v, &q.facts.tunnel_key, None).map_err(|why| Fault::new("BadTunnelKey", why))?;
    if !called(v, name).is_empty() {
        return Err(Fault::new("NameTaken", format!("there is a node {name} already")));
    }
    if q.facts.closed {
        may_close(v)?;
    }
    let address = free_address(v).ok_or_else(|| Fault::new("Full", "all ranges of addresses are in use"))?;
    let node = Id::from_parts(tx.now, u128::from_be_bytes(key.0[..16].try_into().expect("16 bytes")));
    // Says what it can do before it connects for the first time, so that a plan can count on it.
    let hello =
        Hello { node: node.clone(), name: name.into(), address, boot: String::new(), ..q.facts.clone() };
    tx.put(NodeRow { rev: 0, hello, booted: 0 });
    tx.put(MachineRow {
        rev: 0,
        node: node.clone(),
        name: name.into(),
        key: Some(key),
        address,
        labels,
        state: NodeState::Silent,
        since: tx.now,
        why: "it has not connected yet".into(),
        drain: None,
        battery: None,
        dead: None,
        blocked: None,
        over: vec![],
        closed: closed.or_else(|| q.facts.closed.then(|| by_its_settings(tx.now))),
        locked: None,
    });
    tx.audit(None, "node accepted", Value::map([("name", name.into()), ("key", key.fingerprint().into())]));
    Ok(node)
}

/// Everything that is still on a node and not over.
pub fn on(v: &View, node: &Id) -> Vec<CopyRow> {
    v.placed(node)
}
/// Does the agent of this machine say that it can do this?
pub fn knows(v: &View, node: &Id, feature: &str) -> bool {
    v.row::<NodeRow>(node.as_str()).is_some_and(|n| n.hello.features.iter().any(|f| f == feature))
}
fn volumes_on(v: &View, node: &Id) -> Vec<Id> {
    let all = v.rows::<crate::db::VolumeRow>("").into_iter().filter(|r| r.node == *node);
    let is_there =
        |r: &crate::db::VolumeRow| !matches!(r.state, Some((_, kermanich_proto::node::VolumeIs::Destroyed)));
    all.filter(is_there).map(|r| r.volume).collect()
}
fn label(v: &View, id: &Id) -> String {
    v.object(id).map_or_else(|| id.short().into(), |o| format!("{} in {}", o.label(), v.path(&o.namespace)))
}
/// A person says that the machine is off. Only then may what it wrote to be used elsewhere.
fn confirm_dead(v: &View, tx: &mut Tx, name: &str, boot: &str, reason: &str, who: &str) -> Result<(), Fault> {
    let m = named(v, name)?;
    if !matches!(m.state, NodeState::Lost | NodeState::Silent) {
        let text = format!("{name} is {}, so something still hears it", m.word());
        return Err(Fault::new("NotLost", text).fix("switch the machine off first"));
    }
    let now_boot = v.row::<NodeRow>(m.node.as_str()).map(|n| n.hello.boot).unwrap_or_default();
    if now_boot != boot {
        return Err(Fault::new("OtherBoot", format!("the last boot of {name} has the ID {now_boot}")));
    }
    let detail =
        Value::map([("node", m.name.as_str().into()), ("boot", boot.into()), ("reason", reason.into())]);
    tx.audit(None, "confirmed dead", detail);
    is_off(v, tx, m, boot, who, reason, false);
    Ok(())
}
/// There is a proof that nothing runs on the machine any more. `back`: it may be switched on again.
pub(crate) fn is_off(v: &View, tx: &mut Tx, m: MachineRow, boot: &str, who: &str, reason: &str, back: bool) {
    let name = &m.name;
    let here = on(v, &m.node);
    let over = m.over.iter().cloned().chain(here.iter().map(|c| c.id.clone())).collect();
    for c in here {
        tx.put(CopyRow {
            lost: true,
            reason: "NodeDead".into(),
            text: match back {
                true => format!("{name} was switched off"),
                false => format!("{who} confirmed that {name} is off"),
            },
            ..c
        });
    }
    let dead = Dead { boot: boot.into(), by: who.into(), reason: reason.into(), at: tx.now, off: back };
    tx.put(MachineRow { dead: Some(dead), state: NodeState::Lost, why: reason.into(), over, ..m });
}
/// A core of the release before would drop the mark without a word when it writes the row again, and programs
/// would come to a machine that must have none.
fn may_close(v: &View) -> Result<(), Fault> {
    finished(v, "machines without programs")
}
/// Why a new database of `class: production` could run nowhere. While no machine has joined nobody knows it, and one that
/// is there already is left to the scheduler.
pub(crate) fn no_machine_for(v: &View, o: &Object) -> Option<String> {
    let production = o.spec.get("class").and_then(Value::as_text) == Some("production");
    if !production || v.named(&o.namespace, &o.label()).is_some() {
        return None;
    }
    let gone = |n: &NodeRow| v.row::<MachineRow>(n.hello.node.as_str()).is_some_and(|m| m.gone());
    let want: Vec<String> = kermanich_types::pod::POSTGRES_RUNS_ON.iter().map(|p| (*p).to_owned()).collect();
    let mut other = vec![];
    for n in v.rows::<NodeRow>("").into_iter().filter(|n| !gone(n)) {
        let its = crate::loads::processor(&n.hello.platform);
        if want.iter().any(|w| w == its) {
            return None;
        }
        other.push(crate::loads::has(&n.hello.name, its));
    }
    (!other.is_empty()).then(|| crate::loads::no_processor(&want, other))
}
pub(crate) fn finished(v: &View, what: &str) -> Result<(), Fault> {
    if v.format() >= 2 {
        return Ok(());
    }
    let text = format!("members of the release before may still run, and they do not know {what}");
    Err(Fault::new("UpgradeNotFinished", text).fix("finish the upgrade first: kermanich upgrade finish"))
}
/// For a machine, or for one that has a token and has not joined yet.
fn close(v: &View, tx: &mut Tx, name: &str, reason: &str, who: &str) -> Result<(), Fault> {
    if reason.trim().is_empty() {
        return Err(Fault::new("NoReason", "closing a machine needs a reason"));
    }
    may_close(v)?;
    let c = Some(Closed { reason: reason.into(), by: who.into(), at: tx.now });
    match named(v, name) {
        Ok(m) if m.closed.as_ref().is_some_and(|c| c.reason == reason) => return Ok(()),
        Ok(m) => tx.put(MachineRow { closed: c, ..m }),
        Err(f) => {
            let its = |t: &TokenRow| !t.member && t.name == name && t.until > tx.now;
            let t = v.rows::<TokenRow>("").into_iter().find(its).ok_or(f)?;
            tx.put(TokenRow { closed: c, ..t });
        }
    }
    tx.audit(None, "node closed", Value::map([("node", name.into()), ("reason", reason.into())]));
    Ok(())
}
pub(crate) fn remove(v: &View, tx: &mut Tx, name: &str) -> Result<(), Fault> {
    let m = exactly(v, name)?;
    let mut left: Vec<String> = on(v, &m.node).iter().map(|c| label(v, &c.workload)).collect();
    let disks: Vec<String> = volumes_on(v, &m.node).iter().map(|i| label(v, i)).collect();
    // Draining moves copies, but no disks.
    let fix = match left.is_empty() {
        false => format!("`kermanich node drain {name}`"),
        true => "a disk goes when its object is deleted and the days for which it is kept are over".into(),
    };
    left.extend(disks);
    left.dedup();
    if !left.is_empty() {
        let text = format!("{name} still has {}", left.join(", "));
        return Err(Fault::new("NotEmpty", text).fix(fix));
    }
    if let Some(n) = v.row::<NodeRow>(m.node.as_str()) {
        tx.drop_row(n);
    }
    if let Some(p) = v.row::<crate::power::PowerRow>(m.node.as_str()) {
        tx.drop_row(p);
    }
    tx.audit(
        None,
        "node removed",
        Value::map([("name", m.name.as_str().into()), ("id", m.node.as_str().into())]),
    );
    tx.drop_row(m);
    Ok(())
}

pub fn list(v: &View, live: &Nodes, now: u64) -> Vec<NodeView> {
    let mut out = vec![];
    for m in machines(v) {
        let hello = v.row::<NodeRow>(m.node.as_str()).map(|n| n.hello);
        let here = on(v, &m.node);
        let mut left: Vec<String> = vec![];
        let draining = m.draining(now);
        if draining {
            left = here.iter().map(|c| label(v, &c.workload)).collect();
            left.sort();
            left.dedup();
        }
        let (state, why) = match () {
            () if m.blocked.is_some() => ("blocked".into(), m.blocked.clone().unwrap_or_default()),
            () if m.state == NodeState::Ready && draining && here.is_empty() => {
                ("drained".into(), m.drain.as_ref().map(|d| d.reason.clone()).unwrap_or_default())
            }
            () if m.state == NodeState::Ready && draining => {
                ("draining".into(), m.drain.as_ref().map(|d| d.reason.clone()).unwrap_or_default())
            }
            () if m.barred() => {
                let why =
                    "it came back in the boot that counts as over, so others may do its work. Start it again";
                (m.word().to_owned(), why.into())
            }
            () if m.state == NodeState::Ready && m.locked.is_some() => {
                let l = m.locked.as_ref().expect("just checked");
                let what = "its keys do not open, so it gets nothing new, and what runs there stays";
                (m.word().to_owned(), format!("{what}: {}", l.why))
            }
            () if m.state == NodeState::Ready && m.closed.is_some() => {
                let c = m.closed.as_ref().expect("just checked");
                let stay = match here.len() {
                    0 => String::new(),
                    n => format!(". {n} copies stay until they are replaced or drained"),
                };
                ("closed".into(), format!("no new programs, says {}: {}{stay}", c.by, c.reason))
            }
            () => match crate::power::said(v, &m.node) {
                said if m.state == NodeState::Lost && !said.is_empty() => {
                    (m.word().to_owned(), format!("{}. Switching it off: {said}", m.why))
                }
                _ => (m.word().to_owned(), m.why.clone()),
            },
        };
        let why = match &m.battery {
            Some(b) if why.is_empty() => format!("takes nothing new, because it {b}"),
            Some(b) => format!("{why}. It {b}"),
            None => why,
        };
        // Its settings are not what somebody meant. Nothing follows from that here.
        let unknown = hello.as_ref().map(|h| h.unknown.join(". ")).unwrap_or_default();
        let why = match (why.is_empty(), unknown.is_empty()) {
            (_, true) => why,
            (true, false) => unknown,
            (false, false) => format!("{why}. {unknown}"),
        };
        let (cpu, memory) = hello.as_ref().map_or((0, 0), |h| (h.cpu_milli, h.memory_bytes));
        let program = hello.as_ref().map(|h| h.program.clone()).unwrap_or_default();
        let processor = hello.as_ref().map(|h| crate::loads::processor(&h.platform).to_owned());
        out.push(NodeView {
            processor: processor.unwrap_or_default(),
            name: m.name.clone(),
            id: m.node.to_string(),
            state,
            why,
            since: m.since,
            labels: m.labels.clone(),
            copies: here.len() as u32,
            cpu_milli: (here.iter().map(|c| c.takes().0).sum(), cpu),
            memory_bytes: (here.iter().map(|c| c.takes().1).sum(), memory),
            address: m.address.to_string(),
            boot: hello.map(|h| h.boot).unwrap_or_default(),
            fingerprint: m.key.map(|k| k.fingerprint()).unwrap_or_default(),
            left,
            program,
        });
    }
    for t in v.rows::<TokenRow>("").into_iter().filter(|t| !t.member && t.until > now) {
        let Some(key) = t.used.filter(|_| t.refused.is_none()) else { continue };
        let facts = t.asks.as_ref().map(|a| a.facts.clone());
        out.push(NodeView {
            processor: String::new(),
            name: t.name.clone(),
            id: String::new(),
            state: "joining".into(),
            why: match t.closed.is_some() || facts.as_ref().is_some_and(|f| f.closed) {
                _ if t.replace.is_some() => {
                    "has new keys, and waits until a person has compared them. The old one counts until then"
                        .into()
                }
                true => "waits until a person has compared its key. It will be closed for programs".into(),
                false => "waits until a person has compared its key".into(),
            },
            since: t.until - TOKEN_MS,
            labels: t.labels.clone(),
            copies: 0,
            cpu_milli: (0, facts.as_ref().map_or(0, |f| f.cpu_milli)),
            memory_bytes: (0, facts.as_ref().map_or(0, |f| f.memory_bytes)),
            address: String::new(),
            boot: facts.map(|f| f.boot).unwrap_or_default(),
            fingerprint: key.fingerprint(),
            left: vec![],
            program: Default::default(),
        });
    }
    let _ = live;
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// What a person should know before they say that a machine is off.
async fn about(v: &View, live: &Nodes, name: &str, now: u64) -> Result<AboutNode, Fault> {
    let m = named(v, name)?;
    let node = list(v, live, now).into_iter().find(|n| n.id == m.node.as_str());
    let node = node.ok_or_else(|| unknown(name))?;
    let zone = |m: &MachineRow| m.labels.get("zone").cloned().unwrap_or_default();
    let others = machines(v).into_iter().filter(|o| o.node != m.node);
    let near = others.filter(|o| live.last_pulse(&o.node).is_some_and(|l| l + crate::loss::SILENT_MS > now));
    let near: Vec<(Id, String)> = near.map(|o| (o.node.clone(), zone(&o))).collect();
    let (seen, _) = live.ask_neighbours(&near, &m.node, &zone(&m), now).await;
    let names = |ids: &mut dyn Iterator<Item = Id>| {
        let all: BTreeSet<String> = ids.map(|i| label(v, &i)).collect();
        all.into_iter().collect::<Vec<_>>()
    };
    Ok(AboutNode {
        node,
        heard: live.last_pulse(&m.node),
        now,
        seen,
        copies: names(&mut on(v, &m.node).into_iter().map(|c| c.workload)),
        disks: names(&mut volumes_on(v, &m.node).into_iter()),
    })
}

/// What people ask about nodes. Members of the store are the server's business.
pub async fn answer(db: &Db, nodes: &Nodes, who: &str, q: ClusterRequest) -> Result<ClusterReply, Fault> {
    let now = db.world.now();
    if let ClusterRequest::AboutNode { name } = &q {
        return about(&db.view(), nodes, name, now).await.map(|a| ClusterReply::About(Box::new(a)));
    }
    let change = |f: &mut (dyn FnMut(&View, &mut Tx) -> Result<(), Fault> + Send)| {
        // A closure per request would need a type for each; one loop is enough.
        let mut tx = db.tx(who);
        let v = db.view();
        f(&v, &mut tx).map(|()| tx)
    };
    let mut made = None;
    let mut act = |v: &View, tx: &mut Tx| -> Result<(), Fault> {
        match &q {
            ClusterRequest::Nodes => Ok(()),
            ClusterRequest::AddNode { name, labels } => {
                labels.iter().try_for_each(|(k, x)| plain(k).and_then(|()| plain(x)))?;
                let secret = token(v, tx, name, labels.clone(), false, None)?;
                let t = JoinToken { cores: nodes.cores(), name: name.clone(), secret };
                made = Some(t.write().map_err(|e| Fault::new("Bug", e.to_string()))?);
                Ok(())
            }
            ClusterRequest::ReplaceKey { name } => {
                finished(v, "new keys for a node")?;
                let m = named(v, name)?;
                let secret = token(v, tx, &m.name, m.labels, false, Some(m.node))?;
                let t = JoinToken { cores: nodes.cores(), name: m.name, secret };
                made = Some(t.write().map_err(|e| Fault::new("Bug", e.to_string()))?);
                Ok(())
            }
            ClusterRequest::AcceptNode { name, fingerprint } => accept(v, tx, name, fingerprint),
            ClusterRequest::Label { name, set, remove } => {
                let mut m = named(v, name)?;
                set.iter().try_for_each(|(k, x)| plain(k).and_then(|()| plain(x)))?;
                m.labels.retain(|k, _| !remove.contains(k));
                m.labels.extend(set.clone());
                tx.audit(None, "labels changed", Value::map([("node", m.name.as_str().into())]));
                tx.put(m);
                Ok(())
            }
            ClusterRequest::Drain { name, reason, for_ms } => {
                if reason.trim().is_empty() {
                    return Err(Fault::new("NoReason", "a drain needs a reason"));
                }
                let m = named(v, name)?;
                let until = tx.now + (*for_ms).clamp(60_000, LONGEST_DRAIN_MS);
                let d = Drain { reason: reason.clone(), by: who.into(), until };
                let detail = [("node", m.name.as_str().into()), ("reason", reason.as_str().into())];
                tx.audit(None, "drain", Value::map(detail));
                tx.put(MachineRow { drain: Some(d), ..m });
                Ok(())
            }
            ClusterRequest::Undrain { name } => {
                let m = named(v, name)?;
                tx.audit(None, "drain ended", Value::map([("node", m.name.as_str().into())]));
                tx.put(MachineRow { drain: None, blocked: None, ..m });
                Ok(())
            }
            ClusterRequest::CloseNode { name, reason } => close(v, tx, name, reason, who),
            ClusterRequest::OpenNode { name } => {
                let m = named(v, name)?;
                if m.closed.is_some() {
                    tx.audit(None, "node opened", Value::map([("node", m.name.as_str().into())]));
                    tx.put(MachineRow { closed: None, ..m });
                }
                Ok(())
            }
            ClusterRequest::ConfirmDead { name, boot, reason } => {
                confirm_dead(v, tx, name, boot, reason, who)
            }
            ClusterRequest::RemoveNode { name } => remove(v, tx, name),
            ClusterRequest::AboutNode { .. } => unreachable!("above"),
            _ => Err(Fault::new("NotHere", "this core is not a member of a replicated store")),
        }
    };
    loop {
        let tx = change(&mut act)?;
        match db.commit(tx).await {
            Ok(_) => break,
            Err(crate::db::WriteError::Conflict(_)) => crate::world::sleep_ms(5).await,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(match made {
        Some(t) => ClusterReply::Token(t),
        None => ClusterReply::Nodes(list(&db.view(), nodes, now)),
    })
}
