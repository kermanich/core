//! Key pairs for public certificates. They are made here and stay in OpenBao: the core gets the public half,
//! signatures and signing requests, and a node gets the key of a certificate in an envelope.
use crate::{Courier, Found, bao::Values, bao::odd, fields, refused};
use base64::{Engine, engine::general_purpose::STANDARD};
use kermanich_proto::{Fault, secrets::*};
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _},
};
use zeroize::Zeroizing;

fn name(p: KeyUse) -> &'static str {
    match p {
        KeyUse::Account => ACCOUNT_KEY,
        KeyUse::Certificate => CERTIFICATE_KEY,
    }
}
/// PEM, because Envoy reads the file as it is.
fn make() -> Result<Hidden, Fault> {
    let failed = |_| Fault::new("Internal", "no key can be made");
    let der = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
        .map_err(failed)?;
    let text = Zeroizing::new(STANDARD.encode(der.as_ref()));
    let mut out = Zeroizing::new(Vec::with_capacity(400));
    let kind = "PRIVATE KEY";
    out.extend(format!("-----BEGIN {kind}-----\n").bytes());
    for l in text.as_bytes().chunks(64) {
        out.extend_from_slice(l);
        out.push(b'\n');
    }
    out.extend(format!("-----END {kind}-----\n").bytes());
    Ok(Hidden::new(std::mem::take(&mut *out)))
}
/// The bytes of a key that `make` has written.
fn der(pem: &Hidden) -> Option<Zeroizing<Vec<u8>>> {
    let text = std::str::from_utf8(pem.reveal()).ok()?;
    let mut body = Zeroizing::new(String::with_capacity(text.len()));
    text.lines().filter(|l| !l.starts_with('-')).for_each(|l| body.push_str(l));
    STANDARD.decode(body.as_bytes()).ok().map(Zeroizing::new)
}
fn damaged() -> Fault {
    odd("the stored key is damaged")
}
fn pair(pem: &Hidden) -> Result<EcdsaKeyPair, Fault> {
    let der = der(pem).ok_or_else(damaged)?;
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, &SystemRandom::new())
        .map_err(|_| damaged())
}
/// The public half of a key that this module has made.
pub fn public(pem: &Hidden) -> Result<Vec<u8>, Fault> {
    Ok(pair(pem)?.public_key().as_ref().to_vec())
}
pub fn sign(pem: &Hidden, text: &[u8]) -> Result<Vec<u8>, Fault> {
    let s = pair(pem)?.sign(&SystemRandom::new(), text);
    Ok(s.map_err(|_| Fault::new("Internal", "the key cannot sign"))?.as_ref().to_vec())
}
pub fn request(pem: &Hidden, host: &str) -> Result<Vec<u8>, Fault> {
    let bad = |e: rcgen::Error| Fault::new("BadRequest", format!("no request can be made for {host}: {e}"));
    let key = der(pem).ok_or_else(damaged)?;
    let key = rcgen::KeyPair::try_from(key.as_slice()).map_err(|_| damaged())?;
    let mut p = rcgen::CertificateParams::new(vec![host.to_owned()]).map_err(bad)?;
    // An empty subject. The name stands where everybody reads it.
    p.distinguished_name = rcgen::DistinguishedName::new();
    Ok(p.serialize_request(&key).map_err(bad)?.der().to_vec())
}
fn one(v: &Values, p: KeyUse) -> Result<&Hidden, Fault> {
    let k = v.iter().find(|k| k.0 == name(p));
    k.map(|k| &k.1).ok_or_else(|| refused(&format!("this version holds no {}", name(p))))
}
/// A version with a fresh key, as `KeyPair` stores it. For tests of other crates as well.
pub fn fresh(p: KeyUse) -> Result<Vec<(String, Hidden)>, Fault> {
    Ok(vec![(name(p).to_owned(), make()?)])
}

impl Courier {
    pub(crate) async fn key_pair(&self, uid: u32, what: &VersionRef, p: KeyUse) -> Result<Reply, Fault> {
        for _ in 0..2 {
            match self.read(what).await? {
                Found::Values(v) => return Ok(Reply::Public(public(one(&v, p)?)?)),
                Found::Deleted => return Err(refused("this version was deleted. Make a new version")),
                Found::Nothing => {}
            }
            self.log("KeyPair", uid, &fields(what))?;
            // If somebody else was faster, their key counts, so it is read again in both cases.
            self.create(what, &fresh(p)?).await?;
        }
        Err(odd("OpenBao does not give back the key that it was to store").fix("kermanich doctor"))
    }
    pub(crate) async fn sign_as(&self, uid: u32, what: &VersionRef, text: &[u8]) -> Result<Reply, Fault> {
        let v = self.must_read(what).await?;
        let key = one(&v, KeyUse::Account)?;
        self.log("SignAs", uid, &fields(what))?;
        Ok(Reply::Signature(sign(key, text)?))
    }
    pub(crate) async fn signing_request(
        &self,
        uid: u32,
        what: &VersionRef,
        host: &str,
    ) -> Result<Reply, Fault> {
        let v = self.must_read(what).await?;
        let key = one(&v, KeyUse::Certificate)?;
        let mut f = fields(what);
        f.push(("name", host.to_owned()));
        self.log("SigningRequest", uid, &f)?;
        Ok(Reply::SigningRequest(request(key, host)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};

    #[test]
    fn a_key_signs_and_asks_for_its_certificate() {
        let k = make().unwrap();
        let point = public(&k).unwrap();
        assert_eq!((point.len(), point[0]), (65, 4));
        let s = sign(&k, b"text").unwrap();
        assert_eq!(s.len(), 64);
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &point).verify(b"text", &s).unwrap();
        let q = request(&k, "shop.example.com").unwrap();
        let has = |b: &[u8]| q.windows(b.len()).any(|w| w == b);
        assert!(has(b"shop.example.com") && has(&point));
        assert!(request(&k, "no n\u{e4}me").is_err());
    }
    #[test]
    fn a_key_has_one_use() {
        let v = fresh(KeyUse::Certificate).unwrap();
        assert!(one(&v, KeyUse::Certificate).is_ok());
        assert_eq!(one(&v, KeyUse::Account).unwrap_err().code, "NotAllowed");
    }
}
