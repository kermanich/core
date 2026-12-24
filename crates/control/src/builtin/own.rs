//! The authority of the installation: it signs for every host of a `Route` that has no certificate of a public
//! authority. People install one root and not one for each machine. The keys are at the courier (`own.rs` there).
//!
//! A route is served first and signed for then. Until it has such a certificate, and when nobody can sign, a machine
//! uses one of its own, as before.
//!
//! An installation from before this was built has pages that people trust by the roots of the machines. There the first
//! root waits: a person installs it where it is needed and then says `kermanich authority use 1`. Until then every
//! page stays as it was. Before `kermanich upgrade finish` there is no such root at all: programs from before can still
//! come back, and they know neither the root nor the pages it has signed.
use crate::{
    builtin::{Context, call, certificate, refused, write},
    db::{Row, Tx, View, WriteError},
};
use kermanich_model::{Id, Loss, Object, State, Value};
use kermanich_proto::{
    Fault,
    cluster::{AuthorityView, ClusterReply, ClusterRequest},
    engine::{Effect, Outcome, Perform, Step},
    node::EdgeCertificate,
    secrets::{Issued, KeyUse, Reply, Request, VersionRef},
};
use serde::{Deserialize, Serialize};

const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;
const DAYS: u32 = 90;

/// One root. A new one never replaces the one before by itself: people have to install it first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AuthorityRow {
    #[serde(skip)]
    pub rev: u64,
    pub number: u64,
    /// PEM.
    pub root: String,
    /// The names below which it counts. Empty: everywhere.
    pub only: Vec<String>,
    pub made: u64,
    /// It signs from now on. True for one of them.
    pub signs: bool,
}
impl Row for AuthorityRow {
    const TABLE: &'static str = "authorities";
    fn key(&self) -> String {
        format!("{:06}", self.number)
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Page {
    /// Of the key.
    pub version: u64,
    /// Which root has signed.
    pub root: u64,
    /// Served for these. None: it is served no more, and each machine signs its own.
    pub hosts: Vec<String>,
    pub chain: String,
    pub from: u64,
    pub until: u64,
}
/// What was signed for a route.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PageRow {
    #[serde(skip)]
    pub rev: u64,
    pub route: Id,
    pub namespace: Id,
    /// Highest version of the key that may exist.
    pub top: u64,
    /// Versions up to this one are deleted.
    pub forgotten: u64,
    pub good: Option<Page>,
    /// Since the last success.
    pub failed: Option<Failed>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Failed {
    pub times: u32,
    pub at: u64,
    pub why: String,
}
impl Row for PageRow {
    const TABLE: &'static str = "pages";
    fn key(&self) -> String {
        self.route.to_string()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}
impl PageRow {
    fn new(o: &Object) -> PageRow {
        let (route, namespace) = (o.id.clone(), o.namespace.clone());
        PageRow { rev: 0, route, namespace, top: 0, forgotten: 0, good: None, failed: None }
    }
    fn what(&self, version: u64) -> VersionRef {
        VersionRef { namespace: self.namespace.clone(), secret: self.route.clone(), version }
    }
}
/// Where the courier keeps the key of a root.
fn key_of(number: u64) -> VersionRef {
    VersionRef { namespace: Id::from_parts(0, 0), secret: Id::from_parts(2, 1), version: number }
}
/// Every key that something here needs, with words for people: of the roots, and of the pages that are served.
pub fn keys(v: &View) -> Vec<(String, VersionRef)> {
    let roots = all(v)
        .into_iter()
        .map(|a| (format!("the key of root {} for certificates", a.number), key_of(a.number)));
    let pages = v.rows::<PageRow>("").into_iter().filter_map(|r| {
        let n = r
            .good
            .as_ref()
            .filter(|g| !g.hosts.is_empty())
            .map(|g| g.version)
            .filter(|n| *n > r.forgotten)?;
        let of = v.object(&r.route).map_or_else(|| r.route.to_string(), |o| o.label());
        Some((format!("{} the key of the certificate of {of}", v.path(&r.namespace)), r.what(n)))
    });
    roots.chain(pages).collect()
}
fn all(v: &View) -> Vec<AuthorityRow> {
    v.rows::<AuthorityRow>("")
}
pub fn current(v: &View) -> Option<AuthorityRow> {
    all(v).into_iter().find(|a| a.signs)
}
/// The roots that callers may have: the one that signs, and those that wait or go. PEM, the one that signs first.
pub fn roots(v: &View) -> String {
    let mut all = all(v);
    all.sort_by_key(|a| (!a.signs, a.number));
    all.into_iter().map(|a| a.root).collect()
}
pub fn covers(only: &[String], host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    only.is_empty()
        || only.iter().any(|n| host == *n || host.strip_suffix(n.as_str()).is_some_and(|r| r.ends_with('.')))
}

/// What the route needs from us, and what it has.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Need {
    /// Hosts without a certificate of a public authority, in their order.
    hosts: Vec<String>,
    /// Hosts for which our root does not count.
    outside: Vec<String>,
    /// The root that signs. 0: there is none yet.
    root: u64,
    /// There is a root, and a person has not said yet that it may sign.
    #[serde(default)]
    waits: bool,
    /// The upgrade is not finished, so there cannot be one yet.
    #[serde(default)]
    late: bool,
    row: Option<PageRow>,
    now: u64,
}
pub fn look(v: &View, o: &Object, now: u64) -> Need {
    let hosts = crate::routes::hosts(o);
    let public = certificate::of_route(v, o, &hosts);
    let mut rest: Vec<String> =
        hosts.into_iter().filter(|h| !public.iter().any(|c| c.hosts.contains(h))).collect();
    let root = current(v);
    let only = root.as_ref().map(|r| r.only.clone()).unwrap_or_default();
    let mut outside = rest.clone();
    outside.retain(|h| !covers(&only, h));
    rest.retain(|h| covers(&only, h));
    let waits = root.is_none() && !all(v).is_empty();
    let (root, row) = (root.map_or(0, |r| r.number), v.row(o.id.as_str()));
    Need { hosts: rest, outside, root, waits, late: late(v), row, now }
}
/// Whether programs from before can still come back.
pub fn late(v: &View) -> bool {
    !crate::words::table(v, AuthorityRow::TABLE)
}
fn renew_at(g: &Page) -> u64 {
    g.until - g.until.saturating_sub(g.from) / 3
}
/// Routes whose page is not renewed in time, for the alerts: object, what it says, and whether it is urgent.
pub fn overdue(v: &View, now: u64) -> Vec<(Object, String, bool)> {
    let mut out = vec![];
    for r in v.rows::<PageRow>("") {
        let Some(g) = &r.good else { continue };
        let life = g.until.saturating_sub(g.from);
        if now < renew_at(g) + certificate::grace(life) {
            continue;
        }
        let Some(o) = v.object(&r.route).filter(|o| o.state != State::Retiring) else { continue };
        // Nobody needs one of ours any more.
        if look(v, &o, now).hosts.is_empty() {
            continue;
        }
        let left = g.until.saturating_sub(now);
        let mut text = match g.hosts.is_empty() || left == 0 {
            true => "was not renewed. Each machine signs its own now, and browsers warn everybody who comes"
                .into(),
            false => certificate::ends(g.until, now),
        };
        if let Some(f) = &r.failed {
            text += &format!(". {} tries have failed: {}", f.times, f.why);
        }
        out.push((o, text, left < life / 10));
    }
    out
}
/// The next step for the certificate, or when to look again.
pub fn next(n: &Need) -> Result<Step, u64> {
    let change = |s: String| Ok(call(&s, Effect::Change, Loss::Nothing, Value::Null));
    let (top, forgotten) = n.row.as_ref().map_or((0, 0), |r| (r.top, r.forgotten));
    let good = n.row.as_ref().and_then(|r| r.good.as_ref());
    if let Some(g) = good.filter(|g| forgotten + 1 < g.version && n.now > g.from + DAY) {
        return change(format!("tidy-{}", g.version - 1));
    }
    let fits = |g: &&Page| g.root == n.root && n.hosts.iter().all(|h| g.hosts.contains(h));
    // The page is served meanwhile, so nothing is in a hurry: 1 minute, then twice as long, up to 4 hours.
    let failed = n.row.as_ref().and_then(|r| r.failed.as_ref());
    let again = failed.map_or(0, |f| f.at + (60_000 << f.times.saturating_sub(1).min(8)).min(4 * HOUR));
    if let Some(g) = good.filter(|g| !g.hosts.is_empty()) {
        // Machines sign their own in the same moment, so a caller always finds one, and never one that is over.
        let outside = n.hosts.is_empty() && g.hosts.iter().any(|h| n.outside.contains(h));
        let nobody = n.hosts.is_empty() || n.waits || n.late || n.now < again;
        if outside || n.now >= g.until || nobody && n.now + HOUR >= g.until {
            return change(format!("leave-{}", g.version));
        }
    }
    if n.late {
        return Err(n.now + 5 * MINUTE);
    }
    if n.hosts.is_empty() || n.waits {
        return Err(n.now + DAY);
    }
    match good.filter(fits) {
        // A third of its life is left.
        Some(g) if n.now < renew_at(g) => Err(renew_at(g)),
        _ if n.now < again => Err(again),
        _ => change(format!("sign-{}", top + 1)),
    }
}
/// Everything that still has to be deleted at the end.
pub fn end(n: &Need) -> Option<Step> {
    let r = n.row.as_ref()?;
    // One more, because a key may be there that was never noted down.
    Some(call(&format!("forget-{}", r.top + 1), Effect::Delete, Loss::Nothing, Value::Null))
}
/// What a person sees. Nothing, if public authorities have signed for everything.
pub fn status(n: &Need) -> Value {
    let day = |ms: u64| super::cron::rfc3339(ms)[..10].to_owned();
    let mut s = vec![];
    let good = n.row.as_ref().and_then(|r| r.good.as_ref());
    let served = |hosts: &[String]| good.filter(|g| hosts.iter().any(|h| g.hosts.contains(h)));
    if let Some(g) = served(&n.hosts) {
        let mut text = format!(
            "signed by this installation until {}. Browsers trust it with its root: kermanich authority",
            day(g.until)
        );
        if g.root != n.root {
            text += &format!(". Root {} has signed it, and root {} signs the next one", g.root, n.root);
        }
        s.push(("own", Value::text(text)));
    }
    if n.late && !n.hosts.is_empty() {
        let text = "signed by each machine with a root of its own, as before the upgrade. One root for all \
                    machines comes after `kermanich upgrade finish`";
        s.push(("own", Value::text(text)));
    }
    if n.waits && !n.hosts.is_empty() {
        let text = "signed by each machine with a root of its own, as before the upgrade. One root for all \
                    machines is there and waits for you: kermanich authority";
        s.push(("own", Value::text(text)));
    }
    let failed = n.row.as_ref().and_then(|r| r.failed.as_ref());
    if let Some(f) = failed.filter(|_| !n.hosts.is_empty() && !n.waits) {
        let meanwhile = match served(&n.hosts) {
            Some(g) => format!("the one from before stays until {}", day(g.until)),
            None => "each machine signs its own".into(),
        };
        let text = format!("the installation cannot sign, so {meanwhile}: {}", f.why);
        s.push(("problem", Value::text(text)));
    }
    if !n.outside.is_empty() {
        let own = match served(&n.outside) {
            Some(g) => format!(
                "the page that root {} has signed is served until each machine signs its own, at most until {}",
                g.root,
                day(g.until)
            ),
            None => "so each machine signs its own".into(),
        };
        let text =
            format!("{}: the root of this installation does not count there, {own}", n.outside.join(", "));
        s.push(("warning", Value::text(text)));
    }
    if s.is_empty() { Value::Null } else { Value::map(s) }
}

fn strange() -> Fault {
    Fault::new("Bug", "the courier gave a strange answer")
}
fn fault(o: Outcome) -> Fault {
    match o {
        Outcome::Refused { fault, .. } => fault,
        _ => strange(),
    }
}
/// `None`: there is one, and it waits for a person. The first one is made when somebody needs it.
async fn root(c: &Context) -> Result<Option<AuthorityRow>, Fault> {
    let there = |v: &View| (current(v), !all(v).is_empty());
    match there(&c.db.view()) {
        (None, false) => {}
        (r, _) => return Ok(r),
    }
    let signs = c.db.view().first_root_signs();
    let new = make(c, 1, &[], signs).await?;
    match write(c, |v, tx| {
        if all(v).is_empty() {
            tx.put(new.clone());
        }
        Ok(())
    })
    .await
    {
        Outcome::Done { .. } => Ok(current(&c.db.view())),
        o => Err(fault(o)),
    }
}
async fn make(c: &Context, number: u64, only: &[String], signs: bool) -> Result<AuthorityRow, Fault> {
    let name = format!("{} {number} (kermanich)", c.installation);
    match c.courier.ask(Request::PageAuthority { what: key_of(number), name, only: only.to_vec() }).await? {
        Reply::PageAuthority { root, only } => {
            Ok(AuthorityRow { rev: 0, number, root, only, made: c.db.world.now(), signs })
        }
        _ => Err(strange()),
    }
}
pub async fn act(c: &Context, p: &Perform) -> Outcome {
    let o = &p.subject.object;
    let (what, n) = p.call.step.split_once('-').unwrap_or((&p.call.step, "0"));
    let n: u64 = n.parse().unwrap_or(0);
    let v = c.db.view();
    let old = v.row::<PageRow>(o.id.as_str()).unwrap_or_else(|| PageRow::new(o));
    let change = async |f: &(dyn Fn(&mut PageRow) + Send + Sync)| {
        write(c, |v, tx| {
            let mut r = v.row::<PageRow>(o.id.as_str()).unwrap_or_else(|| PageRow::new(o));
            f(&mut r);
            tx.put(r);
            Ok(())
        })
        .await
    };
    match what {
        "tidy" | "forget" => {
            let all: Vec<VersionRef> = (old.forgotten + 1..=n).map(|n| old.what(n)).collect();
            if !all.is_empty()
                && let Err(fault) =
                    c.courier.ask(Request::Forget { what: all, permit: p.token.clone() }).await
            {
                return Outcome::Refused { fault, permanent: false };
            }
            if what == "tidy" {
                return change(&|r| r.forgotten = r.forgotten.max(n)).await;
            }
            write(c, |v, tx| {
                v.row::<PageRow>(o.id.as_str()).into_iter().for_each(|r| tx.drop_row(r));
                Ok(())
            })
            .await
        }
        "leave" => {
            change(&|r| {
                if let Some(g) = r.good.as_mut().filter(|g| g.version == n) {
                    g.hosts.clear();
                }
            })
            .await
        }
        "sign" => {
            if old.top >= n {
                return super::done(); // This step has worked before a kill.
            }
            let root = root(c).await;
            if matches!(root, Ok(None)) {
                return super::done(); // It waits for a person, and the page stays as it is.
            }
            // First the note, so that no key appears without one.
            if old.rev == 0 {
                match change(&|_| ()).await {
                    Outcome::Done { .. } => {}
                    o => return o,
                }
            }
            let hosts = look(&v, o, 0).hosts;
            let r = async {
                let (root, what) = (root?.ok_or_else(strange)?, old.what(n));
                c.courier.ask(Request::KeyPair { what: what.clone(), purpose: KeyUse::Certificate }).await?;
                let authority = key_of(root.number);
                let q = Request::SignPage { authority, what, hosts: hosts.clone(), days: DAYS };
                let Reply::Issued(i) = c.courier.ask(q).await? else { return Err(strange()) };
                let Issued { chain, from, until } = i;
                Ok(Page { version: n, root: root.number, hosts: hosts.clone(), chain, from, until })
            };
            // A route does not fail for this: machines serve it with a certificate of their own.
            let at = c.db.world.now();
            match r.await {
                Ok(page) => change(&|r| (r.top, r.good, r.failed) = (n, Some(page.clone()), None)).await,
                Err(Fault { text: why, .. }) => {
                    change(&|r| {
                        let times = r.failed.as_ref().map_or(0, |f| f.times) + 1;
                        r.failed = Some(Failed { times, at, why: why.clone() });
                    })
                    .await
                }
            }
        }
        s => refused("Bug", format!("unknown step {s}")),
    }
}

/// For the hosts that no public authority has signed.
pub fn of_route(v: &View, route: &Object, rest: &[String]) -> Option<EdgeCertificate> {
    let r = v.row::<PageRow>(route.id.as_str())?;
    let g = r.good.as_ref()?;
    let hosts: Vec<String> = rest.iter().filter(|h| g.hosts.contains(h)).cloned().collect();
    (!hosts.is_empty()).then(|| EdgeCertificate {
        hosts,
        what: r.what(g.version),
        chain: g.chain.clone(),
        holder: None,
    })
}
/// `None`: not about this.
pub async fn answer(c: &Context, who: &str, q: &ClusterRequest) -> Option<Result<ClusterReply, Fault>> {
    let of_us = matches!(
        q,
        ClusterRequest::Authorities
            | ClusterRequest::NewAuthority { .. }
            | ClusterRequest::UseAuthority { .. }
    );
    let v = c.db.view();
    if of_us && late(&v) {
        return crate::words::ready(&v, 3, "one root for all machines").err().map(Err);
    }
    let r = match q {
        ClusterRequest::Authorities => Ok(()),
        ClusterRequest::NewAuthority { only } => new(c, who, q, only).await,
        ClusterRequest::UseAuthority { number } => choose(c, who, q, *number).await,
        _ => return None,
    };
    Some(r.map(|()| {
        let view = |a: AuthorityRow| AuthorityView {
            number: a.number,
            root: a.root,
            only: a.only,
            made: a.made,
            signs: a.signs,
        };
        ClusterReply::Authorities(all(&c.db.view()).into_iter().map(view).collect())
    }))
}
fn number(n: u64) -> Value {
    Value::map([("number", (n as i64).into())])
}
async fn commit(c: &Context, who: &str, q: &ClusterRequest, f: impl Fn(&View, &mut Tx)) -> Result<(), Fault> {
    loop {
        let (v, mut tx) = (c.db.view(), c.db.tx(who));
        // Again here, so that a right that was just taken away is not used.
        crate::people::check(&v, who, &kermanich_proto::client::Request::Cluster(q.clone()))?;
        f(&v, &mut tx);
        match c.db.commit(tx).await {
            Ok(_) => return Ok(()),
            Err(WriteError::Conflict(_)) => crate::world::sleep_ms(1 + c.db.world.below(16)).await,
            Err(e) => return Err(e.into()),
        }
    }
}
async fn new(c: &Context, who: &str, q: &ClusterRequest, only: &[String]) -> Result<(), Fault> {
    crate::people::check(&c.db.view(), who, &kermanich_proto::client::Request::Cluster(q.clone()))?;
    let mut names = vec![];
    for n in only {
        let n = n.trim_matches('.').to_ascii_lowercase();
        let plain = |w: &str| !w.is_empty() && w.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if n.len() > 253 || !n.split('.').all(plain) {
            return Err(Fault::new("BadName", format!("`{n}` is no name such as example.com")));
        }
        names.push(n);
    }
    let v = c.db.view();
    let mut next = all(&v).iter().map(|a| a.number).max().unwrap_or(0) + 1;
    // The first one is used at once, if nobody can have another one yet.
    let signs = all(&v).is_empty() && v.first_root_signs();
    let row = loop {
        if next > 100 {
            return Err(Fault::new("TooMany", "there are a hundred authorities already"));
        }
        let row = make(c, next, &names, signs).await?;
        if row.only == names {
            break row;
        }
        // Left over from a try that did not come to its end, with other names.
        next += 1;
    };
    commit(c, who, q, |v, tx| {
        if v.row::<AuthorityRow>(&row.key()).is_none() {
            tx.put(row.clone());
            tx.audit(None, "authority made", number(next));
        }
    })
    .await
}
async fn choose(c: &Context, who: &str, q: &ClusterRequest, number: u64) -> Result<(), Fault> {
    if !all(&c.db.view()).iter().any(|a| a.number == number) {
        return Err(
            Fault::new("NotFound", format!("there is no authority {number}")).fix("kermanich authority")
        );
    }
    commit(c, who, q, |v, tx| {
        for a in all(v).into_iter().filter(|a| a.signs != (a.number == number)) {
            tx.put(AuthorityRow { signs: a.number == number, ..a });
        }
        tx.audit(None, "authority used", self::number(number));
    })
    .await
}
