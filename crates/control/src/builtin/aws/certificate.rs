//! The certificate of a public name: ordered from an authority with ACME, proved by a record that is a part
//! of the `Domain`, and delivered to the machines like a secret. The private key is made by the courier and
//! never comes here. The way it goes is in a row of its own, so that a kill at any place costs one order
//! at most.
use crate::{
    builtin::{Context, call, done, refused, write},
    courier::Courier,
    db::{Row, View},
};
use kermanich_acme::{Client, Https, Key, Order, Progress, Wire, leaf};
use kermanich_model::{Id, Loss, Object, State, Value};
use kermanich_proto::{
    BoxFuture, Fault,
    engine::{Effect, Outcome, Perform, Step},
    node::EdgeCertificate,
    secrets::{KeyUse, PlacedCopy, Reply, Request, VersionRef},
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;
/// The record is at all servers of the zone when its part is ready. This is for the ones in between.
pub const SETTLE: u64 = 30_000;

/// Who gives certificates, and how they are reached.
#[derive(Clone)]
pub struct Authorities {
    pub wire: Arc<dyn Wire>,
    pub staging: String,
    pub live: String,
}
impl Default for Authorities {
    /// https://letsencrypt.org/docs/staging-environment/ and /docs/acme-protocol-updates/
    fn default() -> Authorities {
        Authorities {
            wire: Arc::new(Https),
            staging: "https://acme-staging-v02.api.letsencrypt.org/directory".into(),
            live: "https://acme-v02.api.letsencrypt.org/directory".into(),
        }
    }
}
/// What a `Domain` orders. `None`: it wants no certificate.
pub fn authority(o: &Object) -> Option<&str> {
    o.spec.get("certificate.from")?;
    Some(o.spec.get("certificate.authority").and_then(Value::as_text).unwrap_or("letsencrypt-staging"))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Open {
    pub version: u64,
    pub order: Order,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Good {
    /// Of the key.
    pub version: u64,
    pub authority: String,
    pub chain: String,
    pub from: u64,
    pub until: u64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Failed {
    pub times: u32,
    pub at: u64,
    pub why: String,
    /// Another order than the one that failed begins at once.
    pub authority: String,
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
        }
    }
    fn what(&self, version: u64) -> VersionRef {
        VersionRef { namespace: self.namespace.clone(), secret: self.domain.clone(), version }
    }
}
pub fn row(v: &View, o: &Object) -> Option<CertificateRow> {
    v.row::<CertificateRow>(o.id.as_str())
}

/// A third of its life is left. With the 90 days of today that is 30 days, and it goes on fitting while the
/// authorities shorten them.
pub fn renew_at(g: &Good) -> u64 {
    g.until.saturating_sub(g.until.saturating_sub(g.from) / 3)
}
/// 5 minutes, then twice as long each time, up to 12 hours. Let's Encrypt refuses a name after five failed
/// checks in an hour (https://letsencrypt.org/docs/rate-limits/), and this makes four.
fn again_at(f: &Failed) -> u64 {
    f.at + ((5 * MINUTE) << f.times.saturating_sub(1).min(8)).min(12 * HOUR)
}
/// The next step for the certificate, or when to look again.
pub fn next(o: &Object, row: Option<&CertificateRow>, now: u64, shown_at: Option<u64>) -> Result<Step, u64> {
    let Some(want) = authority(o) else { return Err(now + 24 * HOUR) };
    let change = |s: String| Ok(call(&s, Effect::Change, Loss::Nothing, Value::Null));
    let Some(r) = row else { return change("order-1".into()) };
    if let Some(open) = &r.open {
        return match shown_at {
            Some(t) if now >= t + SETTLE => change(format!("prove-{}", open.version)),
            Some(t) => Err(t + SETTLE),
            None => Err(now + SETTLE),
        };
    }
    let good = r.good.as_ref().filter(|g| g.authority == want);
    if let Some(f) = r.failed.as_ref().filter(|f| f.authority == want && now < again_at(f)) {
        return Err(again_at(f));
    }
    // Keys that nobody uses any more. Machines get the new one within minutes.
    if let Some(g) = good.filter(|g| r.forgotten + 1 < g.version && now > g.from + 24 * HOUR) {
        return change(format!("tidy-{}", g.version - 1));
    }
    match good {
        Some(g) if now < renew_at(g) => Err(renew_at(g)),
        _ => change(format!("order-{}", r.top + 1)),
    }
}
/// What a person sees.
pub fn status(o: &Object, row: Option<&CertificateRow>, now: u64) -> Value {
    let Some(want) = authority(o) else { return Value::Null };
    let day = |ms: u64| {
        let t = jiff::Timestamp::from_millisecond(ms as i64).unwrap_or_default();
        Value::text(t.strftime("%Y-%m-%d").to_string())
    };
    let good = row.and_then(|r| r.good.as_ref());
    let state = match good {
        Some(g) if now >= g.until => "Expired",
        Some(_) => "Issued",
        None => "Pending",
    };
    let mut s = vec![("state", Value::text(state)), ("authority", want.into())];
    if let Some(g) = good {
        s.extend([("until", day(g.until)), ("renews", day(renew_at(g)))]);
        if g.authority == "letsencrypt-staging" {
            s.push(("warning", "browsers do not trust the staging authority".into()));
        }
    }
    if let Some(f) = row.and_then(|r| r.failed.as_ref()) {
        s.extend([("problem", Value::text(f.why.as_str())), ("tries", i64::from(f.times).into())]);
    }
    Value::map(s)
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
async fn failed(c: &Context, o: &Object, why: String) -> Outcome {
    let (at, want) = (c.db.world.now(), authority(o).unwrap_or_default().to_owned());
    change(c, o, |r| {
        let times = r.failed.as_ref().filter(|f| f.authority == want).map_or(0, |f| f.times) + 1;
        r.open = None;
        r.failed = Some(Failed { times, at, why: why.clone(), authority: want.clone() });
    })
    .await
}
pub async fn act(c: &Context, p: &Perform, name: &str) -> Outcome {
    let o = &p.subject.object;
    let (what, n) = p.call.step.split_once('-').unwrap_or((&p.call.step, "0"));
    let n: u64 = n.parse().unwrap_or(0);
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
    let Some(want) = authority(o) else { return done() };
    let a = &c.authorities;
    let directory = if want == "letsencrypt" { &a.live } else { &a.staging };
    let account = Account::new(&*c.courier, directory);
    let client = Client { wire: &*a.wire, key: &account, directory };
    match what {
        "order" => {
            if old.open.is_some() || old.top >= n {
                return done(); // This step has worked before a kill.
            }
            let r = async {
                public(&*c.courier, &old.what(n), KeyUse::Certificate).await?;
                client.order(name).await
            };
            match r.await {
                Ok(order) => {
                    change(c, o, |r| {
                        r.top = n;
                        r.open = Some(Open { version: n, order: order.clone() });
                    })
                    .await
                }
                Err(f) => failed(c, o, f.text).await,
            }
        }
        "prove" => {
            let Some(open) = old.open.clone().filter(|x| x.version == n) else { return done() };
            let r = async {
                let q = Request::SigningRequest { what: old.what(n), name: name.into() };
                let Reply::SigningRequest(csr) = c.courier.ask(q).await? else { return Err(strange()) };
                let point = public(&*c.courier, &old.what(n), KeyUse::Certificate).await?;
                Ok((client.advance(&open.order, &csr).await?, point))
            };
            let chain = match r.await {
                // The order stays, so nothing is lost by trying it again.
                Err(fault) => return Outcome::Refused { fault, permanent: false },
                Ok((Progress::Working(why), _)) => return Outcome::Working { why, after_seconds: 10 },
                Ok((Progress::Failed(why), _)) => return failed(c, o, why).await,
                Ok((Progress::Issued(chain), point)) => match leaf(&chain) {
                    Some(l) if l.key == point && l.until > c.db.world.now() => (chain, l),
                    _ => return failed(c, o, "the certificate does not belong to our key".into()).await,
                },
            };
            let (chain, l) = chain;
            change(c, o, |r| {
                let (chain, authority) = (chain.clone(), want.to_owned());
                r.good = Some(Good { version: n, authority, chain, from: l.from, until: l.until });
                (r.open, r.failed) = (None, None);
            })
            .await
        }
        s => refused("Bug", format!("unknown step {s}")),
    }
}
/// Everything that still has to be deleted at the end.
pub fn end(row: Option<&CertificateRow>) -> Option<Step> {
    let r = row?;
    // The key can be made again, and so can the certificate.
    // One more, because a key may be there whose order was never noted down.
    Some(call(&format!("forget-{}", r.top + 1), Effect::Delete, Loss::Nothing, Value::Null))
}

/// Certificates for the hosts of a route: those of the names that its own namespace holds.
pub fn of_route(v: &View, route: &Object, hosts: &[String]) -> Vec<EdgeCertificate> {
    let mut out = vec![];
    for d in v.of_kind("Domain") {
        if d.namespace != route.namespace || d.state == State::Retiring || authority(&d).is_none() {
            continue;
        }
        let Some(n) = crate::builtin::domain::name(&d) else { continue };
        let mine: Vec<String> = hosts.iter().filter(|h| h.eq_ignore_ascii_case(&n)).cloned().collect();
        let Some(r) = row(v, &d).filter(|_| !mine.is_empty()) else { continue };
        if let Some(g) = &r.good {
            out.push(EdgeCertificate { hosts: mine, what: r.what(g.version), chain: g.chain.clone() });
        }
    }
    out
}
/// Every machine has a proxy, so every machine may have the key.
pub fn placed(v: &View) -> Vec<PlacedCopy> {
    let rows = v.rows::<CertificateRow>("");
    if rows.is_empty() {
        return vec![];
    }
    let nodes: Vec<Id> = crate::nodes::machines(v).into_iter().map(|m| m.node).collect();
    let live = |r: &CertificateRow| v.object(&r.domain).is_some_and(|o| o.state != State::Retiring);
    let rows = rows.into_iter().filter(live);
    rows.filter_map(|r| Some((r.what(r.good.as_ref()?.version), r.domain)))
        .flat_map(|(what, domain)| {
            nodes.iter().map(move |n| PlacedCopy {
                copy: domain.clone(),
                node: n.clone(),
                secrets: vec![what.clone()],
                identity: None,
                audiences: vec![],
                workload: String::new(),
            })
        })
        .collect()
}
