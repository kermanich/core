//! How much a namespace may take, together with everything below it. Whoever decides for the namespace above
//! sets it, so nobody raises their own limit.
//!
//! It is checked twice: the plan refuses files that ask for more, and the change that adds copies or a disk
//! counts again, so neither a scaler nor a claim gets past it. What runs is never stopped for a limit.
//!
//! Prior art, Kubernetes 1218fe6f: `apiserver/pkg/admission/plugin/resourcequota/controller.go`
//! (`checkQuotas`, `CheckRequest`) and `pkg/quota/v1/evaluator/core/pods.go` (`QuotaV1Pod`). The same: what
//! is there may stay above a limit that was lowered, two requests cannot both take the last room, and copies
//! that have ended or are stuck on a lost machine are not counted. Different: a limit holds for the whole tree
//! below a namespace; it is counted from the rows each time instead of a stored sum that a controller
//! corrects; and the plan says it, while a Deployment there is accepted and only its Pods fail.
use crate::{
    builtin::{self, per_node, service, volume},
    capture,
    compile::size,
    db::{CopyRow, Db, NamespaceRow, Row, Tx, View, VolumeRow},
    loads::Full,
    nodes::{self, MachineRow},
    outside::covers,
    scale::ScaleRow,
};
use kermanich_model::{Id, Object, State, Value};
use kermanich_proto::{
    Fault,
    client::Request,
    cluster::{ClusterReply, ClusterRequest, Counted, LimitView},
    engine::Outcome,
    node::VolumeWant,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub type Amounts = BTreeMap<Counted, u64>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LimitRow {
    #[serde(skip)]
    pub rev: u64,
    pub namespace: String,
    pub most: Amounts,
    pub by: String,
    pub since: u64,
}
impl Row for LimitRow {
    const TABLE: &'static str = "limits";
    fn key(&self) -> String {
        self.namespace.clone()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}

/// The namespace that decides about the limit of this one. `/` has none above it.
pub fn above(path: &str) -> &str {
    path.rsplit_once('/').map_or("/", |p| if p.0.is_empty() { "/" } else { p.0 })
}
fn add(to: &mut Amounts, x: &Amounts) {
    for (k, n) in x {
        let e = to.entry(*k).or_default();
        *e = e.saturating_add(*n);
    }
}
pub fn one_copy(cpu_milli: u64, memory: u64) -> Amounts {
    Amounts::from([(Counted::Cpu, cpu_milli), (Counted::Memory, memory), (Counted::Copies, 1)])
}

#[derive(Default)]
struct Taken {
    all: Amounts,
    /// The part of it that ends soon by itself.
    going: Amounts,
}
/// What a copy takes of a limit. `None`: nothing. A copy that the installation itself replaces, because its
/// machine is lost or emptied, does not stand in the way of the next one.
fn takes(v: &View, c: &CopyRow, now: u64) -> Option<Amounts> {
    if c.is_over() || c.is_finished() {
        return None;
    }
    let movable = c.volumes.is_empty() && c.slot.is_none() && c.run.is_none();
    let left = || c.moving || v.row::<MachineRow>(c.node.as_str()).is_some_and(|m| m.draining(now));
    if movable && ((c.stop.is_some() && c.reason == "NodeLost") || left()) {
        return None;
    }
    Some(one_copy(c.cpu_milli, c.memory))
}
/// Everything in this namespace and below it, counted from the rows.
fn taken(v: &View, path: &str, now: u64) -> Taken {
    let mut t = Taken::default();
    for n in v.rows::<NamespaceRow>("").into_iter().filter(|n| covers(path, &n.path)) {
        for (label, id) in v.labels(&n.id) {
            let kind = label.split('/').next().unwrap_or_default();
            if builtin::is_workload(kind) {
                for c in v.copies(&id) {
                    let Some(a) = takes(v, &c, now) else { continue };
                    add(&mut t.all, &a);
                    if c.stop.is_some() {
                        add(&mut t.going, &a);
                    }
                }
            } else if kind == "Volume" {
                let bytes = match v.row::<VolumeRow>(id.as_str()).map(|r| r.want) {
                    Some(
                        VolumeWant::Exists { bytes, .. }
                        | VolumeWant::Attached { bytes, .. }
                        | VolumeWant::Image { bytes, .. }
                        | VolumeWant::Copy { bytes, .. },
                    ) => bytes,
                    // It lies there until the time to undo the delete is over.
                    Some(
                        VolumeWant::Trashed
                        | VolumeWant::ImageGone { .. }
                        | VolumeWant::Base { .. }
                        | VolumeWant::CopyGone { .. },
                    ) => v.object(&id).map_or(0, |o| volume::bytes(&o)),
                    _ => 0,
                };
                add(&mut t.all, &Amounts::from([(Counted::Disk, bytes)]));
            } else if kind == capture::KIND {
                add(&mut t.all, &capture::taken(v, &id));
            }
        }
    }
    t
}
fn of<'a>(v: &View, path: &'a str) -> impl Iterator<Item = LimitRow> + use<'a> {
    v.rows::<LimitRow>("").into_iter().filter(move |l| covers(&l.namespace, path))
}
fn get(a: &Amounts, k: Counted) -> u64 {
    a.get(&k).copied().unwrap_or(0)
}
/// How often `one` still fits, and what is too little for once more.
fn times(l: &LimitRow, t: &Amounts, one: &Amounts) -> (u64, Vec<String>) {
    let (mut fit, mut why) = (u64::MAX, vec![]);
    for (k, most) in &l.most {
        let (need, has) = (get(one, *k), get(t, *k));
        let Some(n) = most.saturating_sub(has).checked_div(need) else { continue };
        fit = fit.min(n);
        if n == 0 {
            why.push(format!(
                "{} may have {}, {} are taken, and {} are needed: {} too much",
                l.namespace,
                k.say(*most),
                k.say(has),
                k.say(need),
                k.say((has + need).saturating_sub(*most)),
            ));
        }
    }
    (fit, why)
}
/// How often `one` still fits under all limits of this namespace.
pub fn fit(v: &View, namespace: &Id, one: &Amounts, now: u64) -> u64 {
    let path = v.path(namespace);
    of(v, &path).map(|l| times(&l, &taken(v, &l.namespace, now).all, one).0).min().unwrap_or(u64::MAX)
}
/// Takes room for up to `count` times `one`, within the same change. At least one fits, or it is refused.
pub fn take(v: &View, tx: &mut Tx, namespace: &Id, one: &Amounts, count: usize) -> Result<usize, Outcome> {
    let path = v.path(namespace);
    let mut fit = count;
    for mut l in of(v, &path) {
        let (n, why) = times(&l, &taken(v, &l.namespace, tx.now).all, one);
        if n == 0 {
            let f = Fault::new("OverLimit", why.join(". "));
            let f = f.fix(format!(
                "take less, or an owner of {} changes it: kermanich limit set {}",
                above(&l.namespace),
                l.namespace
            ));
            return Err(Outcome::Refused { fault: f, permanent: false });
        }
        fit = fit.min(usize::try_from(n).unwrap_or(usize::MAX));
        // The limit as it was read, and nobody else who takes something of it meanwhile.
        tx.expect(&mut l);
        tx.claim_limit(v, &l.namespace);
    }
    Ok(fit)
}
/// As `Loads::full`, for limits: whether another copy is refused, and which of `mine` could go for it.
pub fn full(v: &View, namespace: &Id, one: &Amounts, mine: &[Id], now: u64) -> Option<Full> {
    let path = v.path(namespace);
    let mut out: Option<Full> = None;
    for l in of(v, &path) {
        let t = taken(v, &l.namespace, now);
        let (n, why) = times(&l, &t.all, one);
        if n > 0 {
            continue;
        }
        let without = |gone: &Amounts| {
            let rest = t.all.iter().map(|(k, n)| (*k, n.saturating_sub(get(gone, *k)))).collect();
            times(&l, &rest, one).0 > 0
        };
        let leaves = |id: &&Id| v.copy(id).and_then(|c| takes(v, &c, now)).is_some_and(|a| without(&a));
        let instead = mine.iter().filter(leaves).cloned().collect();
        out = both(out, Some(Full { why: why.join(". "), soon: without(&t.going), instead }));
    }
    out
}
/// Two things in the way at once: only what helps against both helps.
pub fn both(a: Option<Full>, b: Option<Full>) -> Option<Full> {
    match (a, b) {
        (Some(a), Some(b)) => Some(Full {
            why: format!("{}. {}", a.why, b.why),
            soon: a.soon && b.soon,
            instead: a.instead.into_iter().filter(|i| b.instead.contains(i)).collect(),
        }),
        (a, b) => a.or(b),
    }
}

/// What a file asks for all the time. Jobs are left out: they wait for room when they begin. So are the parts
/// of an add-on that does not exist yet, because only its engine knows them.
fn asks(v: &View, o: &Object, machines: &[MachineRow]) -> Amounts {
    let (cpu, memory) = size(&o.spec);
    let copies =
        o.spec.get("copies").and_then(Value::as_int).and_then(|n| u64::try_from(n).ok()).unwrap_or(1);
    let several = |n: u64| one_copy(cpu, memory).into_iter().map(|(k, x)| (k, x.saturating_mul(n))).collect();
    match o.kind.as_str() {
        "Service" => several(service::bounds(o).map_or(copies, |b| b.0.into())),
        "NodeService" => several(machines.iter().filter(|m| per_node::belongs(o, m)).count() as u64),
        "StatefulService" => {
            let mut a: Amounts = several(copies);
            let disks = o.spec.get("volumes").and_then(Value::as_map).into_iter().flat_map(BTreeMap::values);
            a.insert(Counted::Disk, disks.map(volume::size_of).sum::<u64>().saturating_mul(copies));
            a
        }
        "Volume" => {
            let of_set =
                o.owner.as_ref().and_then(|p| v.object(p)).is_some_and(|p| p.kind == "StatefulService");
            let elsewhere = o.spec.get("class").is_some();
            let bytes = if of_set || elsewhere { 0 } else { volume::bytes(o) };
            Amounts::from([(Counted::Disk, bytes)])
        }
        _ => Amounts::new(),
    }
}
/// Refuses files that ask for more than a limit allows, unless they ask for less than before. The other
/// value: what will not be possible, although the files are fine.
pub fn check(
    v: &View,
    target: &Id,
    spaces: &[NamespaceRow],
    wanted: &[&Object],
) -> Result<Vec<String>, Fault> {
    let limits = v.rows::<LimitRow>("");
    let mut notes = vec![];
    if limits.is_empty() {
        return Ok(notes);
    }
    let machines = nodes::machines(v);
    let before: BTreeMap<Id, String> =
        v.rows::<NamespaceRow>("").into_iter().map(|n| (n.id, n.path)).collect();
    let mut after = before.clone();
    after.extend(spaces.iter().map(|n| (n.id.clone(), n.path.clone())));
    let stays = |o: &Object| matches!(o.state, State::Wanted | State::Detached);
    let mut faults = vec![];
    for l in limits.iter().filter(|l| spaces.iter().any(|n| covers(&l.namespace, &n.path))) {
        let below = |all: &BTreeMap<Id, String>, n: &Id| all.get(n).is_some_and(|p| covers(&l.namespace, p));
        let (mut was, mut will) = (Amounts::new(), Amounts::new());
        for n in after.keys().filter(|n| below(&before, n) || below(&after, n)) {
            for o in v.in_namespace(n).iter().filter(|o| stays(o)) {
                let a = asks(v, o, &machines);
                if below(&before, n) {
                    add(&mut was, &a);
                }
                // Whatever this target had is described by its files from now on. Its parts stay.
                if below(&after, n) && (o.owner.is_some() || o.origin.target.as_ref() != Some(target)) {
                    add(&mut will, &a);
                }
            }
        }
        for o in wanted.iter().filter(|o| below(&after, &o.namespace)) {
            add(&mut will, &asks(v, o, &machines));
        }
        for (k, most) in &l.most {
            let (was, will) = (get(&was, *k), get(&will, *k));
            if will > *most && will > was {
                faults.push(format!(
                    "{} may have {}, and with these files it asks for {}: {} too much",
                    l.namespace,
                    k.say(*most),
                    k.say(will),
                    k.say(will - most)
                ));
            } else if will > *most {
                notes.push(format!(
                    "{} asks for {} and may have {} since its limit was lowered. What runs stays, and \
                     nothing more starts",
                    l.namespace,
                    k.say(will),
                    k.say(*most)
                ));
            }
        }
        for o in wanted.iter().filter(|o| o.kind == "Service" && below(&after, &o.namespace)) {
            let Some((min, max)) = service::bounds(o) else { continue };
            let (cpu, memory) = size(&o.spec);
            let one = one_copy(cpu, memory);
            let more = times(l, &will, &one).0.saturating_add(min.into());
            if more < max.into() {
                notes.push(format!(
                    "{} may scale to {max} copies, and the limit of {} leaves room for {more}",
                    o.label(),
                    l.namespace
                ));
            }
        }
    }
    match faults.is_empty() {
        true => Ok(notes),
        false => Err(Fault::new("OverLimit", faults.join("\n")).fix(
            "ask for less, or whoever owns the namespace above raises it: kermanich limit set <namespace>",
        )),
    }
}

/// `None`: not about limits.
pub async fn answer(db: &Db, who: &str, q: &ClusterRequest) -> Option<Result<ClusterReply, Fault>> {
    Some(match q {
        ClusterRequest::Limits { namespace } => Ok(list(db, namespace)),
        ClusterRequest::SetLimit { namespace, change } => set(db, who, namespace, change).await,
        _ => return None,
    })
}
fn list(db: &Db, namespace: &str) -> ClusterReply {
    let (v, now) = (db.view(), db.world.now());
    let all = v.rows::<LimitRow>("").into_iter();
    let near = all.filter(|l| covers(&l.namespace, namespace) || covers(namespace, &l.namespace));
    let show = |l: LimitRow| {
        let t = taken(&v, &l.namespace, now).all;
        let taken = Counted::ALL.iter().map(|k| (*k, get(&t, *k))).collect();
        LimitView { taken, namespace: l.namespace, most: l.most, by: l.by, since: l.since }
    };
    ClusterReply::Limits(near.map(show).collect())
}
async fn set(
    db: &Db,
    who: &str,
    namespace: &str,
    change: &BTreeMap<Counted, Option<u64>>,
) -> Result<ClusterReply, Fault> {
    if namespace != "/" && !namespace.strip_prefix('/').is_some_and(|n| n.split('/').all(|p| !p.is_empty())) {
        return Err(Fault::new("BadName", "write a namespace such as /shop"));
    }
    if change.is_empty() {
        return Err(Fault::new("BadRequest", "name at least one of cpu, memory, disk and copies"));
    }
    loop {
        let (v, mut tx) = (db.view(), db.tx(who));
        // Again here, so that a right that was just taken away is not used.
        let q = ClusterRequest::SetLimit { namespace: namespace.into(), change: change.clone() };
        crate::people::check(&v, who, &Request::Cluster(q))?;
        // A core of the release before would lead without looking at it.
        if v.format() < 2 {
            return Err(Fault::new("UpgradeNotFinished", "older cores do not know limits")
                .fix("kermanich upgrade finish"));
        }
        let old = v.row::<LimitRow>(namespace);
        let mut most = old.as_ref().map(|l| l.most.clone()).unwrap_or_default();
        for (k, n) in change {
            match n {
                Some(n) => drop(most.insert(*k, *n)),
                None => drop(most.remove(k)),
            }
        }
        let said = |m: &Amounts| Value::List(m.iter().map(|(k, n)| k.say(*n).as_str().into()).collect());
        let before = old.as_ref().map(|l| said(&l.most)).unwrap_or_default();
        let d = [("namespace", namespace.into()), ("before", before), ("now", said(&most))];
        tx.audit(None, "limit changed", Value::map(d));
        match (most.is_empty(), old) {
            (true, Some(old)) => tx.drop_row(old),
            (true, None) => {
                return Err(Fault::new("NotFound", format!("{namespace} has no limit")));
            }
            (false, old) => tx.put(LimitRow {
                rev: old.map_or(0, |l| l.rev),
                namespace: namespace.into(),
                most,
                by: who.into(),
                since: tx.now,
            }),
        }
        match db.commit(tx).await {
            Ok(_) => return Ok(list(db, namespace)),
            Err(crate::db::WriteError::Conflict(_)) => crate::world::sleep_ms(5).await,
            Err(e) => return Err(e.into()),
        }
    }
}
/// Keeps the number of copies that a scaler asks for within what can start. It only spares useless tries.
pub fn within(v: &View, o: &Object, copies: u32, now: u64) -> u32 {
    let (cpu, memory) = size(&o.spec);
    let have = v.row::<ScaleRow>(o.id.as_str()).map_or_else(|| service::number(v, o), |r| r.copies);
    if copies <= have {
        return copies;
    }
    let running = v.copies(&o.id).iter().filter(|c| takes(v, c, now).is_some()).count() as u64;
    let most = running.saturating_add(fit(v, &o.namespace, &one_copy(cpu, memory), now));
    copies.min(u32::try_from(most).unwrap_or(u32::MAX).max(have))
}
