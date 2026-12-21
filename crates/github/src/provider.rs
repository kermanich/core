//! A small OpenID Connect provider for tests. It believes whoever comes, and is strict with its client.
use crate::oidc::{escape, form};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use ring::{
    rand::SystemRandom,
    signature::{
        ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair, RSA_PKCS1_SHA256, RsaKeyPair,
        RsaPublicKeyComponents,
    },
};
use serde_json::{Value as Json, json};
use std::{collections::BTreeMap, sync::Mutex};

pub enum Key {
    Curve(EcdsaKeyPair),
    Rsa(RsaKeyPair),
}
impl Key {
    pub fn curve() -> Key {
        let rng = SystemRandom::new();
        let der = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        Key::Curve(EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, der.as_ref(), &rng).unwrap())
    }
    fn alg(&self) -> &'static str {
        match self {
            Key::Curve(_) => "ES256",
            Key::Rsa(_) => "RS256",
        }
    }
    pub fn public(&self, kid: &str) -> Json {
        let b = |b: &[u8]| URL_SAFE_NO_PAD.encode(b);
        match self {
            Key::Curve(k) => {
                let p = k.public_key().as_ref();
                json!({"kty": "EC", "crv": "P-256", "use": "sig", "kid": kid, "x": b(&p[1..33]), "y": b(&p[33..])})
            }
            Key::Rsa(k) => {
                let k = RsaPublicKeyComponents::<Vec<u8>>::from(k.public());
                json!({"kty": "RSA", "alg": "RS256", "use": "sig", "kid": kid, "n": b(&k.n), "e": b(&k.e)})
            }
        }
    }
    pub fn sign(&self, kid: &str, claims: &Json) -> String {
        self.sign_as(&json!({"alg": self.alg(), "kid": kid, "typ": "JWT"}), claims)
    }
    pub fn sign_as(&self, head: &Json, claims: &Json) -> String {
        let part = |j: &Json| URL_SAFE_NO_PAD.encode(j.to_string());
        let (said, rng) = (format!("{}.{}", part(head), part(claims)), SystemRandom::new());
        let signature = match self {
            Key::Curve(k) => k.sign(&rng, said.as_bytes()).unwrap().as_ref().to_vec(),
            Key::Rsa(k) => {
                let mut s = vec![0; k.public().modulus_len()];
                k.sign(&RSA_PKCS1_SHA256, &rng, said.as_bytes(), &mut s).unwrap();
                s
            }
        };
        format!("{said}.{}", URL_SAFE_NO_PAD.encode(signature))
    }
}
pub struct Answer {
    pub status: u16,
    /// Where a browser goes next.
    pub to: Option<String>,
    pub body: Vec<u8>,
}
fn answer(status: u16, j: &Json) -> Answer {
    Answer { status, to: None, body: j.to_string().into_bytes() }
}
pub struct State {
    pub kid: String,
    pub key: Key,
    /// Claims of whoever sits at the browser.
    pub person: Json,
    /// Put over the claims of every token, for tokens that are wrong.
    pub over: Json,
    codes: BTreeMap<String, (Json, String, String)>,
    /// Paths that were asked.
    pub asked: Vec<String>,
    pub down: bool,
}
pub struct Provider {
    pub issuer: String,
    client: String,
    secret: String,
    back: String,
    pub s: Mutex<State>,
}
/// The fields of a form or a query.
fn fields(t: &str) -> BTreeMap<String, String> {
    let read = |t: &str| {
        let (b, mut out, mut i) = (t.as_bytes(), vec![], 0);
        while i < b.len() {
            let hex =
                b.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
            match (b[i], hex) {
                (b'%', Some(x)) => {
                    out.push(x);
                    i += 3;
                }
                (b'+', _) => {
                    out.push(b' ');
                    i += 1;
                }
                (x, _) => {
                    out.push(x);
                    i += 1;
                }
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    };
    t.split('&').filter_map(|f| f.split_once('=')).map(|(k, v)| (read(k), read(v))).collect()
}
fn random() -> String {
    let mut b = [0; 16];
    ring::rand::SecureRandom::fill(&SystemRandom::new(), &mut b).unwrap();
    URL_SAFE_NO_PAD.encode(b)
}
impl Provider {
    /// `back` is the only address to which it sends a browser.
    pub fn new(issuer: &str, client: &str, secret: &str, back: &str) -> Provider {
        let s = State {
            kid: "one".into(),
            key: Key::curve(),
            person: json!({"sub": "1"}),
            over: json!({}),
            codes: BTreeMap::new(),
            asked: vec![],
            down: false,
        };
        Provider {
            issuer: issuer.into(),
            client: client.into(),
            secret: secret.into(),
            back: back.into(),
            s: Mutex::new(s),
        }
    }
    /// `url` with or without the issuer in front. `authorization` is that header.
    pub fn answer(&self, now_s: u64, url: &str, authorization: &str, body: &str) -> Answer {
        let path = url.strip_prefix(&self.issuer).unwrap_or(url);
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        let mut s = self.s.lock().unwrap();
        s.asked.push(path.into());
        if s.down {
            return answer(503, &json!({}));
        }
        let at = |p: &str| format!("{}{p}", self.issuer);
        match path {
            "/.well-known/openid-configuration" => answer(
                200,
                &json!({"issuer": self.issuer, "authorization_endpoint": at("/authorize"),
                    "token_endpoint": at("/token"), "jwks_uri": at("/keys"),
                    "code_challenge_methods_supported": ["S256"], "scopes_supported": ["openid", "groups"]}),
            ),
            "/keys" => answer(200, &json!({"keys": [s.key.public(&s.kid)]})),
            "/authorize" => {
                let q = fields(query);
                let is = |k: &str, v: &str| q.get(k).is_some_and(|x| x == v);
                let good = is("client_id", &self.client)
                    && is("redirect_uri", &self.back)
                    && is("response_type", "code")
                    && is("code_challenge_method", "S256");
                if !good || !q["scope"].split(' ').any(|x| x == "openid") {
                    return answer(400, &json!({"error": "invalid_request"}));
                }
                let mut claims = s.person.clone();
                claims["nonce"] = q["nonce"].as_str().into();
                let code = random();
                s.codes
                    .insert(code.clone(), (claims, q["code_challenge"].clone(), q["redirect_uri"].clone()));
                let to = form(&[("code", &code), ("state", &q["state"]), ("iss", &self.issuer)]);
                Answer { status: 302, to: Some(format!("{}?{to}", self.back)), body: vec![] }
            }
            "/token" => {
                let q = fields(body);
                let both = format!("{}:{}", escape(&self.client), escape(&self.secret));
                if authorization != format!("Basic {}", STANDARD.encode(both)) {
                    return answer(401, &json!({"error": "invalid_client"}));
                }
                // Once, also when the rest is wrong.
                let was = q.get("code").and_then(|c| s.codes.remove(c));
                let hash = |v: &String| {
                    let d = ring::digest::digest(&ring::digest::SHA256, v.as_bytes());
                    URL_SAFE_NO_PAD.encode(d)
                };
                let Some((mut claims, challenge, back)) = was else {
                    return answer(400, &json!({"error": "invalid_grant"}));
                };
                if q.get("code_verifier").map(hash) != Some(challenge) || q.get("redirect_uri") != Some(&back)
                {
                    return answer(400, &json!({"error": "invalid_grant"}));
                }
                let base = json!({"iss": self.issuer, "aud": self.client, "iat": now_s, "exp": now_s + 300});
                for (k, v) in base.as_object().unwrap().iter().chain(s.over.as_object().unwrap()) {
                    claims[k] = v.clone();
                }
                let token = s.key.sign(&s.kid, &claims);
                answer(200, &json!({"id_token": token, "access_token": random(), "token_type": "Bearer"}))
            }
            _ => answer(404, &json!({})),
        }
    }
}
