//! Who serves which host, and who may attach a `Route` to the `Entry`: `spec4.md`, section 22.
//!
//! The plan and the list for the proxies ask here, so that they never come to different answers.
use crate::{
    builtin::set,
    db::{View, target_key},
    gate::{Declared, Verdict, gate},
    traffic::{digests, rules},
};
use kermanich_model::{Action, Id, Loss, Object, PlanLine, State, Value};
use kermanich_proto::engine::Effect;
use kermanich_proto::node::{EdgeHost, EdgeRule, HttpMode, is_host, is_path, lets_in};
use std::collections::{BTreeMap, BTreeSet};

/// The one of this installation.
pub fn entry(v: &View) -> Option<Object> {
    v.of_kind("Entry").into_iter().find(|e| e.state != State::Retiring)
}
fn texts(o: &Object, field: &str) -> Option<Vec<String>> {
    let l = o.spec.get(field).filter(|a| **a != Value::Null)?.as_list().unwrap_or_default();
    Some(l.iter().filter_map(|a| a.as_text().map(str::to_owned)).collect())
}
/// Namespaces that an `Entry` lets in, as its file says. `None`: all. An empty list is an answer, and lets nobody in.
pub fn allowed(entry: &Object) -> Option<Vec<String>> {
    texts(entry, "allow")
}
/// The list that counts for those who are there: the last one that a plan has applied, which has named who goes.
///
/// Older releases stored `allow` and never read it. Neither an upgrade nor a backup from then may cut anybody off.
pub fn in_force(entry: &Object) -> Option<Vec<String>> {
    allowed(entry)?;
    let l = entry.engine_state.get(ALLOW)?.as_list()?;
    Some(l.iter().filter_map(|a| a.as_text().map(str::to_owned)).collect())
}
const ALLOW: &str = "allow";
/// A plan with this `Entry` is applied. From now on its list counts.
pub fn put_in_force(entry: &mut Object) {
    let l = entry.spec.get(ALLOW).cloned().unwrap_or(Value::Null);
    if entry.kind == "Entry" && (l != Value::Null || entry.engine_state != Value::Null) {
        set(&mut entry.engine_state, ALLOW, l);
    }
}
/// The Routes that are served and that the list of this `Entry` takes out.
pub fn taken_out(v: &View, entry: &Object) -> Vec<Object> {
    let Some(l) = allowed(entry) else { return vec![] };
    let (_, out) = attach(placed(v), Some(entry), Some(l));
    attached(v).0.into_iter().map(|r| r.0).filter(|r| out.contains_key(&r.id)).collect()
}
/// Is that as much for one target as deletes that need a person? Then the list does as well.
pub fn too_many(v: &View, entry: &Object, now: u64) -> Option<String> {
    let mut by: BTreeMap<String, Vec<Object>> = BTreeMap::new();
    for r in taken_out(v, entry) {
        by.entry(target_key(&r)).or_default().push(r);
    }
    by.into_iter().find_map(|(target, out)| {
        let mut recent = v.delete_counts(&target, now);
        recent.deletes += out.len() as u64;
        let d = Declared {
            object: &entry.id,
            state: State::Retiring,
            step: "allow",
            effect: Effect::Delete,
            loss: &Loss::Nothing,
            plan: "allow",
            surprise: false,
            moves: false,
            machine: None,
            trial: None,
        };
        let Verdict::NeedsPerson(_) = gate(&d, &[], recent, now) else { return None };
        let names: Vec<String> =
            out.iter().take(10).map(|r| format!("{} in {}", r.label(), v.path(&r.namespace))).collect();
        let more = if out.len() > 10 { format!(" and {} more", out.len() - 10) } else { String::new() };
        Some(format!(
            "`allow` would take {} of {} objects of one target out: {}{more}",
            out.len(),
            recent.objects,
            names.join(", ")
        ))
    })
}
/// The line of a plan for a list that is stored and does not count yet.
pub fn begins(old: &Object, new: &Object) -> Option<PlanLine> {
    let l = allowed(new).filter(|l| new.kind == "Entry" && in_force(old).as_ref() != Some(l))?;
    let mut line = PlanLine::new(new.label(), Action::Change);
    line.path = ALLOW.into();
    line.after = Value::List(l.into_iter().map(Value::Text).collect());
    line.why = "stored by an older release, which did not read it. From now on it counts".into();
    Some(line)
}
/// What the list of the `Entry` would change, as long as it does not count.
pub fn not_yet(v: &View) -> Option<String> {
    let e = entry(v)?;
    let l = allowed(&e).filter(|l| in_force(&e).as_ref() != Some(l))?;
    let (_, out) = attach(placed(v), Some(&e), Some(l));
    let go: Vec<String> = attached(v)
        .0
        .iter()
        .filter(|(r, _)| out.contains_key(&r.id))
        .map(|(r, ns)| format!("{} in {ns}", r.label()))
        .collect();
    let more = if go.len() > 10 { format!(" and {} more", go.len() - 10) } else { String::new() };
    let who = match go.len() {
        0 => "It would take no Route out".into(),
        n => format!("It would take {n} out: {}{more}", go[..n.min(10)].join(", ")),
    };
    let w = v.work(&e.id);
    let next = match v.operations(&e.id).into_iter().find(|op| crate::leave::is_list(op, &w)) {
        Some(op) => format!("Somebody has to permit that: kermanich approve {}", op.id),
        None => format!("Apply {} to put it in force", e.label()),
    };
    Some(format!("`allow` is not in force yet. {who}. {next}"))
}
/// Other namespaces that may have paths below the hosts of this `Route`.
fn shared(route: &Object) -> Vec<String> {
    texts(route, "share").unwrap_or_default()
}
/// Small and large letters are the same for callers.
pub fn hosts(route: &Object) -> Vec<String> {
    texts(route, "hosts").unwrap_or_default().iter().map(|h| h.to_lowercase()).collect()
}
pub fn paths(route: &Object) -> Vec<String> {
    let rules = route.spec.get("rules").and_then(Value::as_list).unwrap_or_default();
    let of = |r: &Value| r.get("match.path").and_then(Value::as_text).unwrap_or("/").to_owned();
    let short = route.spec.get("to").map(|_| "/".to_owned());
    rules.iter().map(of).chain(short).collect()
}
fn http(route: &Object) -> &str {
    route.spec.get("http").and_then(Value::as_text).unwrap_or("redirect")
}
pub fn is_namespace(p: &str) -> bool {
    p == "/" || p.strip_prefix('/').is_some_and(|r| r.split('/').all(|s| !s.is_empty()))
}
/// What the proxies would refuse, or what no caller could reach: the field, and why.
pub fn wrong(route: &Object) -> Vec<(&'static str, String)> {
    let mut out = vec![];
    let mut seen = BTreeSet::new();
    for h in hosts(route) {
        if !is_host(&h) {
            out.push((
                "spec.hosts",
                format!("`{h}` is no host name, such as shop.example.com or *.example.com"),
            ));
        }
        if let Some(h) = seen.replace(h) {
            out.push(("spec.hosts", format!("has {h} twice")));
        }
    }
    if seen.is_empty() {
        out.push(("spec.hosts", "is empty".into()));
    }
    let mut seen = BTreeSet::new();
    for p in paths(route) {
        if !is_path(&p) || p.contains("//") {
            let why = "it has to begin with `/`, without `//`, `?` and `#`";
            out.push(("spec.rules", format!("`{p}` is no path: {why}")));
        }
        if let Some(p) = seen.replace(p) {
            out.push(("spec.rules", format!("has the path {p} twice")));
        }
    }
    out
}
/// `l`: the list that counts for this `Route`.
pub fn not_let_in(entry: &Object, l: &[String], namespace: &str) -> String {
    let who = if l.is_empty() { "nobody".into() } else { l.join(", ") };
    format!("{} does not let {namespace} in. Its `allow` has {who}", entry.label())
}

/// Who has a host: the namespace of the first `Route` that names it.
struct Claim {
    by: String,
    namespace: String,
    http: String,
    share: Vec<String>,
    /// Who serves which path.
    paths: BTreeMap<String, String>,
}
impl Claim {
    fn open_to(&self, namespace: &str) -> bool {
        self.namespace == namespace || lets_in(&self.share, namespace)
    }
}
#[derive(Default)]
pub struct Claims(BTreeMap<String, Claim>);
impl Claims {
    /// The first one has the host. Others of its namespace may open it to more.
    pub fn own<'a>(&mut self, r: &Object, namespace: &str, hosts: impl IntoIterator<Item = &'a String>) {
        for h in hosts {
            let c = self.0.entry(h.clone()).or_insert_with(|| Claim {
                by: format!("{} in {namespace}", r.label()),
                namespace: namespace.into(),
                http: http(r).into(),
                share: vec![],
                paths: BTreeMap::new(),
            });
            if c.namespace == namespace {
                c.share.extend(shared(r));
            }
        }
    }
    pub fn serve<'a>(
        &mut self,
        r: &Object,
        namespace: &str,
        h: &str,
        paths: impl IntoIterator<Item = &'a String>,
    ) {
        if let Some(c) = self.0.get_mut(h) {
            for p in paths {
                c.paths.entry(p.clone()).or_insert_with(|| format!("{} in {namespace}", r.label()));
            }
        }
    }
    /// Why this namespace cannot have the host.
    pub fn closed(&self, h: &str, namespace: &str) -> Option<String> {
        let c = self.0.get(h).filter(|c| !c.open_to(namespace))?;
        Some(format!("{h} belongs to {}, which does not `share` it with {namespace}", c.by))
    }
    /// A name takes callers away from the wildcard above it.
    pub fn below(&self, h: &str, namespace: &str) -> Option<String> {
        let above = |w: &str| w != h && w.strip_prefix('*').is_some_and(|end| h.ends_with(end));
        let (w, c) = self.0.iter().find(|(w, c)| above(w) && !c.open_to(namespace))?;
        Some(format!("{h} is below {w}, which belongs to {} and is not shared with {namespace}", c.by))
    }
    pub fn served(&self, h: &str, path: &str) -> Option<String> {
        Some(format!("{h}{path} is already served by {}", self.0.get(h)?.paths.get(path)?))
    }
    /// What plain HTTP does there, if that is not what this one says.
    pub fn other_http(&self, h: &str, r: &Object) -> Option<String> {
        let c = self.0.get(h).filter(|c| c.http != http(r))?;
        Some(format!("is `{}`, and `{}` for {h} in {}. A host has one answer", http(r), c.http, c.by))
    }
}

/// A route, and the path of its namespace.
pub type Placed = (Object, String);
fn placed(v: &View) -> Vec<Placed> {
    let all = v.of_kind("Route").into_iter().filter(|r| r.state != State::Retiring);
    all.map(|r| (v.path(&r.namespace), r)).map(|(n, r)| (r, n)).collect()
}
/// The routes that are served, the oldest first, and why the others are not.
pub fn attached(v: &View) -> (Vec<Placed>, BTreeMap<Id, String>) {
    let e = entry(v);
    attach(placed(v), e.as_ref(), e.as_ref().and_then(in_force))
}
/// `allow`: the list of the `Entry` that counts.
fn attach(
    mut all: Vec<Placed>,
    entry: Option<&Object>,
    allow: Option<Vec<String>>,
) -> (Vec<Placed>, BTreeMap<Id, String>) {
    all.sort_by(|(a, _), (b, _)| (a.created, &a.id).cmp(&(b.created, &b.id)));
    let mut out = BTreeMap::new();
    // Whoever is not served keeps nothing from others.
    all.retain(|(r, ns)| {
        let why = match (entry, &allow) {
            (Some(e), Some(l)) if !lets_in(l, ns) => Some(not_let_in(e, l, ns)),
            _ => wrong(r).first().map(|(path, why)| format!("`{}` {why}", path.trim_start_matches("spec."))),
        };
        why.map(|why| out.insert(r.id.clone(), why)).is_none()
    });
    let mut claims = Claims::default();
    for (r, ns) in &all {
        claims.own(r, ns, &hosts(r));
    }
    all.retain(|(r, ns)| {
        let (hosts, paths) = (hosts(r), paths(r));
        let taken = |h: &String| paths.iter().find_map(|p| claims.served(h, p));
        if let Some(why) = hosts.iter().find_map(|h| claims.closed(h, ns).or_else(|| taken(h))) {
            out.insert(r.id.clone(), format!("{why}. The older one has it"));
            return false;
        }
        for h in &hosts {
            claims.serve(r, ns, h, &paths);
        }
        true
    });
    (all, out)
}
/// Notes of a plan: who is served now, is still there afterwards, and does not serve any more. `target`: whose
/// objects the plan has, `wanted`: those that it wants.
pub fn cut_off(v: &View, target: &Id, wanted: &[(&str, &Object)]) -> Vec<String> {
    let concerned = |o: &Object| o.kind == "Route" || o.kind == "Entry";
    if !wanted.iter().any(|w| concerned(w.1)) && !v.of_target(target).iter().any(concerned) {
        return vec![];
    }
    let others = |o: &Object| o.origin.target.as_ref() != Some(target);
    let mut all: Vec<Placed> = placed(v).into_iter().filter(|r| others(&r.0)).collect();
    for (ns, o) in wanted.iter().filter(|w| w.1.kind == "Route") {
        let mut o = (*o).clone();
        match v.named(&o.namespace, &o.label()).filter(|x| x.state != State::Retiring) {
            Some(old) => (o.id, o.created) = (old.id, old.created),
            None => o.created = u64::MAX,
        }
        all.push((o, (*ns).to_owned()));
    }
    let (entry, allow) = afterwards(v, target, wanted.iter().map(|w| w.1));
    let (_, mut why) = attach(all, entry.as_ref(), allow);
    let now = attached(v).0.into_iter();
    now.filter_map(|(r, ns)| {
        let why = why.remove(&r.id)?;
        Some(format!("{} in {ns} stops serving {}: {why}", r.label(), hosts(&r).join(", ")))
    })
    .collect()
}
/// The `Entry` once a plan is applied, and its list that counts then. `wanted`: the objects of the plan.
pub fn afterwards<'a>(
    v: &View,
    target: &Id,
    mut wanted: impl Iterator<Item = &'a Object>,
) -> (Option<Object>, Option<Vec<String>>) {
    if let Some(e) = wanted.find(|o| o.kind == "Entry") {
        return (Some(e.clone()), allowed(e));
    }
    let e = entry(v).filter(|e| e.origin.target.as_ref() != Some(target));
    let allow = e.as_ref().and_then(in_force);
    (e, allow)
}

/// What the proxies serve. Routes with the same hosts are one entry, with the rules of all: an agent from before takes
/// a host only once. `only`: what this route has a part in.
pub fn edge_hosts(v: &View, only: Option<&Id>) -> Vec<EdgeHost> {
    let named = entry(v).as_ref().and_then(in_force).is_some();
    let mut ready: Vec<(Object, Vec<EdgeRule>)> = vec![];
    for (r, ns) in attached(v).0 {
        // A route whose service is not there yet joins as soon as it is.
        if let Ok(mut l) = rules(v, &r) {
            l.iter_mut().for_each(|x| x.namespace = named.then(|| ns.clone()));
            ready.push((r, l));
        }
    }
    let mut who: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, (r, _)) in ready.iter().enumerate() {
        hosts(r).into_iter().for_each(|h| who.entry(h).or_default().push(i));
    }
    let mut groups: Vec<(Vec<usize>, Vec<String>)> = vec![];
    for h in ready.iter().flat_map(|(r, _)| hosts(r)) {
        // The second route that names it finds nothing more.
        let Some(of) = who.remove(&h) else { continue };
        match groups.iter_mut().find(|g| g.0 == of) {
            Some(g) => g.1.push(h),
            None => groups.push((of, vec![h])),
        }
    }
    groups.retain(|g| only.is_none_or(|id| g.0.iter().any(|i| ready[*i].0.id == *id)));
    let one = |(of, hosts): (Vec<usize>, Vec<String>)| {
        let (mut certificates, mut rest) = (vec![], hosts.clone());
        for i in &of {
            for c in crate::builtin::certificate::of_route(v, &ready[*i].0, &rest) {
                rest.retain(|h| !c.hosts.contains(h));
                certificates.push(c);
            }
        }
        // Only for hosts that no route here has another certificate for.
        for i in &of {
            if let Some(c) = crate::builtin::own::of_route(v, &ready[*i].0, &rest) {
                rest.retain(|h| !c.hosts.contains(h));
                certificates.push(c);
            }
        }
        let ids: Vec<&str> = of.iter().map(|i| ready[*i].0.id.as_str()).collect();
        EdgeHost {
            route: ids.join(","),
            certificates,
            hosts,
            // The one who has the host says it.
            http: match http(&ready[of[0]].0) {
                "serve" => HttpMode::Serve,
                "off" => HttpMode::Off,
                _ => HttpMode::Redirect,
            },
            rules: of.iter().flat_map(|i| ready[*i].1.clone()).collect(),
        }
    };
    groups.into_iter().map(one).collect()
}
/// Hash of what the proxies have to serve for this route, or why they do not.
pub fn digest(v: &View, r: &Object) -> Result<String, String> {
    if let Some(why) = attached(v).1.remove(&r.id) {
        return Err(why);
    }
    rules(v, r)?;
    let hosts = edge_hosts(v, Some(&r.id));
    digests(&hosts).remove(r.id.as_str()).ok_or_else(|| "is not served yet".into())
}
