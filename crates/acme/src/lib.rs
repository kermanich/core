//! Certificates from an authority that speaks ACME (RFC 8555), proved by a DNS record (DNS-01) or by an answer on
//! port 80 (HTTP-01). When to renew says the authority itself, if it can (RFC 9773).
//!
//! No private key is here: `Key` signs elsewhere. Nothing is remembered here either. An order is an
//! address at the authority, and every call reads there how far it is, so any call can be repeated.
//!
//! Prior art: cert-manager, Apache-2.0, `815909b0`: `pkg/controller/acmeorders/sync.go` (the state of an
//! order is read again and never assumed), `pkg/controller/acmechallenges/sync.go` (the record is checked
//! before the authority is told). Read, not copied.
mod http;
mod probe;
#[cfg(any(test, feature = "sim"))]
pub mod sim;
mod x509;

pub use http::Https;
pub use probe::{Port80, Probe, Said};
pub use x509::{Leaf, leaf};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as URL};
use kermanich_proto::{BoxFuture, Fault, secrets::Hidden};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::time::Duration;

/// How long one call follows the work of the authority.
const FOLLOW: Duration = Duration::from_secs(30);

pub struct Ask {
    pub method: &'static str,
    pub url: String,
    pub body: Vec<u8>,
    /// For services other than an authority: who asks. The body is then plain JSON.
    pub token: Option<Hidden>,
}
#[derive(Debug, Default)]
pub struct Answer {
    pub status: u16,
    pub nonce: Option<String>,
    pub location: Option<String>,
    /// Seconds.
    pub retry_after: Option<u64>,
    pub body: Vec<u8>,
}
/// The way to the authority. `Err`: nobody knows whether the request arrived.
pub trait Wire: Send + Sync {
    fn send(&self, q: Ask) -> BoxFuture<'_, Result<Answer, String>>;
    /// The same way for an authority whose own certificate only this root (PEM) signs. `None`: there is no other.
    fn trusting(&self, _root: &str) -> Option<Box<dyn Wire>> {
        None
    }
}
/// The key of our account, wherever it is.
pub trait Key: Send + Sync {
    /// The point, 65 bytes.
    fn public(&self) -> BoxFuture<'_, Result<Vec<u8>, Fault>>;
    /// ES256, 64 bytes.
    fn sign(&self, text: Vec<u8>) -> BoxFuture<'_, Result<Vec<u8>, Fault>>;
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Order {
    pub url: String,
    /// What the TXT record `_acme-challenge.<name>` has to say, or the answer on port 80.
    pub proof: String,
    /// For port 80: the last part of the path below `/.well-known/acme-challenge/`. `None`: a record.
    #[serde(default)]
    pub token: Option<String>,
    /// Address of the terms that were accepted with it.
    #[serde(default)]
    pub terms: Option<String>,
}
/// How a name is proved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Record,
    Port80,
}
/// When the authority wants a certificate to be renewed. In milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub from: u64,
    pub until: u64,
    /// Ask again after so long.
    pub after: u64,
}
/// No answer that helps.
#[derive(Debug)]
pub struct Refused {
    pub fault: Fault,
    /// Seconds in which the authority wants no other request.
    pub after: Option<u64>,
}
impl From<Fault> for Refused {
    fn from(fault: Fault) -> Refused {
        Refused { fault, after: None }
    }
}
#[derive(Debug, PartialEq)]
pub enum Progress {
    Working(String),
    /// PEM: the certificate, and what stands between it and the authority.
    Issued(String),
    /// This order will never give one. The next try needs a new order.
    Failed(String),
}

/// Whether this can be the address of an authority: HTTPS, a host and a path.
pub fn is_address(url: &str) -> bool {
    http::parts(url).is_some()
}
/// One authority and our account there.
pub struct Client<'a> {
    pub wire: &'a dyn Wire,
    pub key: &'a dyn Key,
    pub directory: &'a str,
    /// A person has accepted the terms of this authority.
    pub agreed: bool,
}
/// What one call needs: read afresh each time.
struct Session {
    directory: Json,
    nonce: Option<String>,
    /// Our account by its address.
    account: String,
}
fn broken(text: impl Into<String>) -> Fault {
    Fault::new("Authority", text)
}
fn thumbprint(point: &[u8]) -> String {
    // Exactly these members in this order: RFC 7638.
    let (x, y) = (URL.encode(&point[1..33]), URL.encode(&point[33..65]));
    URL.encode(digest(&SHA256, format!(r#"{{"crv":"P-256","kty":"EC","x":"{x}","y":"{y}"}}"#).as_bytes()))
}
/// Text of the record for a token.
pub(crate) fn proof(token: &str, point: &[u8]) -> String {
    URL.encode(digest(&SHA256, answer(token, point).as_bytes()))
}
/// The answer on port 80 for a token. RFC 8555, section 8.1.
pub(crate) fn answer(token: &str, point: &[u8]) -> String {
    format!("{token}.{}", thumbprint(point))
}
fn wanted(way: Way, token: &str, point: &[u8]) -> String {
    if way == Way::Record { proof(token, point) } else { answer(token, point) }
}
/// Base64url as the RFC wants a token: it becomes a part of a path and of the configuration of a proxy.
fn plain(token: &str) -> Result<&str, Fault> {
    let good = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    let fits = (1..=200).contains(&token.len()) && token.bytes().all(good);
    fits.then_some(token).ok_or_else(|| broken("the authority sent a token that is none"))
}
fn problem(a: &Answer) -> (String, String) {
    let j: Json = serde_json::from_slice(&a.body).unwrap_or_default();
    let kind = j["type"].as_str().unwrap_or_default();
    let kind = kind.strip_prefix("urn:ietf:params:acme:error:").unwrap_or(kind).to_owned();
    // Somebody else wrote this text, so it is cut and kept on one line.
    let text = j["detail"].as_str().unwrap_or("no reason given").chars();
    (kind, text.filter(|c| !c.is_control()).take(500).collect())
}
fn text<'a>(j: &'a Json, k: &str) -> Result<&'a str, Fault> {
    j[k].as_str().ok_or_else(|| broken(format!("the authority left out `{k}`")))
}

impl Client<'_> {
    async fn point(&self) -> Result<Vec<u8>, Fault> {
        let p = self.key.public().await?;
        if p.len() == 65 { Ok(p) } else { Err(broken("the key of our account is of another kind")) }
    }
    async fn directory(&self) -> Result<Session, Refused> {
        let q = Ask { method: "GET", url: self.directory.into(), body: vec![], token: None };
        let a = self.wire.send(q).await.map_err(|e| broken(format!("{} : {e}", self.directory)))?;
        let j: Json = serde_json::from_slice(&a.body).unwrap_or_default();
        if a.status != 200 || !j["newOrder"].is_string() {
            let fault = broken(format!("{} gives no ACME directory ({})", self.directory, a.status));
            return Err(Refused { fault, after: a.retry_after });
        }
        Ok(Session { directory: j, nonce: a.nonce, account: String::new() })
    }
    async fn session(&self) -> Result<Session, Refused> {
        if !self.agreed {
            return Err(broken("nobody has accepted the terms of this authority").into());
        }
        let mut s = self.directory().await?;
        // With a known key this gives the account that exists. RFC 8555, section 7.3.1.
        let url = text(&s.directory, "newAccount")?.to_owned();
        let a = self.post(&mut s, &url, Some(json!({"termsOfServiceAgreed": true}))).await?;
        s.account = a.location.ok_or_else(|| broken("the authority names no account"))?;
        Ok(s)
    }
    /// `None`: only reads, which is a POST without content here.
    async fn post(&self, s: &mut Session, url: &str, body: Option<Json>) -> Result<Answer, Refused> {
        let payload = body.map_or_else(String::new, |b| URL.encode(b.to_string()));
        for round in 0.. {
            let nonce = match s.nonce.take() {
                Some(n) => n,
                None => {
                    let url = text(&s.directory, "newNonce")?.to_owned();
                    let a = self
                        .wire
                        .send(Ask { method: "HEAD", url, body: vec![], token: None })
                        .await
                        .map_err(broken)?;
                    a.nonce.ok_or_else(|| broken("the authority gives no nonce"))?
                }
            };
            let mut head = json!({"alg": "ES256", "nonce": nonce, "url": url});
            if s.account.is_empty() {
                let p = self.point().await?;
                let (x, y) = (URL.encode(&p[1..33]), URL.encode(&p[33..65]));
                head["jwk"] = json!({"kty": "EC", "crv": "P-256", "x": x, "y": y});
            } else {
                head["kid"] = json!(s.account);
            }
            let head = URL.encode(head.to_string());
            let signature = self.key.sign(format!("{head}.{payload}").into_bytes()).await?;
            let body = json!({"protected": head, "payload": payload, "signature": URL.encode(signature)});
            let q = Ask { method: "POST", url: url.into(), body: body.to_string().into_bytes(), token: None };
            let a = self.wire.send(q).await.map_err(|e| broken(format!("the authority: {e}")))?;
            s.nonce.clone_from(&a.nonce);
            if (200..300).contains(&a.status) {
                return Ok(a);
            }
            let (kind, why) = problem(&a);
            match kind.as_str() {
                // It happens to everybody now and then. RFC 8555, section 6.5.
                "badNonce" if round < 4 => {}
                "rateLimited" => {
                    let after = a.retry_after.unwrap_or(3600);
                    let fault = Fault::new("RateLimited", format!("{why}. Again in {after} s"));
                    return Err(Refused { fault, after: Some(after) });
                }
                "alreadyReplaced" => return Err(Fault::new("AlreadyReplaced", why).into()),
                "malformed" | "" if a.status == 404 => return Err(Fault::new("NotFound", why).into()),
                _ => {
                    let fault = broken(format!("the authority says {kind} ({}): {why}", a.status));
                    return Err(Refused { fault, after: a.retry_after });
                }
            }
        }
        unreachable!("the last round always returns")
    }
    async fn read(&self, s: &mut Session, url: &str) -> Result<Json, Refused> {
        let a = self.post(s, url, None).await?;
        let j = serde_json::from_slice(&a.body);
        Ok(j.map_err(|e| broken(format!("the authority sent no JSON: {e}")))?)
    }

    /// Asks for a certificate for one name. If the answer is lost, the next call makes another order,
    /// and the first one expires by itself.
    /// `replaces`: the chain that this one is to follow. An authority that knows it does not count the new one
    /// against its limits.
    pub async fn order(&self, name: &str, way: Way, replaces: Option<&str>) -> Result<Order, Refused> {
        let mut s = self.session().await?;
        let url = text(&s.directory, "newOrder")?.to_owned();
        let mut q = json!({"identifiers": [{"type": "dns", "value": name}]});
        let old = replaces.filter(|_| s.directory["renewalInfo"].is_string()).and_then(x509::id);
        if let Some(id) = old {
            q["replaces"] = json!(id);
        }
        let a = match self.post(&mut s, &url, Some(q.clone())).await {
            Err(r) if r.fault.code == "AlreadyReplaced" => {
                q.as_object_mut().map(|q| q.remove("replaces"));
                self.post(&mut s, &url, Some(q)).await?
            }
            r => r?,
        };
        let at = a.location.clone().ok_or_else(|| broken("the authority gives the order no address"))?;
        let j: Json = serde_json::from_slice(&a.body).unwrap_or_default();
        let (_, check) = self.check(&mut s, &j, way).await?;
        let token = plain(text(&check, "token")?)?;
        let terms = s.directory["meta"]["termsOfService"].as_str();
        Ok(Order {
            url: at,
            proof: wanted(way, token, &self.point().await?),
            token: (way == Way::Port80).then(|| token.to_owned()),
            terms: terms.map(|t| t.chars().filter(|c| !c.is_control()).take(500).collect()),
        })
    }
    /// When this certificate should be renewed. `None`: the authority says nothing about it. No account is needed.
    pub async fn window(&self, chain: &str) -> Result<Option<Window>, Refused> {
        let s = self.directory().await?;
        let Some((base, id)) = s.directory["renewalInfo"].as_str().zip(x509::id(chain)) else {
            return Ok(None);
        };
        let q = Ask {
            method: "GET",
            url: format!("{}/{id}", base.trim_end_matches('/')),
            body: vec![],
            token: None,
        };
        let a = self.wire.send(q).await.map_err(|e| broken(format!("the authority: {e}")))?;
        let j: Json = serde_json::from_slice(&a.body).unwrap_or_default();
        let time = |k: &str| {
            let t: jiff::Timestamp = j["suggestedWindow"][k].as_str()?.parse().ok()?;
            u64::try_from(t.as_millisecond()).ok()
        };
        match (a.status, time("start"), time("end")) {
            (200, Some(from), Some(until)) if from <= until => {
                Ok(Some(Window { from, until, after: a.retry_after.unwrap_or(21_600).saturating_mul(1000) }))
            }
            _ => {
                let fault = broken(format!("the authority gives no window for the renewal ({})", a.status));
                Err(Refused { fault, after: a.retry_after })
            }
        }
    }
    /// The one authorisation of an order, and its check of this kind.
    async fn check(&self, s: &mut Session, order: &Json, way: Way) -> Result<(Json, Json), Refused> {
        let url = order["authorizations"][0].as_str().ok_or_else(|| broken("the order has no checks"))?;
        let j = self.read(s, url).await?;
        let (kind, said) = match way {
            Way::Record => ("dns-01", "the authority offers no check through DNS"),
            Way::Port80 => ("http-01", "the authority offers no check through port 80"),
        };
        let one = j["challenges"].as_array().into_iter().flatten().find(|c| c["type"] == kind).cloned();
        let one = one.ok_or_else(|| broken(said))?;
        Ok((j, one))
    }

    /// Goes on with an order whose proof is published. `request` is DER.
    pub async fn advance(&self, order: &Order, request: &[u8]) -> Result<Progress, Refused> {
        let way = if order.token.is_some() { Way::Port80 } else { Way::Record };
        let mut s = self.session().await?;
        let start = tokio::time::Instant::now();
        let mut pause = Duration::from_secs(1);
        loop {
            let j = match self.read(&mut s, &order.url).await {
                Err(r) if r.fault.code == "NotFound" => {
                    return Ok(Progress::Failed("the authority no longer knows the order".into()));
                }
                r => r?,
            };
            let what = j["status"].as_str().unwrap_or_default().to_owned();
            match what.as_str() {
                "pending" => {
                    let (whole, one) = self.check(&mut s, &j, way).await?;
                    if whole["status"] == "invalid" {
                        return Ok(Progress::Failed(reason(&one)));
                    }
                    if one["status"] == "pending" {
                        // Another token than the one that we published: it would not fit.
                        if wanted(way, text(&one, "token")?, &self.point().await?) != order.proof {
                            return Ok(Progress::Failed("the authority asks for another proof now".into()));
                        }
                        let url = text(&one, "url")?.to_owned();
                        self.post(&mut s, &url, Some(json!({}))).await?;
                    }
                }
                "ready" => {
                    let url = text(&j, "finalize")?.to_owned();
                    self.post(&mut s, &url, Some(json!({"csr": URL.encode(request)}))).await?;
                }
                "processing" => {}
                "valid" => {
                    let url = text(&j, "certificate")?.to_owned();
                    let a = self.post(&mut s, &url, None).await?;
                    let chain = String::from_utf8(a.body).map_err(|_| broken("the chain is no text"))?;
                    return Ok(Progress::Issued(chain));
                }
                _ => {
                    let (_, one) = self.check(&mut s, &j, way).await?;
                    return Ok(Progress::Failed(reason(&one)));
                }
            }
            if start.elapsed() + pause > FOLLOW {
                return Ok(Progress::Working(format!("the authority works on it (`{what}`)")));
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(Duration::from_secs(5));
        }
    }
}
fn reason(check: &Json) -> String {
    let body = check["error"].to_string().into_bytes();
    let (kind, why) = problem(&Answer { body, ..Answer::default() });
    format!("the authority refused ({}): {why}", if kind.is_empty() { "unknown" } else { &kind })
}

#[cfg(test)]
mod tests;
