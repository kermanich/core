//! OpenID Connect, the part of a client: where the provider is, and whether what it signed is for us.
//! Nothing here talks to anybody.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::signature::{
    ECDSA_P256_SHA256_FIXED, RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents, UnparsedPublicKey,
};
use serde_json::{Map, Value as Json};

/// Clocks differ.
const SKEW_S: u64 = 60;
/// A token is made while the browser waits. An older one comes from somewhere else.
const OLDEST_S: u64 = 600;
const GOOGLE: &str = "https://accounts.google.com";

/// What the provider says about itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Provider {
    pub authorize: String,
    pub token: String,
    pub keys: String,
    /// The secret goes into the body, because the provider does not take it as a header.
    pub in_body: bool,
    /// It has a scope `groups`.
    pub groups: bool,
}
/// Where the description is.
pub fn description_of(issuer: &str) -> String {
    format!("{}/.well-known/openid-configuration", issuer.trim_end_matches('/'))
}
fn description(issuer: &str, body: &[u8]) -> Result<Json, String> {
    let j: Json = serde_json::from_slice(body).map_err(|_| "the description of the provider is no JSON")?;
    match j["issuer"].as_str() == Some(issuer) {
        true => Ok(j),
        false => Err(format!("it calls itself {}, not {issuer}", j["issuer"])),
    }
}
/// Every address has to be as safe as the one of the issuer.
fn address(issuer: &str, j: &Json, k: &str) -> Result<String, String> {
    let a = j[k].as_str().ok_or_else(|| format!("its description has no `{k}`"))?;
    let safe = a.starts_with("https://") || issuer.starts_with("http://");
    if !safe || a.contains('#') || a.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(format!("its `{k}` is no https:// address"));
    }
    Ok(a.to_owned())
}
/// Where the keys are of one that only signs tokens for jobs. Nobody signs in there.
pub fn describe_keys(issuer: &str, body: &[u8]) -> Result<String, String> {
    address(issuer, &description(issuer, body)?, "jwks_uri")
}
pub fn describe(issuer: &str, body: &[u8]) -> Result<Provider, String> {
    let j = description(issuer, body)?;
    let address = |k: &str| address(issuer, &j, k);
    let has = |k: &str, word: &str| j[k].as_array().map(|l| l.iter().any(|x| x.as_str() == Some(word)));
    if has("code_challenge_methods_supported", "S256") == Some(false) {
        return Err("it does not support PKCE with S256".into());
    }
    let methods = "token_endpoint_auth_methods_supported";
    Ok(Provider {
        authorize: address("authorization_endpoint")?,
        token: address("token_endpoint")?,
        keys: address("jwks_uri")?,
        in_body: has(methods, "client_secret_basic") == Some(false)
            && has(methods, "client_secret_post") == Some(true),
        groups: has("scopes_supported", "groups") == Some(true),
    })
}

/// For a form and for the query of an address.
pub fn form(fields: &[(&str, &str)]) -> String {
    fields.iter().map(|(k, v)| format!("{k}={}", escape(v))).collect::<Vec<_>>().join("&")
}
pub fn escape(t: &str) -> String {
    let one = |b: u8| match b {
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
        b => format!("%{b:02X}"),
    };
    t.bytes().map(one).collect()
}

/// The keys of the provider that can sign for us. Others are left out.
#[derive(Clone, Default)]
pub struct Keys(Vec<(Option<String>, Key)>);
#[derive(Clone)]
enum Key {
    Rsa {
        n: Vec<u8>,
        e: Vec<u8>,
    },
    /// P-256, as an uncompressed point.
    Curve(Vec<u8>),
}
pub fn keys(body: &[u8]) -> Result<Keys, String> {
    let j: Json = serde_json::from_slice(body).map_err(|_| "the keys of the provider are no JSON")?;
    let l = j["keys"].as_array().ok_or("the provider lists no keys")?;
    let one = |k: &Json| {
        let part = |n: &str| URL_SAFE_NO_PAD.decode(k[n].as_str()?).ok();
        if k["use"].as_str().is_some_and(|u| u != "sig") {
            return None;
        }
        let key = match (k["kty"].as_str()?, k["alg"].as_str()) {
            ("RSA", None | Some("RS256")) => Key::Rsa { n: part("n")?, e: part("e")? },
            ("EC", None | Some("ES256")) if k["crv"] == "P-256" => {
                let (x, y) = (part("x")?, part("y")?);
                (x.len() == 32 && y.len() == 32).then(|| Key::Curve([&[4][..], &x, &y].concat()))?
            }
            _ => return None,
        };
        Some((k["kid"].as_str().map(str::to_owned), key))
    };
    Ok(Keys(l.iter().take(100).filter_map(one).collect()))
}

/// Who somebody is, by a token that we have checked.
#[derive(Clone, Debug, PartialEq)]
pub struct Claims {
    pub subject: String,
    all: Map<String, Json>,
}
impl Claims {
    pub fn text(&self, claim: &str) -> Option<&str> {
        self.all.get(claim)?.as_str()
    }
    /// A number, which GitHub and GitLab write as text.
    pub fn number(&self, claim: &str) -> Option<u64> {
        match self.all.get(claim)? {
            Json::Number(n) => n.as_u64(),
            Json::String(s) => s.parse().ok(),
            _ => None,
        }
    }
    pub fn yes(&self, claim: &str) -> bool {
        self.all.get(claim) == Some(&Json::Bool(true))
    }
    /// A list of texts, or one text. `None`: the claim is missing or something else.
    pub fn list(&self, claim: &str) -> Option<Vec<String>> {
        match self.all.get(claim)? {
            Json::String(s) => Some(vec![s.clone()]),
            Json::Array(l) => l.iter().map(|x| x.as_str().map(str::to_owned)).collect(),
            _ => None,
        }
    }
}
pub struct Expected<'a> {
    pub issuer: &'a str,
    pub client: &'a str,
    /// `None`: the token is for a job, and no browser is on the way whose sign-in could be mixed up.
    pub nonce: Option<&'a str>,
    /// Seconds since 1970.
    pub now: u64,
}
#[derive(Debug, PartialEq)]
pub enum No {
    /// None of the keys that we know has signed it. The provider may have new ones.
    Key,
    Other(String),
}
fn no<T>(why: impl Into<String>) -> Result<T, No> {
    Err(No::Other(why.into()))
}
/// The signature first, then everything that the standard lists in section 3.1.3.7.
pub fn check(token: &str, keys: &Keys, want: &Expected) -> Result<Claims, No> {
    let parts: Vec<&str> = token.split('.').collect();
    let [head, body, signature] = parts[..] else { return no("it is no signed token") };
    let read = |p: &str| URL_SAFE_NO_PAD.decode(p).ok();
    let json = |p: &str| serde_json::from_slice::<Json>(&read(p)?).ok();
    let (Some(h), Some(signature)) = (json(head), read(signature)) else { return no("it is damaged") };
    if h.get("crit").is_some() {
        return no("it needs something that we do not know");
    }
    // The key decides how a signature is checked. The token only has to agree.
    let (kid, alg) = (h["kid"].as_str(), h["alg"].as_str());
    let said = format!("{head}.{body}");
    let good = |(id, k): &(Option<String>, Key)| {
        if kid.is_some() && id.is_some() && kid != id.as_deref() {
            return false;
        }
        match k {
            Key::Rsa { n, e } => {
                let k = RsaPublicKeyComponents { n, e };
                alg == Some("RS256")
                    && k.verify(&RSA_PKCS1_2048_8192_SHA256, said.as_bytes(), &signature).is_ok()
            }
            Key::Curve(p) => {
                let k = UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, p);
                alg == Some("ES256") && k.verify(said.as_bytes(), &signature).is_ok()
            }
        }
    };
    if !matches!(alg, Some("RS256" | "ES256")) {
        return no("it is signed in a way that we do not accept. RS256 and ES256 are");
    }
    if !keys.0.iter().any(good) {
        return Err(No::Key);
    }
    let Some(Json::Object(all)) = json(body) else { return no("it is damaged") };
    let text = |k: &str| all.get(k).and_then(Json::as_str);
    // Google leaves out `https://` sometimes. Nobody else may.
    let bare = want.issuer == GOOGLE && text("iss") == GOOGLE.strip_prefix("https://");
    if text("iss") != Some(want.issuer) && !bare {
        return no("it comes from another issuer");
    }
    let audience: Vec<&str> = match all.get("aud") {
        Some(Json::String(s)) => vec![s],
        Some(Json::Array(l)) => l.iter().filter_map(Json::as_str).collect(),
        _ => vec![],
    };
    if !audience.contains(&want.client) {
        return no("it is for another client");
    }
    let party = text("azp");
    if party.is_some_and(|p| p != want.client) || (audience.len() > 1 && party.is_none()) {
        return no("it was given to another client");
    }
    // Some providers write times with a fraction.
    let time = |k: &str| all.get(k).and_then(Json::as_f64).filter(|t| *t >= 0.0).map(|t| t as u64);
    let (Some(until), Some(made)) = (time("exp"), time("iat")) else {
        return no("it has no `exp` or no `iat`");
    };
    if until.saturating_add(SKEW_S) <= want.now {
        return no("it is too old. Is the clock of this machine right?");
    }
    let early = |t: u64| t > want.now + SKEW_S;
    if early(made) || time("nbf").is_some_and(early) {
        return no("it is from the future. Is the clock of this machine right?");
    }
    if made.saturating_add(OLDEST_S) < want.now {
        return no("it was made long ago");
    }
    if want.nonce.is_some_and(|n| n.is_empty() || text("nonce") != Some(n)) {
        return no("it belongs to another sign-in");
    }
    // The one of a job holds the names of its repository, branch and environment.
    let most = if want.nonce.is_some() { 255 } else { 2000 };
    match text("sub") {
        Some(s) if !s.is_empty() && s.len() <= most && !s.chars().any(char::is_control) => {
            Ok(Claims { subject: s.into(), all })
        }
        _ => no("it does not say who it is"),
    }
}
