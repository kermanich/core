//! The certificate of a public name: ordered from an authority with ACME, proved by a record that is a part of the
//! `Domain` (class aws) or by an answer of our proxies on port 80, and delivered to the machines like a secret. The
//! private key is made by the courier and never comes here. The way it goes is in a row of its own, so that a kill at
//! any place costs one order at most.
//!
//! Prior art is listed in `spec13-certificates.md`. Numbers for the brakes come from there as well: they are below what
//! Let's Encrypt allows, and they are counted in the store, so that nothing begins at zero after a restart.
use crate::{
    builtin::{Context, call, done, refused, write, zone::Dns},
    courier::Courier,
    db::{Row, View},
    link::Nodes,
};
use kermanich_acme::{Client, Https, Key, Order, Port80, Probe, Progress, Refused, Way, Window, Wire, leaf};
use kermanich_model::{Id, Loss, Object, State, Value};
use kermanich_proto::{
    BoxFuture, Fault,
    engine::{Effect, Outcome, Perform, Step},
    node::{EdgeCertificate, EdgeProof, PROVES},
    secrets::{CERTIFICATE_CHAIN, CERTIFICATE_KEY, KeyUse, Reply, Request, VersionRef},
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;
/// The record is at all servers of the zone when its part is ready. This is for the ones in between.
pub const SETTLE: u64 = 30_000;
/// Certificates for one name within seven days, and new orders of the installation at one authority within an hour.
const FOR_A_NAME: usize = 3;
const IN_AN_HOUR: usize = 10;
/// Many routers do not let a caller inside reach the outer address. Then nobody answers us, and we go on.
const NOBODY: u64 = 2 * MINUTE;
/// A machine that cannot take the answer over does not hold up the others for ever.
const PATIENT: u64 = 10 * MINUTE;

/// Who gives certificates, and how they are reached.
#[derive(Clone)]
pub struct Authorities {
    pub wire: Arc<dyn Wire>,
    pub probe: Arc<dyn Probe>,
    pub dns: Dns,
    pub staging: String,
    pub live: String,
}
impl Default for Authorities {
    /// https://letsencrypt.org/docs/staging-environment/ and /docs/acme-protocol-updates/
    fn default() -> Authorities {
        Authorities {
            wire: Arc::new(Https::default()),
            probe: Arc::new(Port80),
            dns: Dns::default(),
            staging: "https://acme-staging-v02.api.letsencrypt.org/directory".into(),
            live: "https://acme-v02.api.letsencrypt.org/directory".into(),
        }
    }
}

/// Where a certificate comes from, with everything that a call needs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Source {
    /// Another one means another order. A word of ours, or the address of the authority.
    pub name: String,
    pub directory: String,
    /// Is asked first, so that a mistake costs nothing at the real one.
    pub rehearse: Option<String>,
    pub agreed: bool,
    /// PEM: the root of the authority's own web page.
    pub trust: Option<String>,
    pub proof: Proof,
}
/// How the authority sees that the name is ours.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Proof {
    /// By a record that is a part of the `Domain`: the class aws.
    Part,
    Port80,
    /// By a record that we write into a `Zone`.
    Zone,
}
fn from(o: &Object) -> Option<&str> {
    o.spec.get("certificate.from").and_then(Value::as_text)
}
/// The `Secret` with the certificate that a person brings.
pub fn secret(o: &Object) -> Option<&str> {
    o.spec.get("certificate.secret").and_then(Value::as_text).filter(|_| from(o) == Some("secret"))
}
/// The word in the file. `None`: it wants none from an authority.
pub fn authority(o: &Object) -> Option<&str> {
    from(o).filter(|f| *f == "acme")?;
    Some(o.spec.get("certificate.authority").and_then(Value::as_text).unwrap_or("letsencrypt-staging"))
}
/// `None`: it wants no certificate. The text says why there is no way to one.
pub fn source(v: &View, o: &Object, a: &Authorities) -> Option<Result<Source, String>> {
    let name = authority(o)?;
    let proof = match o.spec.get("certificate.zone") {
        _ if crate::builtin::aws::is_class(o) => Proof::Part,
        Some(_) => Proof::Zone,
        None => Proof::Port80,
    };
    let directory = match name {
        "letsencrypt" => &a.live,
        "letsencrypt-staging" => &a.staging,
        _ => return Some(of_object(v, o, name, proof)),
    };
    let agreed = o.spec.get("certificate.agreeToTerms").and_then(Value::as_bool) == Some(true);
    let directory = directory.clone();
    Some(Ok(Source { name: name.into(), directory, rehearse: None, agreed, trust: None, proof }))
}
fn of_object(v: &View, o: &Object, name: &str, proof: Proof) -> Result<Source, String> {
    let a = v.named(&o.namespace, name).filter(|a| a.kind == "Authority" && a.state != State::Retiring);
    let a = a.ok_or_else(|| format!("{name} does not exist here"))?;
    let text = |k: &str| a.spec.get(k).and_then(Value::as_text).map(str::to_owned);
    let directory = text("acme.directory").ok_or_else(|| format!("{name} has no address"))?;
    let trust = match text("acme.trust") {
        None => None,
        Some(c) => Some(root_in(v, &a, &c).ok_or_else(|| format!("{c} has no file `{ROOT_FILE}`"))?),
    };
    Ok(Source {
        name: directory.clone(),
        directory,
        rehearse: text("acme.rehearse"),
        agreed: a.spec.get("acme.agreeToTerms").and_then(Value::as_bool) == Some(true),
        trust,
        proof,
    })
}
pub const ROOT_FILE: &str = "root.pem";
fn root_in(v: &View, a: &Object, config: &str) -> Option<String> {
    let c = v.named(&a.namespace, config)?;
    let files = c.spec.get("files")?.as_map()?;
    files.get(ROOT_FILE)?.get("text")?.as_text().map(str::to_owned)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Open {
    pub version: u64,
    pub order: Order,
    /// At the authority that is only asked first.
    #[serde(default)]
    pub rehearsal: bool,
    #[serde(default)]
    pub since: u64,
    /// Not there yet: when we look again, how often we have looked, and what was seen.
    #[serde(default)]
    pub again: u64,
    #[serde(default)]
    pub tries: u32,
    #[serde(default)]
    pub why: String,
    /// Since when the record is in its `Zone`.
    #[serde(default)]
    pub written: Option<u64>,
}
/// A record in a `Zone`. Noted before it is written, so that none is forgotten.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Written {
    pub zone: Id,
    pub name: String,
    pub text: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Good {
    /// Of the key.
    pub version: u64,
    pub authority: String,
    pub chain: String,
    pub from: u64,
    pub until: u64,
    /// The key is not ours but in this version of a `Secret` that a person brought.
    #[serde(default)]
    pub brought: Option<VersionRef>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Failed {
    pub times: u32,
    pub at: u64,
    pub why: String,
    /// Another order than the one that failed begins at once.
    pub authority: String,
    /// The authority wants no other request before.
    #[serde(default)]
    pub not_before: u64,
}
/// What the authority says about the renewal.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Renewal {
    /// Of the certificate that it is about.
    pub version: u64,
    pub window: Option<Window>,
    /// Chosen once within the window, so that a new leader does not choose again.
    pub at: Option<u64>,
    /// When we ask again.
    pub again: u64,
    /// Counts the questions.
    pub asked: u64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CertificateRow {
    #[serde(skip)]
    pub rev: u64,
    pub domain: Id,
    pub namespace: Id,
    /// Highest version of the key that may exist.
    pub top: u64,
    /// Versions up to this one are deleted.
    pub forgotten: u64,
    pub open: Option<Open>,
    pub good: Option<Good>,
    pub failed: Option<Failed>,
    /// The authority for which the rehearsal has worked. Empty again after a failure.
    #[serde(default)]
    pub rehearsed: Option<String>,
    /// When the certificates of the last seven days came.
    #[serde(default)]
    pub issued: Vec<u64>,
    #[serde(default)]
    pub renewal: Option<Renewal>,
    /// What we have written, until it is taken away again.
    #[serde(default)]
    pub written: Vec<Written>,
    /// When that is tried again, and how often it has failed.
    #[serde(default)]
    pub sweep: (u64, u32),
}
impl Row for CertificateRow {
    const TABLE: &'static str = "certificates";
    fn key(&self) -> String {
        self.domain.to_string()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}
impl CertificateRow {
    fn new(o: &Object) -> CertificateRow {
        CertificateRow {
            rev: 0,
            domain: o.id.clone(),
            namespace: o.namespace.clone(),
            top: 0,
            forgotten: 0,
            open: None,
            good: None,
            failed: None,
            rehearsed: None,
            issued: vec![],
            renewal: None,
            written: vec![],
            sweep: (0, 0),
        }
    }
    /// Records that nobody needs any more.
    fn litter(&self) -> usize {
        let now = self.open.as_ref().map(|o| o.order.proof.as_str());
        self.written.iter().filter(|w| Some(w.text.as_str()) != now).count()
    }
    /// The key of a version. It lies at the courier like a secret of the `Domain`.
    pub fn what(&self, version: u64) -> VersionRef {
        VersionRef { namespace: self.namespace.clone(), secret: self.domain.clone(), version }
    }
}
/// The keys of the certificates that are served, with words for people.
pub fn keys(v: &View) -> Vec<(String, VersionRef)> {
    let of = |r: CertificateRow| {
        let g = r.good.as_ref()?;
        let what = match &g.brought {
            Some(b) => b.clone(),
            None if g.version > r.forgotten => r.what(g.version),
            None => return None,
        };
        let of = v.object(&r.domain).map_or_else(|| r.domain.to_string(), |o| o.label());
        Some((format!("{} the key of the certificate of {of}", v.path(&r.namespace)), what))
    };
    v.rows::<CertificateRow>("").into_iter().filter_map(of).collect()
}
pub fn row(v: &View, o: &Object) -> Option<CertificateRow> {
    v.row::<CertificateRow>(o.id.as_str())
}
/// The orders of the last hour at one authority, for the whole installation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OrdersRow {
    #[serde(skip)]
    pub rev: u64,
    pub directory: String,
    pub at: Vec<u64>,
}
impl Row for OrdersRow {
    const TABLE: &'static str = "orders";
    fn key(&self) -> String {
        self.directory.clone()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}
/// When the next order may be made there. `None`: now.
fn turn(v: &View, directory: &str, now: u64) -> Option<u64> {
    let mut at = v.row::<OrdersRow>(directory)?.at;
    at.retain(|t| now < t + HOUR);
    (at.len() >= IN_AN_HOUR).then(|| at[at.len() - IN_AN_HOUR] + HOUR)
}

/// Everything about the certificate that the next step depends on.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Need {
    pub source: Option<Result<Source, String>>,
    /// The version of a `Secret` that a person brought, if the file wants that.
    pub brought: Option<Result<VersionRef, String>>,
    pub row: Option<CertificateRow>,
    /// When the next order may be made at the authority, and at the one for the rehearsal.
    turns: (Option<u64>, Option<u64>),
    /// Machines at the edge that do not answer for the open order yet.
    behind: Vec<String>,
}
pub fn look(c: &Context, v: &View, o: &Object, now: u64) -> Need {
    let source = source(v, o, &c.authorities);
    let row = row(v, o);
    let turns = match &source {
        Some(Ok(s)) => (turn(v, &s.directory, now), s.rehearse.as_ref().and_then(|r| turn(v, r, now))),
        _ => (None, None),
    };
    let token = row.as_ref().and_then(|r| r.open.as_ref()?.order.token.clone());
    let behind = token.map(|t| behind(v, &c.nodes, &t)).unwrap_or_default();
    Need { source, brought: brought(v, o), row, turns, behind }
}
/// The newest version of what a person brings.
fn brought(v: &View, o: &Object) -> Option<Result<VersionRef, String>> {
    let label = secret(o)?;
    let Some(s) = v.named(&o.namespace, label).filter(|s| s.state != State::Retiring) else {
        return Some(Err(format!("{label} does not exist here")));
    };
    let version = crate::courier::version(&s);
    let none = || format!("{label} has no value yet: kermanich secret set");
    Some((version > 0).then(|| super::secret::what(&s, version)).ok_or_else(none))
}
/// How a version is called where the name of an authority stands.
fn called(w: &VersionRef) -> String {
    format!("{}/{}", w.secret, w.version)
}
/// The next step for a certificate that a person brings.
fn take(n: &Need, now: u64, brought: &Result<VersionRef, String>) -> Result<Step, (u64, String)> {
    let what = brought.as_ref().map_err(|why| (now + 30_000, why.clone()))?;
    let row = n.row.as_ref();
    if row.and_then(|r| r.good.as_ref()).is_some_and(|g| g.brought.as_ref() == Some(what)) {
        return Err((now + 5 * MINUTE, String::new()));
    }
    // The same version does not get better. A new one is looked at at once.
    if let Some(f) = row.and_then(|r| r.failed.as_ref()).filter(|f| f.authority == called(what)) {
        return Err((now + 5 * MINUTE, f.why.clone()));
    }
    Ok(call(&format!("take-{}", what.version), Effect::Change, Loss::Nothing, Value::Null))
}
/// Machines that callers may reach and that have not said yet that they give this answer. One that does not speak to
/// us does not count: its address has gone to another one, or nobody reaches it.
fn behind(v: &View, nodes: &Nodes, token: &str) -> Vec<String> {
    let all = crate::nodes::machines(v).into_iter();
    let edge = all.filter(|m| crate::traffic::may_have_keys(v, m) && m.dead.is_none());
    let mut out = vec![];
    for m in edge {
        match nodes.proves(&m.node, token) {
            Some(false) if !crate::nodes::knows(v, &m.node, PROVES) => {
                out.push(format!("{} (its agent is older than this)", m.name));
            }
            Some(false) => out.push(m.name),
            Some(true) | None => {}
        }
    }
    out
}

/// So that not all names of an installation are renewed in the same minute: the same share for the same certificate,
/// from 0 to 1.
fn share(domain: &Id, version: u64) -> f64 {
    let h = Value::text(format!("{domain}/{version}")).digest();
    u32::from_str_radix(&h[..8], 16).unwrap_or(0) as f64 / f64::from(u32::MAX)
}
/// The moment that the authority wants, if it can say so. Otherwise when a third of the life is left, earlier by up to a
/// tenth. When a fifth is left, whatever the authority says.
pub fn renew_at(r: &CertificateRow, g: &Good) -> u64 {
    let life = g.until.saturating_sub(g.from);
    let said = r.renewal.as_ref().filter(|x| x.version == g.version).and_then(|x| x.at);
    let ours = g.until - life / 3 - (life as f64 / 10.0 * share(&r.domain, g.version)) as u64;
    said.unwrap_or(ours).min(g.until - life / 5)
}
/// 5 minutes, then twice as long each time, up to 12 hours. Let's Encrypt refuses a name after five failed
/// checks in an hour (https://letsencrypt.org/docs/rate-limits/), and this makes four.
fn again_at(f: &Failed) -> u64 {
    (f.at + ((5 * MINUTE) << f.times.saturating_sub(1).min(8)).min(12 * HOUR)).max(f.not_before)
}
/// Whether the authority for trying comes first.
fn rehearses(s: &Source, r: &CertificateRow) -> bool {
    let fresh = r.good.as_ref().is_none_or(|g| g.authority != s.name) || r.failed.is_some();
    s.rehearse.is_some() && fresh && r.rehearsed.as_ref() != Some(&s.directory)
}
/// The next step for the certificate, or when to look again and what it waits for.
/// `shown_at`: since when a record is in force.
pub fn next(o: &Object, n: &Need, now: u64, shown_at: Option<u64>) -> Result<Step, (u64, String)> {
    let nothing = |at: u64| Err((at, String::new()));
    if let Some(b) = &n.brought {
        return take(n, now, b);
    }
    let source = match &n.source {
        None => return nothing(now + DAY),
        Some(Err(why)) => return Err((now + 5 * MINUTE, why.clone())),
        Some(Ok(s)) => s,
    };
    let change = |s: String| Ok(call(&s, Effect::Change, Loss::Nothing, Value::Null));
    let none = CertificateRow::new(o);
    let r = n.row.as_ref().unwrap_or(&none);
    if r.litter() > 0 && now >= r.sweep.0 {
        return change(format!("sweep-{}", r.sweep.1 + 1));
    }
    if let Some(open) = &r.open {
        if now < open.again {
            return Err((open.again, open.why.clone()));
        }
        if open.order.token.is_some() {
            return match n.behind.is_empty() || now >= open.since + PATIENT {
                true => change(format!("prove-{}", open.version)),
                false => Err((now + 5_000, format!("waits for the proxy of {}", n.behind.join(", ")))),
            };
        }
        if source.proof == Proof::Zone {
            let step = if open.written.is_some() { "prove" } else { "write" };
            return change(format!("{step}-{}", open.version));
        }
        return match shown_at {
            Some(t) if now >= t + SETTLE => change(format!("prove-{}", open.version)),
            Some(t) => nothing(t + SETTLE),
            None => nothing(now + SETTLE),
        };
    }
    let good = r.good.as_ref().filter(|g| g.authority == source.name);
    // Keys that nobody uses any more. Machines get the new one within minutes.
    if let Some(g) = good.filter(|g| r.forgotten + 1 < g.version && now > g.from + DAY) {
        return change(format!("tidy-{}", g.version - 1));
    }
    if let Some(f) = r.failed.as_ref().filter(|f| f.authority == source.name && now < again_at(f)) {
        return Err((again_at(f), f.why.clone()));
    }
    if let Some(g) = good {
        let asked = r.renewal.as_ref().filter(|x| x.version == g.version);
        if asked.is_none_or(|x| now >= x.again) && now < renew_at(r, g) {
            return change(format!("window-{}-{}", g.version, asked.map_or(0, |x| x.asked) + 1));
        }
        if now < renew_at(r, g) {
            return nothing(renew_at(r, g).min(asked.map_or(u64::MAX, |x| x.again)));
        }
    }
    let recent: Vec<u64> = r.issued.iter().copied().filter(|t| now < t + 7 * DAY).collect();
    if recent.len() >= FOR_A_NAME {
        let at = recent[recent.len() - FOR_A_NAME] + 7 * DAY;
        let why =
            format!("got {} certificates within seven days, which is the most that we ask for", recent.len());
        return Err((at, why));
    }
    if let Some(at) = if rehearses(source, r) { n.turns.1 } else { n.turns.0 } {
        let why = format!("this installation has made {IN_AN_HOUR} orders within an hour, which is the most");
        return Err((at, why));
    }
    change(format!("order-{}", r.top + 1))
}
/// Nothing to do now. Without a certificate nobody can use the name, so it is not ready.
pub fn rest(o: &Object, row: Option<&CertificateRow>, now: u64, (at, why): (u64, String)) -> Step {
    let seconds = at.saturating_sub(now) / 1000;
    if from(o).is_some() && row.is_none_or(|r| r.good.is_none()) {
        let why = format!("has no certificate yet. {why}");
        return super::wait(seconds.clamp(1, 600), why.trim_end());
    }
    Step::Settled { recheck_seconds: seconds.clamp(1, 300) as u32 }
}
/// What is wrong with the part `certificate` of a `Domain`. `find` gives the objects of its namespace as they will be.
pub fn check(o: &Object, find: &dyn Fn(&str) -> Option<Object>) -> Vec<(String, String)> {
    let mut bad: Vec<(String, String)> = vec![];
    let mut say = |at: &str, text: String| bad.push((format!("spec.certificate{at}"), text));
    if o.spec.get("certificate").is_none() {
        return bad;
    }
    let Some(name) = authority(o) else {
        for k in ["authority", "agreeToTerms"] {
            // The first one has a default, so it is there in any case.
            let set = o
                .spec
                .get("certificate")
                .and_then(|c| c.get(k))
                .is_some_and(|x| *x != Value::Bool(false) && x.as_text() != Some("letsencrypt-staging"));
            if set {
                say(&format!(".{k}"), "is only for `from: acme`".into());
            }
        }
        let Some(label) = secret(o) else {
            say(".secret", "is missing: `from: secret` needs one".into());
            return bad;
        };
        // That it is missing is said for all names alike.
        let Some(s) = find(label) else { return bad };
        let keys = s.spec.get("source.import.keys").and_then(Value::as_list).unwrap_or_default();
        let mut keys: Vec<&str> = keys.iter().filter_map(Value::as_text).collect();
        keys.sort_unstable();
        if keys != [CERTIFICATE_CHAIN, CERTIFICATE_KEY] {
            let want = format!("source: {{import: {{keys: [{CERTIFICATE_CHAIN}, {CERTIFICATE_KEY}]}}}}");
            say(".secret", format!("{label} has to have `{want}` and no other key"));
        }
        if !crate::refs::access(&s.spec).any(|a| a.0 == o.label()) {
            say(".secret", format!("{label} does not allow it: add `access: [{{to: {}}}]` there", o.label()));
        }
        return bad;
    };
    if o.spec.get("certificate.secret").is_some() {
        say(".secret", "is only for `from: secret`".into());
    }
    let agreed = o.spec.get("certificate.agreeToTerms").and_then(Value::as_bool) == Some(true);
    let aws = crate::builtin::aws::is_class(o);
    let host = o.spec.get("dnsName").and_then(Value::as_text).unwrap_or_default();
    let zone = o.spec.get("certificate.zone").is_some();
    if !aws && !zone && host.starts_with("*.") {
        say("", "cannot be had for a wildcard through port 80. Name a `zone`".into());
    }
    if aws && zone {
        say(".zone", "is not for the class aws, which writes the record itself".into());
    }
    match name {
        "letsencrypt" | "letsencrypt-staging" if aws => {
            if !agreed {
                say(".agreeToTerms", format!("has to be true: {name} asks you to accept its terms"));
            }
        }
        _ if !name.starts_with("Authority/") => {
            let words = if aws { ", letsencrypt or letsencrypt-staging" } else { "" };
            say(
                ".authority",
                format!("has to be an Authority of this namespace, such as Authority/letsencrypt{words}"),
            );
        }
        _ if agreed => say(".agreeToTerms", format!("stands in {name}")),
        _ => {}
    }
    bad
}
/// The same for an `Authority`.
pub fn check_authority(o: &Object, find: &dyn Fn(&str) -> Option<Object>) -> Vec<(String, String)> {
    let mut bad: Vec<(String, String)> = vec![];
    let mut say = |at: &str, text: String| bad.push((format!("spec.acme.{at}"), text));
    let text = |k: &str| o.spec.get("acme").and_then(|a| a.get(k)).and_then(Value::as_text);
    for k in ["directory", "rehearse"] {
        if text(k).is_some_and(|t| !kermanich_acme::is_address(t)) {
            say(k, "is no address such as https://acme-v02.api.letsencrypt.org/directory".into());
        }
    }
    if text("directory").is_some() && text("directory") == text("rehearse") {
        say("rehearse", "is the same service. Name its service for tests, or leave it out".into());
    }
    if o.spec.get("acme.agreeToTerms").and_then(Value::as_bool) != Some(true) {
        say("agreeToTerms", "has to be true: read the terms of this service and accept them".into());
    }
    if let Some(c) = text("trust") {
        let file =
            |c: &Object| c.spec.get("files")?.as_map()?.get(ROOT_FILE)?.get("text")?.as_text().map(str::len);
        match find(c) {
            None => {}
            Some(c) if file(&c).is_none() => {
                say("trust", format!("{} has no file `{ROOT_FILE}` with a text", c.label()));
            }
            Some(_) => {}
        }
    }
    bad
}
/// What a person sees.
pub fn status(n: &Need, now: u64) -> Value {
    // Both have a row, and so the same lines. A certificate that a person brings is only not renewed.
    let source = match (&n.source, &n.brought) {
        (Some(s), _) => s.as_ref().map(|s| s.name.clone()),
        (None, Some(b)) => b.as_ref().map(|w| format!("brought by a person, version {}", w.version)),
        (None, None) => return Value::Null,
    };
    let day = |ms: u64| Value::text(&super::cron::rfc3339(ms)[..10]);
    let row = n.row.as_ref();
    let good = row.and_then(|r| r.good.as_ref());
    let state = match good {
        Some(g) if now >= g.until => "Expired",
        Some(_) => "Issued",
        None => "Pending",
    };
    let mut s = vec![("state", Value::text(state))];
    match source {
        Ok(x) => s.push(("authority", x.as_str().into())),
        Err(why) => s.push(("problem", why.as_str().into())),
    }
    if let Some((r, g)) = row.zip(good) {
        s.push(("until", day(g.until)));
        if g.brought.is_none() {
            s.push(("renews", day(renew_at(r, g))));
        }
        if g.authority == "letsencrypt-staging" {
            s.push(("warning", "browsers do not trust the staging authority".into()));
        }
    }
    if let Some(o) = row.and_then(|r| r.open.as_ref()) {
        if o.rehearsal {
            s.push(("step", "tries it at the authority for tests first".into()));
        }
        if let Some(t) = &o.order.terms {
            s.push(("terms", t.as_str().into()));
        }
    }
    if let Some(f) = row.and_then(|r| r.failed.as_ref()) {
        s.push(("problem", Value::text(f.why.as_str())));
        if n.brought.is_none() {
            s.push(("tries", i64::from(f.times).into()));
            s.push(("again", Value::text(super::cron::rfc3339(again_at(f)))));
        }
    }
    Value::map(s)
}
/// So long after a renewal was due it is worth an alert: a day, and less for a certificate that lives for a few days.
pub fn grace(life: u64) -> u64 {
    DAY.min(life / 18)
}
/// For a certificate that should have been renewed. The day and not the time that is left, because an alert keeps its
/// words.
pub fn ends(until: u64, now: u64) -> String {
    match until <= now {
        true => "is over. Browsers warn everybody who comes".to_owned(),
        false => format!("ends at {} and is not renewed", super::cron::rfc3339(until)),
    }
}
/// Names whose certificate is not renewed in time, for the alerts: name of the finding, object, what it says, and
/// whether it is urgent.
pub fn late(v: &View, now: u64) -> Vec<(Object, String, bool)> {
    let mut out = vec![];
    for r in v.rows::<CertificateRow>("") {
        let Some(o) = v.object(&r.domain).filter(|o| o.state != State::Retiring) else { continue };
        let Some(g) = r.good.as_ref().filter(|_| from(&o).is_some()) else { continue };
        let (life, left) = (g.until.saturating_sub(g.from), g.until.saturating_sub(now));
        // Nobody renews what a person brought, so that person has a month, also with one that is good for years.
        let (told, urgent) = match g.brought {
            None => (now >= renew_at(&r, g) + grace(life), life / 10),
            Some(_) => (left < life.min(30 * DAY), life.min(7 * DAY)),
        };
        if !told {
            continue;
        }
        let mut text = ends(g.until, now);
        if g.brought.is_some() {
            text += ". A person has to bring a new one";
        } else if let Some(f) = &r.failed {
            text += &format!(
                ". {} tries have failed, the next one is at {}",
                f.times,
                super::cron::rfc3339(again_at(f))
            );
        }
        out.push((o, text, left < urgent));
    }
    out
}

/// Our account at an authority. One for the whole installation, so its name follows from the address.
struct Account<'a> {
    courier: &'a dyn Courier,
    what: VersionRef,
}
impl Account<'_> {
    fn new<'a>(courier: &'a dyn Courier, directory: &str) -> Account<'a> {
        use sha2::{Digest, Sha256};
        let h = Sha256::digest(directory);
        let n = u128::from_be_bytes(h[..16].try_into().expect("sixteen bytes"));
        let own = Id::from_parts(0, 0);
        Account { courier, what: VersionRef { namespace: own, secret: Id::from_parts(1, n), version: 1 } }
    }
}
fn strange() -> Fault {
    Fault::new("Bug", "the courier gave a strange answer")
}
async fn public(c: &dyn Courier, what: &VersionRef, purpose: KeyUse) -> Result<Vec<u8>, Fault> {
    match c.ask(Request::KeyPair { what: what.clone(), purpose }).await? {
        Reply::Public(p) => Ok(p),
        _ => Err(strange()),
    }
}
impl Key for Account<'_> {
    fn public(&self) -> BoxFuture<'_, Result<Vec<u8>, Fault>> {
        Box::pin(public(self.courier, &self.what, KeyUse::Account))
    }
    fn sign(&self, text: Vec<u8>) -> BoxFuture<'_, Result<Vec<u8>, Fault>> {
        Box::pin(async {
            match self.courier.ask(Request::SignAs { what: self.what.clone(), text }).await? {
                Reply::Signature(s) => Ok(s),
                _ => Err(strange()),
            }
        })
    }
}

async fn change(c: &Context, o: &Object, f: impl Fn(&mut CertificateRow) + Send + Sync) -> Outcome {
    write(c, |v, tx| {
        let mut r = row(v, o).unwrap_or_else(|| CertificateRow::new(o));
        f(&mut r);
        tx.put(r);
        Ok(())
    })
    .await
}
/// This order gives nothing. The next try is another one, later, and first at the authority for tests.
async fn failed(c: &Context, o: &Object, source: &Source, no: Refused) -> Outcome {
    let at = c.db.world.now();
    // Whatever it says, we ask once a week.
    let not_before = no.after.map_or(0, |s| at + s.saturating_mul(1000).min(7 * DAY));
    change(c, o, |r| {
        let times = r.failed.as_ref().filter(|f| f.authority == source.name).map_or(0, |f| f.times) + 1;
        (r.open, r.rehearsed) = (None, None);
        let (why, authority) = (no.fault.text.clone(), source.name.clone());
        r.failed = Some(Failed { times, at, why, authority, not_before });
    })
    .await
}
/// The order stays, and we look again after so long. That is noted in the row and not left to the driver, because a name
/// whose old certificate still works is not out of order meanwhile.
async fn later(c: &Context, o: &Object, ms: u64, why: String) -> Outcome {
    let now = c.db.world.now();
    change(c, o, |r| {
        if let Some(x) = &mut r.open {
            (x.again, x.why) = (now + ms, why.clone());
            x.tries += 1;
        }
    })
    .await
}
/// 10 seconds, then twice as long each time, up to an hour.
fn patience(tries: u32) -> u64 {
    (10_000 << tries.min(9)).min(HOUR)
}
/// Takes one of the few orders of this hour, before the authority hears of it. `false`: there is none left.
async fn take_turn(c: &Context, directory: &str) -> Result<bool, Outcome> {
    // The programs that can still come back do not know this row. The limit for each name stands in its own.
    if !crate::words::table(&c.db.view(), OrdersRow::TABLE) {
        return Ok(true);
    }
    let now = c.db.world.now();
    let mut free = false;
    let o = write(c, |v, tx| {
        free = turn(v, directory, now).is_none();
        if free {
            let none = OrdersRow { rev: 0, directory: directory.into(), at: vec![] };
            let mut r = v.row::<OrdersRow>(directory).unwrap_or(none);
            r.at.retain(|t| now < t + HOUR);
            r.at.push(now);
            tx.put(r);
        }
        Ok(())
    })
    .await;
    if matches!(o, Outcome::Done { .. }) { Ok(free) } else { Err(o) }
}
/// Asks the name itself before the authority does. `Err`: how long to wait, and why. A wrong answer costs nothing here.
async fn seen_from_outside(
    c: &Context,
    name: &str,
    open: &Open,
    proof: &EdgeProof,
) -> Result<(), (u64, String)> {
    let all = c.authorities.probe.ask(name, &proof.path()).await;
    let since = c.db.world.now().saturating_sub(open.since);
    if all.is_empty() {
        return Err((MINUTE, format!("{name} has no address in the DNS that everybody asks")));
    }
    let wrong = all.iter().find(|a| a.1.as_ref().is_ok_and(|t| t.trim_end() != proof.text));
    if let Some((at, _)) = wrong {
        let text = format!(
            "somebody else answers on port 80 of {name} at {at}. It has to lead to this installation"
        );
        return Err((MINUTE, text));
    }
    match all.iter().find(|a| a.1.is_err()) {
        Some((at, Err(why))) if since < NOBODY => {
            Err((15_000, format!("port 80 of {name} at {at} does not answer from here yet: {why}")))
        }
        _ => Ok(()),
    }
}
pub async fn act(c: &Context, p: &Perform, name: &str) -> Outcome {
    let o = &p.subject.object;
    let (what, rest) = p.call.step.split_once('-').unwrap_or((&p.call.step, "0"));
    let n: u64 = rest.split('-').next().and_then(|n| n.parse().ok()).unwrap_or(0);
    let v = c.db.view();
    let old = row(&v, o).unwrap_or_else(|| CertificateRow::new(o));
    if matches!(what, "tidy" | "forget") {
        let all: Vec<VersionRef> = (old.forgotten + 1..=n).map(|n| old.what(n)).collect();
        if !all.is_empty()
            && let Err(fault) = c.courier.ask(Request::Forget { what: all, permit: p.token.clone() }).await
        {
            return Outcome::Refused { fault, permanent: false };
        }
        if what == "tidy" {
            return change(c, o, |r| r.forgotten = r.forgotten.max(n)).await;
        }
        return write(c, |v, tx| {
            row(v, o).into_iter().for_each(|r| tx.drop_row(r));
            Ok(())
        })
        .await;
    }
    if what == "sweep" {
        return sweep(c, &v, o, &old).await;
    }
    if what == "take" {
        let Some(Ok(w)) = brought(&v, o).filter(|b| b.as_ref().is_ok_and(|w| w.version == n)) else {
            return done();
        };
        let q = Request::CheckPage { what: w.clone(), object: o.id.clone(), name: name.into() };
        let r = match c.courier.ask(q).await {
            Ok(Reply::Page(chain)) => match leaf(&chain) {
                Some(l) if l.until > c.db.world.now() => Ok((chain, l)),
                Some(_) => Err("the certificate is over".to_owned()),
                None => Err("the certificate cannot be read".to_owned()),
            },
            Ok(_) => return Outcome::Refused { fault: strange(), permanent: false },
            Err(f) if f.code == "BadCertificate" => Err(f.text),
            Err(fault) => return Outcome::Refused { fault, permanent: false },
        };
        let at = c.db.world.now();
        return change(c, o, |r2| {
            let authority = called(&w);
            r2.open = None;
            match &r {
                Ok((chain, l)) => {
                    let (chain, brought) = (chain.clone(), Some(w.clone()));
                    r2.good =
                        Some(Good { version: n, authority, chain, from: l.from, until: l.until, brought });
                    (r2.failed, r2.renewal) = (None, None);
                }
                // The one before stays in use.
                Err(why) => {
                    r2.failed = Some(Failed { times: 1, at, why: why.clone(), authority, not_before: 0 });
                }
            }
        })
        .await;
    }
    // Without one the next look says why.
    let Some(Ok(source)) = source(&v, o, &c.authorities) else { return done() };
    let own = source.trust.as_ref().and_then(|t| c.authorities.wire.trusting(t));
    let wire = own.as_deref().unwrap_or(&*c.authorities.wire);
    let at = |rehearsal: bool| match &source.rehearse {
        Some(r) if rehearsal => r.as_str(),
        _ => source.directory.as_str(),
    };
    let account = |directory: &str| Account::new(&*c.courier, directory);
    let good = old.good.as_ref().filter(|g| g.authority == source.name);
    match what {
        "window" => {
            let Some(g) = good.filter(|g| g.version == n) else { return done() };
            let (directory, account) = (at(false), account(at(false)));
            let client = Client { wire, key: &account, directory, agreed: source.agreed };
            let said = client.window(&g.chain).await;
            let now = c.db.world.now();
            let before = old.renewal.clone().filter(|x| x.version == n);
            let asked = before.as_ref().map_or(0, |x| x.asked) + 1;
            let new = match said {
                Ok(Some(w)) => {
                    let kept = before.and_then(|x| x.at).filter(|t| (w.from..=w.until).contains(t));
                    let at = kept.unwrap_or_else(|| w.from + c.db.world.below(w.until - w.from + 1));
                    let again = now + w.after.clamp(HOUR, DAY);
                    Renewal { version: n, window: Some(w), at: Some(at), again, asked }
                }
                // It does not know this. We go by the life of the certificate.
                Ok(None) => Renewal { version: n, window: None, at: None, again: now + 7 * DAY, asked },
                Err(no) => {
                    let wait = no.after.unwrap_or(0).saturating_mul(1000).clamp(6 * HOUR, 7 * DAY);
                    let (window, at) = before.map_or((None, None), |x| (x.window, x.at));
                    Renewal { version: n, window, at, again: now + wait, asked }
                }
            };
            change(c, o, |r| r.renewal = Some(new.clone())).await
        }
        "order" => {
            if old.open.is_some() || old.top >= n {
                return done(); // This step has worked before a kill.
            }
            let rehearsal = rehearses(&source, &old);
            match take_turn(c, at(rehearsal)).await {
                Ok(true) => {}
                Ok(false) => return done(),
                Err(o) => return o,
            }
            let r = async {
                public(&*c.courier, &old.what(n), KeyUse::Certificate).await?;
                let (directory, account) = (at(rehearsal), account(at(rehearsal)));
                let client = Client { wire, key: &account, directory, agreed: source.agreed };
                let way = if source.proof == Proof::Port80 { Way::Port80 } else { Way::Record };
                client.order(name, way, good.filter(|_| !rehearsal).map(|g| g.chain.as_str())).await
            };
            let since = c.db.world.now();
            match r.await {
                Ok(order) => {
                    change(c, o, |r| {
                        r.top = n;
                        let (order, why) = (order.clone(), String::new());
                        r.open = Some(Open {
                            version: n,
                            order,
                            rehearsal,
                            since,
                            again: 0,
                            tries: 0,
                            why,
                            written: None,
                        });
                    })
                    .await
                }
                Err(no) => failed(c, o, &source, no).await,
            }
        }
        "write" => {
            let Some(open) = old.open.clone().filter(|x| x.version == n) else { return done() };
            let now = c.db.world.now();
            match write_proof(c, &v, o, name, &open).await {
                Ok(()) => {
                    change(c, o, |r| {
                        if let Some(x) = &mut r.open {
                            (x.written, x.again, x.tries, x.why) = (Some(now), 0, 0, String::new());
                        }
                    })
                    .await
                }
                Err(f) if now.saturating_sub(open.since) > HOUR => failed(c, o, &source, f.into()).await,
                Err(f) => later(c, o, patience(open.tries), f.text).await,
            }
        }
        "prove" => {
            let Some(open) = old.open.clone().filter(|x| x.version == n) else { return done() };
            let now = c.db.world.now();
            if let Some(since) = open.written {
                let at = old.written.iter().find(|w| w.text == open.order.proof);
                let zone = at.and_then(|w| Some((w, super::zone::by_id(&v, &w.zone)?)));
                let Some((w, zone)) = zone else {
                    return failed(c, o, &source, Fault::new("Zone", "the Zone has gone").into()).await;
                };
                let zone = super::zone::dns_name(&zone);
                if let Err(why) = c.authorities.dns.everywhere(&zone, &w.name, &w.text).await {
                    // Its own servers copy it from each other, and that has an end.
                    if now.saturating_sub(since) > PATIENT {
                        return failed(c, o, &source, Fault::new("Zone", why).into()).await;
                    }
                    return later(c, o, 10_000, why).await;
                }
            }
            let over = now.saturating_sub(open.since) > DAY;
            if let Some(token) = open.order.token.clone() {
                let proof = EdgeProof { host: name.into(), token, text: open.order.proof.clone() };
                if let Err((ms, why)) = seen_from_outside(c, name, &open, &proof).await {
                    if now.saturating_sub(open.since) > HOUR {
                        return failed(c, o, &source, Fault::new("NotReachable", why).into()).await;
                    }
                    return later(c, o, ms, why).await;
                }
            }
            let r = async {
                let q = Request::SigningRequest { what: old.what(n), name: name.into() };
                let Reply::SigningRequest(csr) = c.courier.ask(q).await? else {
                    return Err(strange().into());
                };
                let point = public(&*c.courier, &old.what(n), KeyUse::Certificate).await?;
                let (directory, account) = (at(open.rehearsal), account(at(open.rehearsal)));
                let client = Client { wire, key: &account, directory, agreed: source.agreed };
                Ok::<_, Refused>((client.advance(&open.order, &csr).await?, point))
            };
            let (chain, l) = match r.await {
                // The order stays, so nothing is lost by trying it again.
                Err(no) if over => return failed(c, o, &source, no).await,
                Err(no) => {
                    let ms = no.after.map_or(0, |s| s.saturating_mul(1000).min(DAY));
                    return later(c, o, patience(open.tries).max(ms), no.fault.text).await;
                }
                Ok((Progress::Working(why), _)) if over => {
                    return failed(c, o, &source, Fault::new("Authority", why).into()).await;
                }
                Ok((Progress::Working(why), _)) => return later(c, o, patience(open.tries), why).await,
                Ok((Progress::Failed(why), _)) => {
                    return failed(c, o, &source, Fault::new("Authority", why).into()).await;
                }
                Ok((Progress::Issued(chain), point)) => match leaf(&chain) {
                    Some(l) if l.key == point && l.until > c.db.world.now() => (chain, l),
                    _ => {
                        let no = Fault::new("Authority", "the certificate does not belong to our key");
                        return failed(c, o, &source, no.into()).await;
                    }
                },
            };
            let now = c.db.world.now();
            change(c, o, |r| {
                r.open = None;
                if open.rehearsal {
                    r.rehearsed = Some(source.directory.clone());
                    return;
                }
                let (chain, authority) = (chain.clone(), source.name.clone());
                r.good =
                    Some(Good { version: n, authority, chain, from: l.from, until: l.until, brought: None });
                (r.failed, r.renewal) = (None, None);
                r.issued.retain(|t| now < t + 7 * DAY);
                r.issued.push(now);
            })
            .await
        }
        s => refused("Bug", format!("unknown step {s}")),
    }
}
/// Writes the proof into the `Zone` that the file names. It can be repeated.
async fn write_proof(c: &Context, v: &View, o: &Object, name: &str, open: &Open) -> Result<(), Fault> {
    let bad = |t: String| Fault::new("Zone", t);
    let label = o.spec.get("certificate.zone").and_then(Value::as_text).unwrap_or_default();
    let zone = v.named(&o.namespace, label).filter(|z| z.state != State::Retiring);
    let zone = zone.ok_or_else(|| bad(format!("{label} does not exist here")))?;
    let own = format!("_acme-challenge.{}", name.trim_start_matches("*."));
    let at = c.authorities.dns.end_of(&own).await?;
    if !super::zone::has(&zone, &at) {
        let leads = if at == own { String::new() } else { format!("{own} is a CNAME to {at}, and ") };
        let text = format!("{leads}{at} is not in the zone {} of {label}", super::zone::dns_name(&zone));
        return Err(bad(text));
    }
    let new = Written { zone: zone.id.clone(), name: at.clone(), text: open.order.proof.clone() };
    let noted = change(c, o, |r| {
        if !r.written.contains(&new) {
            r.written.push(new.clone());
        }
    });
    if !matches!(noted.await, Outcome::Done { .. }) {
        return Err(bad("the store did not take a note".into()));
    }
    super::zone::write_text(c, v, &zone, &at, &open.order.proof, true).await
}
/// Takes away what nobody needs any more. When the `Domain` goes, that is everything.
async fn sweep(c: &Context, v: &View, o: &Object, old: &CertificateRow) -> Outcome {
    let keep = old.open.as_ref().filter(|_| o.state != State::Retiring).map(|x| x.order.proof.clone());
    let (mut gone, mut left) = (vec![], false);
    for w in old.written.iter().filter(|w| Some(&w.text) != keep.as_ref()) {
        // Without the Zone there is no way to it any more. The record does no harm: nobody asks for it again.
        let r = match super::zone::by_id(v, &w.zone) {
            Some(z) => super::zone::write_text(c, v, &z, &w.name, &w.text, false).await,
            None => Ok(()),
        };
        if r.is_ok() { gone.push(w.clone()) } else { left = true }
    }
    let now = c.db.world.now();
    change(c, o, |r| {
        r.written.retain(|w| !gone.contains(w));
        r.sweep = if left { (now + patience(r.sweep.1), r.sweep.1 + 1) } else { (0, 0) };
    })
    .await
}
/// What the proxies answer on port 80 for the orders that are open.
pub fn proofs(v: &View) -> Vec<EdgeProof> {
    let open = |r: CertificateRow| {
        let o = v.object(&r.domain).filter(|o| o.state != State::Retiring)?;
        let order = r.open?.order;
        Some(EdgeProof { host: crate::builtin::domain::name(&o)?, token: order.token?, text: order.proof })
    };
    v.rows::<CertificateRow>("").into_iter().filter_map(open).collect()
}
/// Everything that still has to be deleted at the end.
pub fn end(row: Option<&CertificateRow>, now: u64) -> Option<Step> {
    let r = row?;
    // It does not wait for ever for a name server: five times, which is some minutes.
    if !r.written.is_empty() && r.sweep.1 < 5 {
        if now < r.sweep.0 {
            return Some(super::wait(10, "a record of ours is still in the zone"));
        }
        return Some(call(&format!("sweep-{}", r.sweep.1 + 1), Effect::Change, Loss::Nothing, Value::Null));
    }
    // The key can be made again, and so can the certificate.
    // One more, because a key may be there whose order was never noted down.
    Some(call(&format!("forget-{}", r.top + 1), Effect::Delete, Loss::Nothing, Value::Null))
}

/// Certificates for the hosts of a route: those of the names that its own namespace holds.
pub fn of_route(v: &View, route: &Object, hosts: &[String]) -> Vec<EdgeCertificate> {
    let mut out = vec![];
    let mut all = v.of_kind("Domain");
    all.retain(|d| d.namespace == route.namespace && d.state != State::Retiring && from(d).is_some());
    for d in &all {
        let Some(n) = crate::builtin::domain::name(d) else { continue };
        let fits = |h: &str| match n.strip_prefix("*.") {
            // One label, as browsers read it. A name with a Domain of its own has its own certificate.
            Some(base) => {
                let own =
                    |d: &Object| crate::builtin::domain::name(d).as_deref() == Some(h) && from(d).is_some();
                h.split_once('.').is_some_and(|x| x.1 == base) && !all.iter().any(own)
            }
            None => h == n,
        };
        let mine: Vec<String> = hosts.iter().filter(|h| fits(&h.to_ascii_lowercase())).cloned().collect();
        let Some(r) = row(v, d).filter(|_| !mine.is_empty()) else { continue };
        if let Some(g) = &r.good {
            let (what, holder) = match &g.brought {
                Some(w) => (w.clone(), Some(d.id.clone())),
                None => (r.what(g.version), None),
            };
            out.push(EdgeCertificate { hosts: mine, what, chain: g.chain.clone(), holder });
        }
    }
    out
}
