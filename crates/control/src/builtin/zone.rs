//! `Zone`: where proofs for certificates are written. It does nothing by itself: a `Domain` whose certificate names it
//! writes one record there and takes exactly that one away again. The key for that never comes here, the courier signs.
use super::*;
use crate::db::View;
use kermanich_dns::{Algorithm, Change, Key, Net, change, servers, texts};
use kermanich_model::Id;
use kermanich_proto::secrets::{Hidden, Reply, Request, VersionRef};
use std::net::{IpAddr, SocketAddr};

pub struct Zones;
impl Controller for Zones {
    const KIND: &'static str = "Zone";
    /// Records of ours that are still in it.
    type Seen = usize;
    fn look<'a>(&'a self, c: &'a Context, s: &'a Subject) -> BoxFuture<'a, Result<usize, Reading>> {
        Box::pin(async {
            let rows = c.db.view().rows::<super::certificate::CertificateRow>("");
            Ok(rows.iter().flat_map(|r| &r.written).filter(|w| w.zone == s.object.id).count())
        })
    }
    fn next(&self, s: &Subject, records: usize) -> Next {
        let step = match records {
            _ if !retiring(s) => Step::Settled { recheck_seconds: 300 },
            0 => Step::Gone,
            n => wait(5, format!("{n} records of ours are still in it")),
        };
        let mut n = next(s, step);
        set(&mut n.status, "records", (records as i64).into());
        n
    }
    fn act<'a>(&'a self, _: &'a Context, _: &'a Perform) -> BoxFuture<'a, Outcome> {
        Box::pin(async { refused("Bug", "a Zone has no steps") })
    }
}

/// The way to all name servers.
#[derive(Clone)]
pub struct Dns {
    pub net: Arc<dyn Net>,
    /// Servers that look anywhere. `None`: those of this machine.
    pub resolvers: Option<Vec<SocketAddr>>,
}
impl Default for Dns {
    fn default() -> Dns {
        Dns { net: Arc::new(kermanich_dns::Tcp), resolvers: None }
    }
}
impl Dns {
    fn resolvers(&self) -> Vec<SocketAddr> {
        let own = || std::fs::read_to_string("/etc/resolv.conf").unwrap_or_default();
        self.resolvers.clone().unwrap_or_else(|| kermanich_dns::resolvers(&own()))
    }
    /// Where the records of a name really are.
    pub async fn end_of(&self, name: &str) -> Result<String, Fault> {
        kermanich_dns::end_of(&*self.net, &self.resolvers(), name).await
    }
    /// Whether every server of the zone has this text. The text says which one does not.
    pub async fn everywhere(&self, zone: &str, name: &str, text: &str) -> Result<(), String> {
        let all = servers(&*self.net, &self.resolvers(), zone).await.map_err(|f| f.text)?;
        for (server, at) in all {
            let there = texts(&*self.net, at, name).await.map_err(|f| format!("{server}: {}", f.text))?;
            if !there.iter().any(|t| t == text) {
                return Err(format!("the name server {server} of {zone} does not have the proof yet"));
            }
        }
        Ok(())
    }
}
fn text<'a>(o: &'a Object, k: &str) -> &'a str {
    o.spec.get(k).and_then(Value::as_text).unwrap_or_default()
}
pub fn dns_name(o: &Object) -> String {
    text(o, "dnsName").trim_end_matches('.').to_ascii_lowercase()
}
pub fn has(o: &Object, name: &str) -> bool {
    let zone = dns_name(o);
    name == zone || name.strip_suffix(&zone).is_some_and(|r| r.ends_with('.'))
}
fn server(t: &str) -> Option<SocketAddr> {
    t.parse().ok().or_else(|| Some(SocketAddr::new(t.parse::<IpAddr>().ok()?, 53)))
}
struct Signer<'a> {
    c: &'a Context,
    zone: &'a Object,
    what: VersionRef,
    algorithm: Algorithm,
}
impl Key for Signer<'_> {
    fn name(&self) -> &str {
        text(self.zone, "rfc2136.key")
    }
    fn algorithm(&self) -> Algorithm {
        self.algorithm
    }
    fn mac(&self, text: Vec<u8>) -> BoxFuture<'_, Result<Vec<u8>, Fault>> {
        Box::pin(async {
            let (what, object) = (self.what.clone(), self.zone.id.clone());
            let ask = Request::Mac { what, object, algorithm: self.algorithm.name().into(), text };
            match self.c.courier.ask(ask).await? {
                Reply::Mac(m) => Ok(m),
                _ => Err(Fault::new("Bug", "the courier gave a strange answer")),
            }
        })
    }
}
/// Writes one text into the zone, or takes it away.
pub async fn write_text(
    c: &Context,
    v: &View,
    zone: &Object,
    name: &str,
    value: &str,
    there: bool,
) -> Result<(), Fault> {
    let bad = |t: String| Fault::new("Zone", t);
    let cloudflare = zone.spec.get("cloudflare").is_some();
    let label = text(zone, if cloudflare { "cloudflare.token" } else { "rfc2136.secret" });
    let secret = v.named(&zone.namespace, label).filter(|s| crate::courier::version(s) > 0);
    let secret = secret.ok_or_else(|| bad(format!("{label} has no value yet: kermanich secret set")))?;
    let what = super::secret::what(&secret, crate::courier::version(&secret));
    if cloudflare {
        let ask = Request::Use { what, for_object: zone.id.clone() };
        let Reply::Values(all) = c.courier.ask(ask).await? else {
            return Err(Fault::new("Bug", "the courier gave a strange answer"));
        };
        let token =
            all.iter().find(|x| x.0 == "token").map(|x| Hidden::new(x.1.reveal().trim_ascii().to_vec()));
        let token = token.ok_or_else(|| bad(format!("{label} has no `token`")))?;
        if std::str::from_utf8(token.reveal()).is_ok_and(super::cloudflare::is_global) {
            let text =
                "is the key of the whole account, which may do everything. Make a token for this one zone";
            return Err(bad(format!("{label} {text}")));
        }
        let id = text(zone, "cloudflare.zone");
        return super::cloudflare::change(&*c.authorities.wire, &token, id, name, value, there).await;
    }
    let algorithm = Algorithm::parse(text(zone, "rfc2136.algorithm")).unwrap_or(Algorithm::Sha256);
    let key = Signer { c, zone, what, algorithm };
    let at = server(text(zone, "rfc2136.server"));
    let at = at.ok_or_else(|| bad(format!("{} has no address of a server", zone.label())))?;
    let now = c.db.world.now() / 1000;
    let what = Change { zone: &dns_name(zone), name, text: value, there };
    change(&*c.authorities.dns.net, &key, at, what, now).await
}
/// What is wrong with a `Zone`. `find` gives the objects of its namespace as they will be.
pub fn check(o: &Object, find: &dyn Fn(&str) -> Option<Object>) -> Vec<(String, String)> {
    let mut bad: Vec<(String, String)> = vec![];
    let mut say = |at: &str, text: String| bad.push((at.into(), text));
    let name = dns_name(o);
    if !super::domain::valid(&name) {
        say("spec.dnsName", "is no zone such as example.com".into());
    }
    let (secret, key) = match (o.spec.get("rfc2136").is_some(), o.spec.get("cloudflare").is_some()) {
        (true, false) => ("rfc2136.secret", "key"),
        (false, true) => ("cloudflare.token", "token"),
        _ => {
            say("spec", "needs `rfc2136` or `cloudflare`, and not both".into());
            return bad;
        }
    };
    if key == "key" && server(text(o, "rfc2136.server")).is_none() {
        say("spec.rfc2136.server", "is no address with a port, such as 192.0.2.53:53".into());
    }
    if key == "token" && !super::cloudflare::hex(text(o, "cloudflare.zone")) {
        say(
            "spec.cloudflare.zone",
            "is no ID of a zone: 32 signs, on the page of the zone at Cloudflare".into(),
        );
    }
    let at = format!("spec.{secret}");
    if let Some(s) = find(text(o, secret)) {
        let label = s.label();
        let keys = s.spec.get("source.import.keys").and_then(Value::as_list).unwrap_or_default();
        if !keys.iter().any(|k| k.as_text() == Some(key)) {
            say(&at, format!("{label} has to have `source: {{import: {{keys: [{key}]}}}}`"));
        }
        if !crate::refs::access(&s.spec).any(|a| a.0 == o.label()) {
            let text = format!("{label} does not allow it: add `access: [{{to: {}}}]` there", o.label());
            say(&at, text);
        }
    }
    bad
}
/// By its ID, also while it goes away: a proof has to be cleaned up.
pub fn by_id(v: &View, id: &Id) -> Option<Object> {
    v.object(id).filter(|o| o.kind == "Zone")
}
