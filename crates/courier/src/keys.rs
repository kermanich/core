//! Key pairs for public certificates. They are made here and stay in OpenBao: the core gets the public half,
//! signatures and signing requests, and a node gets the key of a certificate in an envelope.
use crate::{Courier, bao::Values, bao::odd, fields, refused};
use base64::{Engine, engine::general_purpose::STANDARD};
use kermanich_model::Id;
use kermanich_proto::{Fault, secrets::*};
use ring::{
    hmac,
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
pub(crate) fn make() -> Result<Hidden, Fault> {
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
pub(crate) fn rcgen_key(pem: &Hidden) -> Result<rcgen::KeyPair, Fault> {
    let key = der(pem).ok_or_else(damaged)?;
    rcgen::KeyPair::try_from(key.as_slice()).map_err(|_| damaged())
}
pub fn request(pem: &Hidden, host: &str) -> Result<Vec<u8>, Fault> {
    let bad = |e: rcgen::Error| Fault::new("BadRequest", format!("no request can be made for {host}: {e}"));
    let key = rcgen_key(pem)?;
    let mut p = rcgen::CertificateParams::new(vec![host.to_owned()]).map_err(bad)?;
    // An empty subject. The name stands where everybody reads it.
    p.distinguished_name = rcgen::DistinguishedName::new();
    Ok(p.serialize_request(&key).map_err(bad)?.der().to_vec())
}
pub(crate) fn one(v: &Values, p: KeyUse) -> Result<&Hidden, Fault> {
    let k = v.iter().find(|k| k.0 == name(p));
    k.map(|k| &k.1).ok_or_else(|| refused(&format!("this version holds no {}", name(p))))
}
/// A version with a fresh key, as `KeyPair` stores it. For tests of other crates as well.
pub fn fresh(p: KeyUse) -> Result<Vec<(String, Hidden)>, Fault> {
    Ok(vec![(name(p).to_owned(), make()?)])
}

/// HMAC with the value `key`, which is base64 as in the file of a name server.
pub fn mac(v: &Values, algorithm: &str, text: &[u8]) -> Result<Vec<u8>, Fault> {
    let algorithm = match algorithm {
        "hmac-sha256" => hmac::HMAC_SHA256,
        "hmac-sha384" => hmac::HMAC_SHA384,
        "hmac-sha512" => hmac::HMAC_SHA512,
        a => return Err(refused(&format!("{a} is not used here"))),
    };
    let key = v.iter().find(|x| x.0 == "key").ok_or_else(|| refused("this version has no value `key`"))?;
    let key = STANDARD.decode(key.1.reveal().trim_ascii()).map(Zeroizing::new);
    let key = key.ok().filter(|k| k.len() >= 16);
    let key = key.ok_or_else(|| refused("`key` is no base64 of 16 bytes or more"))?;
    Ok(hmac::sign(&hmac::Key::new(algorithm, &key), text).as_ref().to_vec())
}

impl Courier {
    pub(crate) async fn mac(
        &self,
        uid: u32,
        what: &VersionRef,
        object: &Id,
        algorithm: &str,
        text: &[u8],
    ) -> Result<Reply, Fault> {
        if !self.placements()?.uses.iter().any(|(o, w)| o == object && w == what) {
            return Err(refused("this object may not use this version"));
        }
        let mut f = fields(what);
        f.push(("object", object.to_string()));
        self.log("Mac", uid, &f)?;
        Ok(Reply::Mac(mac(&self.must_read(what).await?, algorithm, text)?))
    }
    pub(crate) async fn key_pair(&self, uid: u32, what: &VersionRef, p: KeyUse) -> Result<Reply, Fault> {
        let v = self.read_or_make(what, || {
            self.log("KeyPair", uid, &fields(what))?;
            fresh(p)
        });
        Ok(Reply::Public(public(one(&v.await?, p)?)?))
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
    /// RFC 4231, test case 1.
    #[test]
    fn a_name_server_knows_who_signed() {
        let v = |t: &str| vec![("key".to_owned(), Hidden::new(t.as_bytes().to_vec()))];
        let key = STANDARD.encode([0x0b; 20]) + "\n";
        let m = mac(&v(&key), "hmac-sha256", b"Hi There").unwrap();
        assert_eq!((m.len(), &m[..4]), (32, &[0xb0, 0x34, 0x4c, 0x61][..]));
        for (k, a) in [(key.as_str(), "hmac-sha1"), ("x!", "hmac-sha256"), ("c2hvcnQ=", "hmac-sha256")] {
            assert!(mac(&v(k), a, b"").is_err());
        }
    }
    #[test]
    fn a_key_has_one_use() {
        let v = fresh(KeyUse::Certificate).unwrap();
        assert!(one(&v, KeyUse::Certificate).is_ok());
        assert_eq!(one(&v, KeyUse::Account).unwrap_err().code, "NotAllowed");
    }
}
