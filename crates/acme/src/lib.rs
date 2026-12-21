//! Certificates from an authority that speaks ACME (RFC 8555), proved by a DNS record (DNS-01).
//!
//! No private key is here: `Key` signs elsewhere. Nothing is remembered here either. An order is an
//! address at the authority, and every call reads there how far it is, so any call can be repeated.
//!
//! Prior art: cert-manager, Apache-2.0, `815909b0`: `pkg/controller/acmeorders/sync.go` (the state of an
//! order is read again and never assumed), `pkg/controller/acmechallenges/sync.go` (the record is checked
//! before the authority is told). Read, not copied.
mod http;
#[cfg(any(test, feature = "sim"))]
pub mod sim;
mod x509;

pub use http::Https;
pub use x509::{Leaf, leaf};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as URL};
use kermanich_proto::{BoxFuture, Fault};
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
    /// What the TXT record `_acme-challenge.<name>` has to say.
    pub proof: String,
}
#[derive(Debug, PartialEq)]
pub enum Progress {
    Working(String),
    /// PEM: the certificate, and what stands between it and the authority.
    Issued(String),
    /// This order will never give one. The next try needs a new order.
    Failed(String),
}

/// One authority and our account there.
pub struct Client<'a> {
    pub wire: &'a dyn Wire,
    pub key: &'a dyn Key,
    pub directory: &'a str,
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
    URL.encode(digest(&SHA256, format!("{token}.{}", thumbprint(point)).as_bytes()))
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
    async fn session(&self) -> Result<Session, Fault> {
        let q = Ask { method: "GET", url: self.directory.into(), body: vec![] };
        let a = self.wire.send(q).await.map_err(|e| broken(format!("{} : {e}", self.directory)))?;
        let j: Json = serde_json::from_slice(&a.body).unwrap_or_default();
        if a.status != 200 || !j["newOrder"].is_string() {
            return Err(broken(format!("{} gives no ACME directory ({})", self.directory, a.status)));
        }
        let mut s = Session { directory: j, nonce: a.nonce, account: String::new() };
        // With a known key this gives the account that exists. RFC 8555, section 7.3.1.
        let url = text(&s.directory, "newAccount")?.to_owned();
        let a = self.post(&mut s, &url, Some(json!({"termsOfServiceAgreed": true}))).await?;
        s.account = a.location.ok_or_else(|| broken("the authority names no account"))?;
        Ok(s)
    }
    /// `None`: only reads, which is a POST without content here.
    async fn post(&self, s: &mut Session, url: &str, body: Option<Json>) -> Result<Answer, Fault> {
        let payload = body.map_or_else(String::new, |b| URL.encode(b.to_string()));
        for round in 0.. {
            let nonce = match s.nonce.take() {
                Some(n) => n,
                None => {
                    let url = text(&s.directory, "newNonce")?.to_owned();
                    let a =
                        self.wire.send(Ask { method: "HEAD", url, body: vec![] }).await.map_err(broken)?;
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
            let q = Ask { method: "POST", url: url.into(), body: body.to_string().into_bytes() };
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
                    return Err(Fault::new("RateLimited", format!("{why}. Again in {after} s")));
                }
                "malformed" | "" if a.status == 404 => return Err(Fault::new("NotFound", why)),
                _ => return Err(broken(format!("the authority says {kind} ({}): {why}", a.status))),
            }
        }
        unreachable!("the last round always returns")
    }
    async fn read(&self, s: &mut Session, url: &str) -> Result<Json, Fault> {
        let a = self.post(s, url, None).await?;
        serde_json::from_slice(&a.body).map_err(|e| broken(format!("the authority sent no JSON: {e}")))
    }

    /// Asks for a certificate for one name. If the answer is lost, the next call makes another order,
    /// and the first one expires by itself.
    pub async fn order(&self, name: &str) -> Result<Order, Fault> {
        let mut s = self.session().await?;
        let url = text(&s.directory, "newOrder")?.to_owned();
        let q = json!({"identifiers": [{"type": "dns", "value": name}]});
        let a = self.post(&mut s, &url, Some(q)).await?;
        let at = a.location.clone().ok_or_else(|| broken("the authority gives the order no address"))?;
        let j: Json = serde_json::from_slice(&a.body).unwrap_or_default();
        let (_, check) = self.check(&mut s, &j).await?;
        Ok(Order { url: at, proof: proof(text(&check, "token")?, &self.point().await?) })
    }
    /// The one authorisation of an order, and its DNS check.
    async fn check(&self, s: &mut Session, order: &Json) -> Result<(Json, Json), Fault> {
        let url = order["authorizations"][0].as_str().ok_or_else(|| broken("the order has no checks"))?;
        let j = self.read(s, url).await?;
        let all = j["challenges"].as_array().into_iter().flatten();
        let dns = all.into_iter().find(|c| c["type"] == "dns-01").cloned();
        let dns = dns.ok_or_else(|| broken("the authority offers no check through DNS"))?;
        Ok((j, dns))
    }

    /// Goes on with an order whose record is published. `request` is DER.
    pub async fn advance(&self, order: &Order, request: &[u8]) -> Result<Progress, Fault> {
        let mut s = self.session().await?;
        let start = tokio::time::Instant::now();
        let mut pause = Duration::from_secs(1);
        loop {
            let j = match self.read(&mut s, &order.url).await {
                Err(f) if f.code == "NotFound" => {
                    return Ok(Progress::Failed("the authority no longer knows the order".into()));
                }
                r => r?,
            };
            let what = j["status"].as_str().unwrap_or_default().to_owned();
            match what.as_str() {
                "pending" => {
                    let (whole, dns) = self.check(&mut s, &j).await?;
                    if whole["status"] == "invalid" {
                        return Ok(Progress::Failed(reason(&dns)));
                    }
                    if dns["status"] == "pending" {
                        // Another token than the one that we published: the record would not fit.
                        if proof(text(&dns, "token")?, &self.point().await?) != order.proof {
                            return Ok(Progress::Failed("the authority asks for another record now".into()));
                        }
                        let url = text(&dns, "url")?.to_owned();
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
                    let (_, dns) = self.check(&mut s, &j).await?;
                    return Ok(Progress::Failed(reason(&dns)));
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
