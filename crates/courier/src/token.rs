//! Tokens: who a copy is, for one audience outside. A JWT with RS256 that is a JWT-SVID as well.
//!
//! OpenBao has the key and only signs. What is signed is decided here, from the placement table. The key is
//! named by its version each time, because OpenBao would sign with a new one before anybody knows it.
//!
//! Prior art, Kubernetes 1218fe6f: `pkg/serviceaccount/claims.go` (`Claims`): exactly the audiences that were
//! asked for, bound to the Pod and its node. Different: the subject is an ID that is never used again and not
//! a name, there is one audience, and no token lives longer than an hour.
use crate::{Courier, bao::odd, bootstrap, refused};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use kermanich_model::Id;
use kermanich_proto::{
    Fault,
    secrets::{Hidden, Placements, Reply, Token, TokenKey},
};
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

const LIVES: u64 = 3600;
const KEY: &str = "signing/keys/workload-token";

impl Courier {
    /// The name, the audience and the key come from the placement table.
    pub(crate) async fn token(&self, uid: u32, copy: &Id, node: &Id, audience: &str) -> Result<Reply, Fault> {
        let p: Placements = self.placements()?;
        let placed = p.copies.iter().find(|c| c.copy == *copy && c.node == *node);
        let placed = placed.filter(|c| c.audiences.iter().any(|a| a == audience));
        let Some((placed, who)) = placed.and_then(|c| Some((c, c.identity.as_ref()?))) else {
            return Err(refused("this copy has no token for this audience on this node"));
        };
        let issuer = p.tokens.as_ref().ok_or_else(|| {
            Fault::new("NoIssuer", "nobody has said under which address tokens are signed")
                .fix("kermanich identity issuer https://…")
        })?;
        let name = format!("spiffe://{}/w/{who}", bootstrap::trust_domain(&self.installation));
        let known = self.token_keys.lock().unwrap().get(&issuer.key).cloned();
        let key = match known {
            Some(k) => k,
            None => {
                let all = self.keys_for_tokens().await?;
                let k = all.into_iter().find(|k| k.version == issuer.key).ok_or_else(|| {
                    Fault::new("NoTokenKey", format!("OpenBao has no key {} for tokens", issuer.key))
                        .fix("kermanich identity")
                })?;
                self.token_keys.lock().unwrap().insert(k.version, k.id.clone());
                k.id
            }
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let mut id = [0u8; 16];
        getrandom::fill(&mut id).map_err(|_| Fault::new("Internal", "the system has no random numbers"))?;
        let id = URL_SAFE_NO_PAD.encode(id);
        let head = json!({"alg": "RS256", "kid": key, "typ": "JWT"});
        let claims = json!({
            "iss": issuer.address, "sub": name, "aud": audience, "iat": now, "nbf": now, "exp": now + LIVES,
            "jti": id, "kermanich": {"workload": placed.workload, "copy": copy.as_str(), "node": node.as_str()},
        });
        let part = |j: &Json| URL_SAFE_NO_PAD.encode(j.to_string());
        let text = format!("{}.{}", part(&head), part(&claims));
        let f = [
            ("copy", copy.to_string()),
            ("node", node.to_string()),
            ("name", name),
            ("audience", audience.to_owned()),
            ("key", issuer.key.to_string()),
            ("id", id),
        ];
        self.log("Token", uid, &f)?;
        let body = json!({"input": STANDARD.encode(&text), "key_version": issuer.key, "signature_algorithm": "pkcs1v15"});
        let body = Hidden::new(body.to_string().into_bytes());
        let a = self.with_token("POST", "signing/sign/workload-token/sha2-256", &body).await?;
        if !a.ok() {
            return Err(unable(a.status, &format!("OpenBao did not sign the token: {}", a.complaint())));
        }
        let a: Json = a.read()?;
        let begins = format!("vault:v{}:", issuer.key);
        let signature = a["data"]["signature"].as_str().and_then(|s| s.strip_prefix(&begins));
        let signature = signature.and_then(|s| STANDARD.decode(s).ok()).filter(|s| s.len() == 256);
        let signature = signature.ok_or_else(|| odd("OpenBao gave another signature than was asked for"))?;
        let jwt = format!("{text}.{}", URL_SAFE_NO_PAD.encode(signature));
        let jwt = Hidden::new(jwt.into_bytes());
        Ok(Reply::Token(Token { jwt, from: now * 1000, until: (now + LIVES) * 1000 }))
    }

    pub(crate) async fn keys_for_tokens(&self) -> Result<Vec<TokenKey>, Fault> {
        let a = self.with_token("GET", KEY, &Hidden::new(vec![])).await?;
        if !a.ok() {
            return Err(unable(a.status, &format!("OpenBao does not show its keys: {}", a.complaint())));
        }
        let a: Json = a.read()?;
        let all = a["data"]["keys"].as_object().ok_or_else(|| odd("OpenBao named no key for tokens"))?;
        let mut keys = all.iter().map(|(v, k)| read_key(v, k)).collect::<Result<Vec<_>, Fault>>()?;
        keys.sort_by_key(|k| k.version);
        Ok(keys)
    }
    pub(crate) async fn new_token_key(&self, uid: u32) -> Result<Reply, Fault> {
        self.log("NewTokenKey", uid, &[])?;
        self.change_key("rotate", json!({})).await?;
        Ok(Reply::TokenKeys(self.keys_for_tokens().await?))
    }
    /// Never the one that signs, whatever the question says.
    pub(crate) async fn drop_token_keys(&self, uid: u32, before: u32) -> Result<Reply, Fault> {
        let signs = self.placements()?.tokens.map(|t| t.key);
        if signs.is_none_or(|s| before > s) {
            return Err(refused("the key that signs, and newer ones, stay"));
        }
        self.log("DropTokenKeys", uid, &[("before", before.to_string())])?;
        self.change_key("config", json!({"min_decryption_version": before})).await?;
        Ok(Reply::TokenKeys(self.keys_for_tokens().await?))
    }
    async fn change_key(&self, what: &str, body: Json) -> Result<(), Fault> {
        let token = self.session.key.log_in(&self.bao, "keys").await.map_err(|_| too_old())?;
        let a = self.bao.json("POST", &format!("{KEY}/{what}"), Some(&token), &body).await?;
        if a.ok() { Ok(()) } else { Err(odd(format!("OpenBao did not change the key: {}", a.complaint()))) }
    }
}
fn too_old() -> Fault {
    Fault::new("NoTokenKey", "the OpenBao of this installation was set up before there were tokens")
        .fix("it needs a new installation, or a root token from three recovery shares")
}
/// Without the path or the right to it.
fn unable(status: u16, text: &str) -> Fault {
    if matches!(status, 403 | 404) { too_old() } else { odd(text) }
}

fn read_key(version: &str, k: &Json) -> Result<TokenKey, Fault> {
    let bad = || odd(format!("OpenBao gave a public key {version} that cannot be read"));
    let version = version.parse().map_err(|_| bad())?;
    let text: String = k["public_key"]
        .as_str()
        .ok_or_else(bad)?
        .lines()
        .filter(|l| !l.starts_with('-'))
        .map(str::trim)
        .collect();
    let der = STANDARD.decode(text).map_err(|_| bad())?;
    let (n, e) = rsa_numbers(&der).ok_or_else(bad)?;
    let (n, e) = (URL_SAFE_NO_PAD.encode(n), URL_SAFE_NO_PAD.encode(e));
    let made = k["creation_time"].as_str().and_then(milliseconds).ok_or_else(bad)?;
    // RFC 7638: these members, in this order, without a space.
    let id = Sha256::digest(format!(r#"{{"e":"{e}","kty":"RSA","n":"{n}"}}"#));
    Ok(TokenKey { version, id: URL_SAFE_NO_PAD.encode(id), n, e, made })
}
/// `SubjectPublicKeyInfo` of an RSA key: modulus and exponent without zeros in front.
fn rsa_numbers(der: &[u8]) -> Option<(&[u8], &[u8])> {
    /// Content of the first item, which must have this tag, and what follows it.
    fn item(b: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
        let (&t, b) = b.split_first()?;
        let (&l, mut b) = b.split_first()?;
        let mut size = usize::from(l);
        if l >= 0x80 {
            let (long, rest) =
                b.split_at_checked(usize::from(l & 0x7f)).filter(|x| (1..=2).contains(&x.0.len()))?;
            size = long.iter().fold(0, |n, x| n << 8 | usize::from(*x));
            b = rest;
        }
        (t == tag).then(|| b.split_at_checked(size))?
    }
    const RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
    let (all, end) = item(der, 0x30)?;
    let (kind, key) = item(all, 0x30)?;
    let (bits, more) = item(key, 0x03)?;
    let (key, tail) = item(bits.strip_prefix(&[0])?, 0x30)?;
    let (n, rest) = item(key, 0x02)?;
    let (e, last) = item(rest, 0x02)?;
    let whole = [end, more, tail, last].iter().all(|x| x.is_empty()) && item(kind, 0x06)?.0 == RSA;
    let plain = |b: &[u8]| b.iter().position(|x| *x != 0).map(|i| i..b.len());
    (whole).then_some((&n[plain(n)?], &e[plain(e)?]))
}
/// `2026-12-21T10:00:00.123456789Z` since 1970. OpenBao writes UTC, or an offset.
fn milliseconds(t: &str) -> Option<u64> {
    let n = |from: usize, to: usize| t.get(from..to)?.parse::<i64>().ok();
    let (y, m, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    // Days from the first of March, so that a leap day comes last.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    let days = y * 365 + y / 4 - y / 100 + y / 400 + (m * 153 + 2) / 5 + d - 1 - 719_468;
    let end = t.get(19..)?.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let away = match end {
        "Z" => 0,
        o => {
            let (h, m) = o.get(1..)?.split_once(':')?;
            let s = h.parse::<i64>().ok()? * 3600 + m.parse::<i64>().ok()? * 60;
            if o.starts_with('-') { -s } else { s }
        }
    };
    let s = days * 86_400 + n(11, 13)? * 3600 + n(14, 16)? * 60 + n(17, 19)? - away;
    u64::try_from(s * 1000).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn times() {
        assert_eq!(milliseconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(milliseconds("2000-02-29T12:00:01.5Z"), Some(951_825_601_000));
        assert_eq!(milliseconds("2026-12-21T17:47:00.123456789+01:00"), milliseconds("2026-12-21T16:47:00Z"));
        assert_eq!((milliseconds("yesterday"), milliseconds("2026-12-21T17:47:00")), (None, None));
    }
    #[test]
    fn only_an_rsa_key_is_read() {
        let mut der = vec![0x30, 28, 0x30, 13, 0x06, 9, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1, 5, 0];
        der.extend([0x03, 11, 0, 0x30, 8, 0x02, 3, 0, 0x81, 7, 0x02, 1, 3]);
        assert_eq!(rsa_numbers(&der), Some((&[0x81, 7][..], &[3][..])));
        for n in 0..der.len() {
            assert_eq!(rsa_numbers(&der[..n]), None, "{n}");
        }
        der[14] = 2;
        assert_eq!(rsa_numbers(&der), None);
    }
}
