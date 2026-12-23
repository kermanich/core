//! Machines of a group that join by themselves: their cloud says which instance asks, and this file decides whether
//! that is enough. `spec4.md`, section 21.
//!
//! Nothing here deletes anything, and "nobody can tell now" is never the same as "no": the machine asks again.
use crate::{
    builtin::aws::group,
    cloud::AccountRow,
    db::{Row, Tx, View},
    link::Links,
    nodes::{self, NodeState},
};
use kermanich_model::{Id, Object, State, Value};
use kermanich_proto::{
    cloud::{InCloud, Role, Urgency},
    node::{CoreAt, JoinAnswer, JoinRequest},
    proof::{CloudProof, FRESH_MS, GroupToken, Instance, Vouch, Vouched},
    tls::PublicKey,
};
use serde::{Deserialize, Serialize};
use std::{net::IpAddr, time::Duration};

/// The answer of the cloud has to come in this time.
const CLOUD: Duration = Duration::from_secs(20);
/// Strangers can make the core ask the cloud, so only so many do at once.
pub(crate) const AT_ONCE: usize = 4;

/// One instance that a group made and that has shown who it is. It joins once: the row stays when a person takes the
/// machine off the list, so that nobody comes back with its role.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InstanceRow {
    #[serde(skip)]
    pub rev: u64,
    /// `i-0abc`
    pub instance: String,
    /// The `NodeGroup` that made it.
    pub group: Id,
    /// The name of its part, and of the machine.
    pub name: String,
    /// The key that it has joined with. `None`: it has not joined.
    pub key: Option<PublicKey>,
    pub node: Option<Id>,
    /// Why its last question was not enough, and since when it is this reason.
    pub trouble: String,
    pub at: u64,
}
impl Row for InstanceRow {
    const TABLE: &'static str = "joined_instances";
    fn key(&self) -> String {
        self.instance.clone()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}

#[derive(Debug, PartialEq)]
enum Verdict {
    In,
    Not(String),
    /// Something is missing that may still come.
    Yet(String),
}
use Verdict::{In, Not, Yet};

fn the_group(v: &View, id: &str) -> Option<Object> {
    let o = v.object(&Id::parse(id)?)?;
    let good = o.kind == group::KIND && crate::builtin::aws::is_class(&o) && o.state == State::Wanted;
    good.then_some(o)
}
pub(crate) fn account_of(v: &View, g: &Object) -> Option<AccountRow> {
    v.row(g.origin.target.as_ref()?.as_str())
}
/// For the launch template of a group. `None`: no member is known, and a machine that knows none finds nobody.
pub fn token(v: &View, g: &Object, cores: &[CoreAt], installation: &str) -> Option<GroupToken> {
    let place = account_of(v, g)?.place;
    (!cores.is_empty()).then(|| GroupToken {
        cores: cores.to_vec(),
        installation: installation.into(),
        group: g.id.to_string(),
        cloud: place.cloud,
        region: place.region,
    })
}
/// What can be told before anybody asks the cloud. Gives the account of the group.
fn before(
    v: &View,
    p: &CloudProof,
    q: &JoinRequest,
    key: &PublicKey,
    us: &str,
    now: u64,
) -> Result<AccountRow, Verdict> {
    let no = |t: &str| Err(Not(t.to_owned()));
    if p.installation != us {
        return no("this machine is meant for another installation");
    }
    if let Err(why) = p.check(key, &q.facts.tunnel_key) {
        return Err(Not(format!("the proof is not good: {why}")));
    }
    let Some(g) = the_group(v, &p.group) else {
        return no("there is no such group of machines here");
    };
    if group::role(&g).is_none() {
        return Err(Not(format!("{} names no role, so its machines join with a token", g.label())));
    }
    let account = account_of(v, &g);
    let Some(account) = account else { return Err(Yet(format!("{} has no account", g.label()))) };
    if account.place.cloud != p.cloud || account.place.region != p.region {
        return no("the proof is of another cloud or region than the group");
    }
    if let Some(why) = nodes::unfit(q) {
        return Err(Not(why));
    }
    let off = p.signed_at().map_or(u64::MAX, |at| at.abs_diff(now));
    if off > FRESH_MS {
        // The answer brings our time, so the next one is good even if its clock stays wrong.
        return Err(Yet(format!("its clock and that of the core are {} min apart", off / 60_000)));
    }
    Ok(account)
}
/// Whether the group made this instance. Its handle came from our own create. `Err`: nobody can tell yet.
fn its_part(v: &View, g: &Object, instance: &str) -> Result<Option<Object>, String> {
    let all: Vec<Object> = v.children(&g.id).into_iter().filter(|c| c.kind == group::INSTANCE).collect();
    if let Some(o) = all.iter().find(|c| group::made(v, c).as_deref() == Some(instance)) {
        return Ok(Some(o.clone()));
    }
    match all.iter().any(|c| c.state == State::Wanted && group::made(v, c).is_none()) {
        true => Err("the core does not know yet which instances the group has made".into()),
        false => Ok(None),
    }
}
/// With what the cloud has said. Read and written in one step, so that an instance joins only once.
fn decide(
    v: &View,
    tx: &mut Tx,
    p: &CloudProof,
    q: &JoinRequest,
    key: PublicKey,
    i: &Instance,
    from: Option<IpAddr>,
) -> Verdict {
    let Some(g) = the_group(v, &p.group) else { return Not("the group of this machine is gone".into()) };
    let account = account_of(v, &g);
    if account.is_none_or(|a| a.place.account != i.account) || group::role(&g).as_ref() != Some(&i.role) {
        return Not(format!("the machine does not have the account and the role of {}", g.label()));
    }
    let part = match its_part(v, &g, &i.instance) {
        Ok(Some(o)) if o.state == State::Wanted => o,
        Ok(Some(_)) => return Not(format!("{} is being removed", i.instance)),
        Ok(None) => return Not(format!("{} has not made {}", g.label(), i.instance)),
        Err(why) => return Yet(why),
    };
    // From here on it is a machine of the group, so what goes wrong is worth a note for people.
    let old = v.row::<InstanceRow>(&i.instance);
    let row = old.clone().unwrap_or_else(|| InstanceRow {
        rev: 0,
        instance: i.instance.clone(),
        group: g.id.clone(),
        name: part.name.clone(),
        key: None,
        node: None,
        trouble: String::new(),
        at: tx.now,
    });
    let note = |tx: &mut Tx, trouble: &str| {
        if row.trouble != trouble {
            let detail = [("instance", i.instance.as_str().into()), ("why", trouble.into())];
            tx.audit(Some(&g), "a machine of a group could not join", Value::map(detail));
            tx.put(InstanceRow { trouble: trouble.into(), at: tx.now, ..row.clone() });
        }
    };
    if row.key.is_some() {
        let on_list = row.node.as_ref().is_some_and(|n| v.row::<nodes::MachineRow>(n.as_str()).is_some());
        let why = match on_list {
            true => "it asks with other keys than those it has joined with",
            false => "it was taken off the list of machines, and an instance joins only once",
        };
        note(tx, why);
        return Not(why.into());
    }
    if let Some(m) = group::by_instance(v, &i.instance) {
        let why = format!("the node {} is this instance already", m.name);
        note(tx, &why);
        return Not(why);
    }
    if !i.running {
        return Yet(format!("{} is not shown as running yet", i.instance));
    }
    let from = from.map(|a| a.to_canonical());
    if !from.is_some_and(|a| i.addresses.iter().any(|x| x.to_canonical() == a)) {
        let at = from.map_or("an unknown address".into(), |a| a.to_string());
        let why = format!("it asks from {at}, which is none of the addresses of the instance");
        note(tx, &why);
        return Yet(why);
    }
    let mut labels = std::collections::BTreeMap::from([
        (group::GROUP.to_owned(), g.name.clone()),
        (crate::builtin::aws::volume::INSTANCE.to_owned(), i.instance.clone()),
    ]);
    if !i.zone.is_empty() {
        labels.insert("zone".into(), i.zone.clone());
    }
    match nodes::enroll(v, tx, &part.name, labels, None, key, q) {
        Ok(node) => {
            tx.put(InstanceRow {
                key: Some(key),
                node: Some(node),
                trouble: String::new(),
                at: tx.now,
                ..row.clone()
            });
            In
        }
        Err(f) => {
            note(tx, &f.text);
            Yet(f.text)
        }
    }
}

impl Links {
    /// One question of a machine with a proof. `from`: where its connection comes from.
    pub async fn prove(&self, q: &JoinRequest, key: &PublicKey, from: Option<IpAddr>) -> JoinAnswer {
        let known = || nodes::known(&self.db.view(), key, &self.installation, &self.nodes.cores());
        let verdict = match known() {
            Some(a) => return a,
            None => self.verdict(q, key, from).await,
        };
        match verdict {
            In => known().unwrap_or_else(|| self.yet(key, "it was taken in and is not on the list yet")),
            Not(why) => JoinAnswer::Refused { why },
            Yet(why) => self.yet(key, &why),
        }
    }
    fn yet(&self, key: &PublicKey, why: &str) -> JoinAnswer {
        JoinAnswer::Pending { fingerprint: key.fingerprint(), why: why.into(), now: self.db.world.now() }
    }
    async fn verdict(&self, q: &JoinRequest, key: &PublicKey, from: Option<IpAddr>) -> Verdict {
        let Some(p) = &q.proof else { return Not("there is no proof".into()) };
        let account = match before(&self.db.view(), p, q, key, &self.installation, self.db.world.now()) {
            Ok(a) => a,
            Err(v) => return v,
        };
        let Some(b) = self.engines.of_cloud(&p.cloud).cloned() else {
            return Yet(format!("no engine for {} runs here", p.cloud));
        };
        let Ok(_place) = self.nodes.proofs.try_acquire() else {
            return Yet("many machines ask at once".into());
        };
        let mut cloud = InCloud {
            place: account.place,
            target: account.target.to_string(),
            manage: false,
            correct: false,
            credential: None,
            urgency: Urgency::PersonWaits,
        };
        if let Err(f) = self.engines.lend.fill(&mut cloud, Role::Reader, "join").await {
            return Yet(format!("the core cannot ask the cloud: {}", f.text));
        }
        let ask = Vouch { cloud, proof: p.clone() };
        let i = match tokio::time::timeout(CLOUD, b.engine.vouch(&ask)).await {
            Ok(Vouched::By(i)) => i,
            Ok(Vouched::Refused(why)) => return Not(format!("the cloud does not confirm it: {why}")),
            Ok(Vouched::Unclear(why)) => return Yet(format!("the cloud did not say who it is: {why}")),
            Err(_) => return Yet("the cloud did not answer in time".into()),
        };
        let mut verdict = Yet(String::new());
        let r = self.change(|v, tx| verdict = decide(v, tx, p, q, *key, &i, from)).await;
        r.map_or_else(|e| Yet(format!("the store did not take it: {e}")), |()| verdict)
    }
}

/// For the group: what is wrong with this machine of its own, if it is meant to join by itself. `None`: it works.
pub(crate) fn missing(v: &View, part: &Object, now: u64) -> Option<String> {
    /// After this long it is not only slow.
    const LONG: u64 = 15 * 60_000;
    let i = group::made(v, part)?;
    let row = v.row::<InstanceRow>(&i);
    let why = row.as_ref().map(|r| r.trouble.as_str()).filter(|t| !t.is_empty());
    let Some(m) = group::by_instance(v, &i) else {
        let late = now.saturating_sub(part.created) > LONG;
        return Some(match (why, late) {
            (Some(why), _) => format!("{} ({i}) has not joined: {why}", part.name),
            (_, true) => format!(
                "{} ({i}) has not joined for 15 minutes. On the machine: journalctl -u kermanich-node",
                part.name
            ),
            _ => format!("{} joins", part.name),
        });
    };
    if m.barred() || !matches!(m.state, NodeState::Ready) {
        let more = why.map(|w| format!(": {w}")).unwrap_or_default();
        return Some(format!("{} is {}{more}", m.name, m.word()));
    }
    None
}
/// It has joined once and somebody took it off the list. It never comes back, so the group needs another one.
pub(crate) fn used_up(v: &View, part: &Object) -> bool {
    let Some(i) = group::made(v, part) else { return false };
    let joined = v.row::<InstanceRow>(&i).is_some_and(|r| {
        r.key.is_some() && r.node.is_some_and(|n| v.row::<nodes::MachineRow>(n.as_str()).is_none())
    });
    joined && group::by_instance(v, &i).is_none()
}
