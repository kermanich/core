//! A simulated authority, for tests. It checks what RFC 8555 makes an authority check: signature, nonce,
//! address, account, and the record. It is stricter than most: every fifth nonce is refused.
//!
//! Sources: RFC 8555, sections 6 (requests), 7.1.6 (states), 7.3 (accounts), 7.4 (orders), 8.3 (port 80), 8.4 (DNS),
//! RFC 9773 (when to renew), and the limits of Let's Encrypt (https://letsencrypt.org/docs/rate-limits/).
use crate::{
    Answer, Ask, Wire, answer, proof,
    x509::{self, element, elements},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as URL};
use kermanich_proto::BoxFuture;
use ring::signature::{ECDSA_P256_SHA256_ASN1, ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
use serde_json::{Value as Json, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

pub const DIRECTORY: &str = "https://acme.test/directory";
const HOUR: u64 = 3_600_000;
const DAY: u64 = 24 * HOUR;

/// Texts of the TXT records of a name, as the world sees them.
pub type Dns = Arc<dyn Fn(&str) -> Vec<String> + Send + Sync>;
/// What port 80 of a name answers to a path, as the world sees it. `Err`: nothing.
pub type Port80 = Arc<dyn Fn(&str, &str) -> Result<String, String> + Send + Sync>;
struct Order {
    name: String,
    account: String,
    token: String,
    /// When the authority began to look, and what it saw.
    looks: Option<u64>,
    wrong: Option<String>,
    done: Option<String>,
    /// Proved on port 80.
    port80: bool,
    made: u64,
    /// It follows another certificate, and then the limit for the same names does not count.
    replaces: Option<String>,
}
#[derive(Default)]
struct World {
    accounts: BTreeMap<String, Vec<u8>>,
    nonces: BTreeSet<String>,
    given: u64,
    orders: Vec<Order>,
    /// Name and time of every check that failed.
    failed: Vec<(String, u64)>,
    /// So many of the next requests get no answer.
    silent: u32,
    /// Requests of all kinds, and orders that it has refused because of a limit.
    asked: usize,
    limited: usize,
    /// It is away until then.
    away: u64,
    /// Answers nothing that anybody understands.
    mad: bool,
    /// From and until, for every certificate. `None`: from two thirds of its life on, for two days.
    window: Option<(u64, u64)>,
}
#[derive(Clone)]
pub struct Authority {
    world: Arc<Mutex<World>>,
    now: Arc<dyn Fn() -> u64 + Send + Sync>,
    dns: Dns,
    port80: Option<Port80>,
    /// How long its certificates are good.
    pub days: u64,
    /// `https://` and the host.
    base: String,
    /// It knows RFC 9773.
    pub windows: bool,
}
fn no(status: u16, kind: &str, why: &str) -> Answer {
    let j = json!({"type": format!("urn:ietf:params:acme:error:{kind}"), "detail": why});
    Answer { status, body: j.to_string().into_bytes(), ..Answer::default() }
}
fn yes(status: u16, j: &Json) -> Answer {
    Answer { status, body: j.to_string().into_bytes(), ..Answer::default() }
}
impl Authority {
    pub fn new(now: impl Fn() -> u64 + Send + Sync + 'static, dns: Dns) -> Authority {
        let base = DIRECTORY.trim_end_matches("/directory").to_owned();
        Authority {
            world: Arc::default(),
            now: Arc::new(now),
            dns,
            port80: None,
            days: 90,
            base,
            windows: true,
        }
    }
    /// Another one at this host, with its own memory.
    pub fn other(&self, host: &str) -> Authority {
        Authority { world: Arc::default(), base: format!("https://{host}"), ..self.clone() }
    }
    pub fn with_port80(mut self, p: Port80) -> Authority {
        self.port80 = Some(p);
        self
    }
    pub fn directory(&self) -> String {
        self.at("directory")
    }
    /// Whether this address is one of its own.
    pub fn has(&self, url: &str) -> bool {
        url.strip_prefix(&self.base).is_some_and(|r| r.starts_with('/'))
    }
    fn at(&self, path: &str) -> String {
        format!("{}/{path}", self.base)
    }
    /// Requests of all kinds, and orders refused because of a limit. The second is never more than 0 for a client
    /// that keeps to them.
    pub fn asked(&self) -> (usize, usize) {
        let w = self.world.lock().unwrap();
        (w.asked, w.limited)
    }
    /// When each order was made, with its name.
    pub fn orders(&self) -> Vec<(String, u64)> {
        self.world.lock().unwrap().orders.iter().map(|o| (o.name.clone(), o.made)).collect()
    }
    /// Orders that said which certificate they follow.
    pub fn followed(&self) -> usize {
        self.world.lock().unwrap().orders.iter().filter(|o| o.replaces.is_some()).count()
    }
    /// It answers nobody for so long.
    pub fn away(&self, ms: u64) {
        self.world.lock().unwrap().away = (self.now)() + ms;
    }
    pub fn mad(&self, on: bool) {
        self.world.lock().unwrap().mad = on;
    }
    pub fn window(&self, w: Option<(u64, u64)>) {
        self.world.lock().unwrap().window = w;
    }
    /// How many orders there were, how many of them gave a certificate, and how many accounts.
    pub fn count(&self) -> (usize, usize, usize) {
        let w = self.world.lock().unwrap();
        (w.orders.len(), w.orders.iter().filter(|o| o.done.is_some()).count(), w.accounts.len())
    }
    /// The next requests get no answer.
    pub fn silent(&self, n: u32) {
        self.world.lock().unwrap().silent = n;
    }

    fn answer(&self, q: &Ask) -> Result<Answer, String> {
        let mut w = self.world.lock().unwrap();
        w.asked += 1;
        if (self.now)() < w.away {
            return Err("nobody is there".into());
        }
        if w.mad {
            let body = b"<html>\x00 come back later".to_vec();
            return Ok(Answer { status: 200, nonce: Some("?".into()), body, ..Answer::default() });
        }
        if w.silent > 0 {
            w.silent -= 1;
            return Err("the connection was closed".into());
        }
        let mut a = if q.method == "POST" {
            self.post(&mut w, q)
        } else if q.url == self.directory() {
            let mut j = json!({
                "newNonce": self.at("nonce"), "newAccount": self.at("account"), "newOrder": self.at("order"),
                "meta": {"termsOfService": self.at("terms.pdf")},
            });
            if self.windows {
                j["renewalInfo"] = json!(self.at("renewal"));
            }
            yes(200, &j)
        } else if let Some(id) = q.url.strip_prefix(&self.at("renewal/")) {
            self.renewal(&w, id)
        } else {
            Answer { status: 200, ..Answer::default() }
        };
        w.given += 1;
        let nonce = format!("nonce-{}", w.given);
        // Some are old before they are used.
        if !w.given.is_multiple_of(5) {
            w.nonces.insert(nonce.clone());
        }
        a.nonce = Some(nonce);
        Ok(a)
    }
    fn post(&self, w: &mut World, q: &Ask) -> Answer {
        let now = (self.now)();
        let j: Json = serde_json::from_slice(&q.body).unwrap_or_default();
        let part = |k: &str| j[k].as_str().unwrap_or_default().to_owned();
        let open = |t: &str| URL.decode(t).unwrap_or_default();
        let head: Json = serde_json::from_slice(&open(&part("protected"))).unwrap_or_default();
        if head["url"] != json!(q.url) || head["alg"] != "ES256" {
            return no(400, "malformed", "the header does not fit the request");
        }
        if !w.nonces.remove(head["nonce"].as_str().unwrap_or_default()) {
            return no(400, "badNonce", "this nonce is not good");
        }
        let account = q.url == self.at("account");
        let (who, key) = if account {
            let c = |k: &str| open(head["jwk"][k].as_str().unwrap_or_default());
            let key = [vec![4], c("x"), c("y")].concat();
            let known = w.accounts.iter().find(|a| *a.1 == key).map(|a| a.0.clone());
            (known.unwrap_or_else(|| self.at(&format!("account/{}", w.accounts.len() + 1))), key)
        } else {
            let who = head["kid"].as_str().unwrap_or_default().to_owned();
            let Some(key) = w.accounts.get(&who).cloned() else {
                return no(400, "accountDoesNotExist", "who is that");
            };
            (who, key)
        };
        let text = format!("{}.{}", part("protected"), part("payload"));
        let signed = UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &key)
            .verify(text.as_bytes(), &open(&part("signature")));
        if signed.is_err() {
            return no(403, "unauthorized", "the signature is wrong");
        }
        let body: Json = serde_json::from_slice(&open(&part("payload"))).unwrap_or_default();
        if account {
            if body["termsOfServiceAgreed"] != true {
                return no(403, "userActionRequired", "the terms are not accepted");
            }
            let new = w.accounts.insert(who.clone(), key).is_none();
            let a = yes(if new { 201 } else { 200 }, &json!({"status": "valid"}));
            return Answer { location: Some(who), ..a };
        }
        if q.url == self.at("order") {
            let name = body["identifiers"][0]["value"].as_str().unwrap_or_default().to_owned();
            // Five failed checks for a name in an hour.
            if w.failed.iter().filter(|f| f.0 == name && now < f.1 + HOUR).count() >= 5 {
                w.limited += 1;
                let a = no(429, "rateLimited", "too many failed authorizations (5) for this name");
                return Answer { retry_after: Some(3600), ..a };
            }
            let replaces = body["replaces"].as_str().map(str::to_owned);
            if let Some(r) = &replaces {
                let known = |o: &&Order| o.done.as_ref().is_some_and(|c| x509::id(c).as_ref() == Some(r));
                if !w.orders.iter().any(|o| known(&o)) {
                    return no(404, "malformed", "that certificate is not known");
                }
                if w.orders.iter().any(|o| o.done.is_some() && o.replaces.as_ref() == Some(r)) {
                    return no(409, "alreadyReplaced", "that certificate has a successor");
                }
            }
            // Five certificates for the same names in seven days, and 300 orders in three hours.
            let same = |o: &&Order| o.name == name && o.done.is_some() && now < o.made + 7 * DAY;
            let recent = w.orders.iter().filter(|o| now < o.made + 3 * HOUR).count();
            if replaces.is_none() && w.orders.iter().filter(same).count() >= 5 || recent >= 300 {
                w.limited += 1;
                let a = no(429, "rateLimited", "too many certificates already issued for this name");
                return Answer { retry_after: Some(86_400), ..a };
            }
            let n = w.orders.len();
            let token = format!("token-{n}-0123456789");
            w.orders.push(Order {
                name,
                account: who,
                token,
                looks: None,
                wrong: None,
                done: None,
                port80: false,
                made: now,
                replaces,
            });
            let a = self.order(w, n, now);
            return Answer { status: 201, location: Some(self.at(&format!("order/{n}"))), ..a };
        }
        let rest = q.url.strip_prefix(&self.at("")).unwrap_or_default();
        let (what, n) = rest.split_once('/').unwrap_or_default();
        let n: usize = n.parse().unwrap_or(usize::MAX);
        if w.orders.get(n).is_none_or(|o| o.account != who) {
            return no(404, "malformed", "there is no such thing");
        }
        self.look(w, n, now);
        match what {
            "order" => self.order(w, n, now),
            "check" => self.check(w, n),
            "answer" | "answer80" => {
                w.orders[n].port80 = what == "answer80";
                w.orders[n].looks.get_or_insert(now);
                yes(200, &json!({"status": "processing"}))
            }
            "finalize" => {
                if self.status(&w.orders[n], now) != "ready" {
                    return no(403, "orderNotReady", "the name is not proved");
                }
                match self.issue(&w.orders[n].name, &open(body["csr"].as_str().unwrap_or_default()), now) {
                    Some(chain) => w.orders[n].done = Some(chain),
                    None => return no(400, "badCSR", "the request does not fit the order"),
                }
                self.order(w, n, now)
            }
            "certificate" => match &w.orders[n].done {
                Some(c) => Answer { status: 200, body: c.clone().into_bytes(), ..Answer::default() },
                None => no(404, "malformed", "there is no certificate"),
            },
            _ => no(404, "malformed", "there is no such thing"),
        }
    }
    /// Three seconds after it was told, it looks at the record, once.
    fn look(&self, w: &mut World, n: usize, now: u64) {
        let Some(o) = w.orders.get(n) else { return };
        if o.wrong.is_some() || o.done.is_some() || o.looks.is_none_or(|t| now < t + 3000) {
            return;
        }
        let (key, name) = (&w.accounts[&o.account], o.name.clone());
        let wrong = if o.port80 {
            let path = format!("/.well-known/acme-challenge/{}", o.token);
            match self.port80.as_ref().map(|p| p(&name, &path)) {
                None => "nobody answers".into(),
                Some(Err(why)) => why,
                Some(Ok(t)) if t == answer(&o.token, key) => String::new(),
                Some(Ok(_)) => "another answer on port 80 than the right one".into(),
            }
        } else {
            let found = (self.dns)(&format!("_acme-challenge.{}", name.trim_start_matches("*.")));
            match found.contains(&proof(&o.token, key)) {
                true => String::new(),
                false => format!("no TXT record with the right text, but {} others", found.len()),
            }
        };
        if !wrong.is_empty() {
            w.failed.push((name, now));
        }
        w.orders[n].wrong = Some(wrong);
    }
    fn status(&self, o: &Order, _: u64) -> &'static str {
        match (&o.done, &o.wrong) {
            (Some(_), _) => "valid",
            (_, None) => "pending",
            (_, Some(w)) if w.is_empty() => "ready",
            _ => "invalid",
        }
    }
    fn order(&self, w: &World, n: usize, now: u64) -> Answer {
        let o = &w.orders[n];
        let mut j = json!({
            "status": self.status(o, now), "authorizations": [self.at(&format!("check/{n}"))],
            "finalize": self.at(&format!("finalize/{n}")),
        });
        if o.done.is_some() {
            j["certificate"] = json!(self.at(&format!("certificate/{n}")));
        }
        yes(200, &j)
    }
    fn check(&self, w: &World, n: usize) -> Answer {
        let o = &w.orders[n];
        let (whole, one) = match &o.wrong {
            None if o.looks.is_some() => ("pending", "processing"),
            None => ("pending", "pending"),
            Some(w) if w.is_empty() => ("valid", "valid"),
            Some(_) => ("invalid", "invalid"),
        };
        let mut c = json!({"type": "dns-01", "url": self.at(&format!("answer/{n}")), "token": o.token, "status": one});
        let mut other = json!({"type": "http-01", "url": self.at(&format!("answer80/{n}")), "token": o.token, "status": one});
        if let Some(why) = o.wrong.as_ref().filter(|w| !w.is_empty()) {
            let one = if o.port80 { &mut other } else { &mut c };
            one["error"] = json!({"type": "urn:ietf:params:acme:error:unauthorized", "detail": why});
        }
        yes(200, &json!({"status": whole, "challenges": [other, c]}))
    }
    fn renewal(&self, w: &World, id: &str) -> Answer {
        let known = |o: &&Order| o.done.as_ref().is_some_and(|c| x509::id(c).as_deref() == Some(id));
        let Some(o) = w.orders.iter().find(known) else {
            return no(404, "malformed", "that certificate is not known");
        };
        let l = x509::leaf(o.done.as_ref().expect("just looked")).expect("made here");
        let first = l.until - (l.until - l.from) / 3;
        let (from, until) = w.window.unwrap_or((first, first + 2 * DAY));
        let time = |ms: u64| jiff::Timestamp::from_millisecond(ms as i64).unwrap_or_default().to_string();
        let a = yes(200, &json!({"suggestedWindow": {"start": time(from), "end": time(until)}}));
        Answer { retry_after: Some(21_600), ..a }
    }
    /// A certificate for the key of the request, if the request is what it should be.
    fn issue(&self, name: &str, request: &[u8], now: u64) -> Option<String> {
        let whole = element(request)?.1;
        let (_, info, signed, _) = element(whole)?;
        let all = elements(whole)?;
        let key = elements(elements(info)?.get(2)?.1)?.get(1)?.1.get(1..)?.to_vec();
        let signature = all.get(2)?.1.get(1..)?;
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, &key).verify(signed, signature).ok()?;
        request.windows(name.len()).any(|w| w == name.as_bytes()).then_some(())?;

        let time = |ms: u64| time::OffsetDateTime::from_unix_timestamp((ms / 1000) as i64).ok();
        let mut ca = rcgen::CertificateParams::default();
        ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Constrained(0));
        ca.distinguished_name.push(rcgen::DnType::CommonName, "simulated authority");
        let ca_key = rcgen::KeyPair::generate().ok()?;
        let above = ca.self_signed(&ca_key).ok()?.pem();
        let mut p = rcgen::CertificateParams::new(vec![name.to_owned()]).ok()?;
        // Let's Encrypt dates them one hour back.
        p.not_before = time(now.saturating_sub(HOUR))?;
        p.not_after = time(now + self.days * DAY)?;
        p.use_authority_key_identifier_extension = true;
        let leaf = p.signed_by(&Point(key), &rcgen::Issuer::new(ca, ca_key)).ok()?;
        Some(format!("{}\n{above}", leaf.pem()))
    }
}
struct Point(Vec<u8>);
impl rcgen::PublicKeyData for Point {
    fn der_bytes(&self) -> &[u8] {
        &self.0
    }
    fn algorithm(&self) -> &'static rcgen::SignatureAlgorithm {
        &rcgen::PKCS_ECDSA_P256_SHA256
    }
}
impl Wire for Authority {
    fn send(&self, q: Ask) -> BoxFuture<'_, Result<Answer, String>> {
        Box::pin(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            self.answer(&q)
        })
    }
}
