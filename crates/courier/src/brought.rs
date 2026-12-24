//! A certificate that a person brought. Only the courier sees the key, so only it can say whether both belong together.
//! What is wrong is said without a word of the key.
//!
//! Prior art: Envoy v1.40.2 (`source/common/tls/context_impl.cc`) takes ECDSA with P-256, P-384 and P-521, and RSA from
//! 2048 bits, and refuses the whole listener for any other. So everything is found here, before a proxy hears of it.
use crate::{Courier, bao::Values, fields, refused};
use kermanich_model::Id;
use kermanich_proto::{Fault, secrets::*};
use rustls::{
    SignatureAlgorithm,
    crypto::ring::sign::any_supported_type,
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime, pem::PemObject},
    sign::CertifiedKey,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use webpki::{EndEntityCert, KeyUsage, anchor_from_trusted_cert};

fn bad(text: impl Into<String>) -> Fault {
    Fault::new("BadCertificate", text)
}
/// The chain, if a proxy can serve `name` with it now, which is so long after 1970.
pub fn check(v: &Values, name: &str, now: Duration) -> Result<String, Fault> {
    let one = |k: &str| {
        let found = v.iter().find(|x| x.0 == k).map(|x| &x.1);
        found.ok_or_else(|| bad(format!("the secret has no key `{k}`")))
    };
    let (chain, key) = (one(CERTIFICATE_CHAIN)?, one(CERTIFICATE_KEY)?);
    // The machines get the whole version.
    if let Some(other) = v.iter().find(|x| ![CERTIFICATE_CHAIN, CERTIFICATE_KEY].contains(&x.0.as_str())) {
        return Err(bad(format!("the secret also has `{}`, which would go to the machines too", other.0)));
    }
    let text = std::str::from_utf8(chain.reveal()).map_err(|_| bad("`tls.crt` is no text"))?;
    // It goes to the core and into files that others may read.
    if text.contains("PRIVATE KEY") {
        return Err(bad("there is a private key in `tls.crt`. It belongs into `tls.key` only"));
    }
    let certs: Result<Vec<_>, _> = CertificateDer::pem_slice_iter(text.as_bytes()).collect();
    let certs = certs.map_err(|_| bad("`tls.crt` cannot be read as PEM"))?;
    let first = certs.first().ok_or_else(|| bad("`tls.crt` has no certificate"))?;

    let key = PrivateKeyDer::from_pem_slice(key.reveal())
        .map_err(|_| bad("`tls.key` has no private key as PEM. A key with a password cannot be used"))?;
    let kinds = "ECDSA with P-256 or P-384, and RSA with 2048 to 4096 bits";
    let key = any_supported_type(&key).ok().filter(|k| k.algorithm() != SignatureAlgorithm::ED25519);
    let key = key.ok_or_else(|| bad(format!("a key of this kind cannot be used. These can: {kinds}")))?;
    CertifiedKey::new(certs.clone(), key)
        .keys_match()
        .map_err(|_| bad("`tls.key` does not belong to the first certificate in `tls.crt`"))?;

    let damaged = |_| bad("a certificate in `tls.crt` is damaged");
    let leaf = EndEntityCert::try_from(first).map_err(damaged)?;
    let host = ServerName::try_from(name).map_err(|_| bad(format!("{name} is no name")))?;
    leaf.verify_is_valid_for_subject_name(&host)
        .map_err(|_| bad(format!("the certificate is not for {name}")))?;
    for (n, pair) in certs.windows(2).enumerate() {
        let (a, b) = (EndEntityCert::try_from(&pair[0]), EndEntityCert::try_from(&pair[1]));
        if a.map_err(damaged)?.issuer() != b.map_err(damaged)?.subject() {
            let (n, m) = (n + 1, n + 2);
            let text = format!(
                "certificate {m} in `tls.crt` has not signed certificate {n}. The one for {name} is "
            );
            return Err(bad(text + "the first, then the one that signed it, and so on"));
        }
    }
    // One alone says nothing about who signed it. Its dates are looked at by the core.
    if let [_, between @ .., last] = &certs[..] {
        let last = [anchor_from_trusted_cert(last).map_err(damaged)?];
        let all = algorithms();
        leaf.verify_for_usage(
            &all,
            &last,
            between,
            UnixTime::since_unix_epoch(now),
            KeyUsage::server_auth(),
            None,
            None,
        )
        .map_err(|e| bad(format!("the chain in `tls.crt` is not good: {e}")))?;
    }
    Ok(text.to_owned())
}
fn algorithms() -> Vec<&'static dyn rustls::pki_types::SignatureVerificationAlgorithm> {
    // The other provider needs a C build with parts under the OpenSSL licence.
    #[allow(deprecated)]
    rustls::crypto::ring::default_provider().signature_verification_algorithms.all.to_vec()
}

impl Courier {
    pub(crate) async fn check_page(
        &self,
        uid: u32,
        what: &VersionRef,
        object: &Id,
        name: &str,
    ) -> Result<Reply, Fault> {
        if !self.placements()?.uses.iter().any(|(o, w)| o == object && w == what) {
            return Err(refused("this object may not use this version"));
        }
        let mut f = fields(what);
        f.extend([("object", object.to_string()), ("name", name.to_owned())]);
        self.log("CheckPage", uid, &f)?;
        let v = self.must_read(what).await?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        Ok(Reply::Page(check(&v, name, now)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{CertificateParams, IsCa, Issuer, KeyPair, date_time_ymd};

    const NOW: Duration = Duration::from_secs(1_800_000_000); // January 2027
    struct Made {
        leaf: String,
        between: String,
        key: String,
    }
    /// Signed by one that a root has signed.
    fn made(host: &str, until: i32, key: &KeyPair) -> Made {
        let ca = |name: &str| {
            let mut p = CertificateParams::default();
            p.distinguished_name.push(rcgen::DnType::CommonName, name);
            p.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
            (p.not_before, p.not_after) = (date_time_ymd(2026, 1, 1), date_time_ymd(2036, 1, 1));
            p
        };
        let (root, middle) = (KeyPair::generate().unwrap(), KeyPair::generate().unwrap());
        let root = Issuer::new(ca("root"), root);
        let between = ca("between").signed_by(&middle, &root).unwrap().pem();
        let middle = Issuer::new(ca("between"), middle);
        let mut p = CertificateParams::new(vec![host.to_owned()]).unwrap();
        (p.not_before, p.not_after) = (date_time_ymd(2026, 1, 1), date_time_ymd(until, 1, 1));
        Made { leaf: p.signed_by(key, &middle).unwrap().pem(), between, key: key.serialize_pem() }
    }
    fn secret(chain: &str, key: &str) -> Values {
        let one = |k: &str, t: &str| (k.to_owned(), Hidden::new(t.as_bytes().to_vec()));
        vec![one("tls.crt", chain), one("tls.key", key)]
    }
    #[test]
    fn a_good_one_and_what_can_be_wrong_with_it() {
        let key = KeyPair::generate().unwrap();
        let m = made("*.example.com", 2030, &key);
        let whole = format!("{}{}", m.leaf, m.between);
        let good = secret(&whole, &m.key);
        assert_eq!(check(&good, "shop.example.com", NOW).unwrap(), whole);
        check(&secret(&m.leaf, &m.key), "shop.example.com", NOW).unwrap();

        let other = made("*.example.com", 2030, &KeyPair::generate().unwrap());
        let p384 = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).unwrap();
        let p384 = made("shop.example.com", 2030, &p384);
        check(&secret(&p384.leaf, &p384.key), "shop.example.com", NOW).unwrap();
        let ed = made("shop.example.com", 2030, &KeyPair::generate_for(&rcgen::PKCS_ED25519).unwrap());
        let old = made("shop.example.com", 2027, &key);
        let mut more = secret(&whole, &m.key);
        more.push(("notes".into(), Hidden::new(b"x".to_vec())));
        for (v, name, says) in [
            (&good, "example.com", "is not for example.com"),
            (&good, "a.shop.example.com", "is not for a.shop"),
            (&secret(&whole, &other.key), "shop.example.com", "does not belong to the first"),
            (&secret(&format!("{}{}", m.between, m.leaf), &m.key), "shop.example.com", "does not belong"),
            (&secret(&format!("{}{}", m.leaf, other.leaf), &m.key), "shop.example.com", "certificate 2 in"),
            // The same name above, and another key.
            (
                &secret(&format!("{}{}", m.leaf, other.between), &m.key),
                "shop.example.com",
                "chain in `tls.crt`",
            ),
            (
                &secret(&format!("{}{}", old.leaf, old.between), &old.key),
                "shop.example.com",
                "chain in `tls.crt`",
            ),
            (&secret(&ed.leaf, &ed.key), "shop.example.com", "of this kind"),
            (&secret(&format!("{whole}{}", m.key), &m.key), "shop.example.com", "private key in `tls.crt`"),
            (&secret("", &m.key), "shop.example.com", "has no certificate"),
            (&secret(&whole, "x"), "shop.example.com", "no private key"),
            (&secret(&whole, &m.key)[..1].to_vec(), "shop.example.com", "no key `tls.key`"),
            (&more, "shop.example.com", "also has `notes`"),
        ] {
            let e = check(v, name, NOW).unwrap_err();
            assert!(e.code == "BadCertificate" && e.text.contains(says), "{says}: {}", e.text);
        }
    }
}
