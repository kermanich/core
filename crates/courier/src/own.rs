//! The authority of the installation for web pages. It is another one than that for workloads: who trusts the one
//! must not have to trust the other.
//!
//! Its key is a secret that no person, no engine and no machine ever gets: its name has a `/`, which no other name of
//! a value may have, and `leaves` refuses it at every way out. A `pki` of OpenBao would not even show it to us, but
//! making one needs the root token, and setup destroys that.
//!
//! Prior art: Caddy `5e8b49ad` (`modules/caddypki/ca.go`) and mkcert `1c1dc4ed` make a root on each machine, and mkcert
//! says never to share its key. Here there is one for all machines, and none of them has the key.
use crate::{Courier, bao::Values, fields, keys, refused};
use kermanich_proto::{Fault, secrets::*};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, GeneralSubtree,
    IsCa, Issuer, KeyUsagePurpose, NameConstraints,
};
use std::time::{SystemTime, UNIX_EPOCH};
use time::{Duration, OffsetDateTime};

const KEY: &str = "root/key";
const CERTIFICATE: &str = "root/certificate";
const NAME: &str = "root/name";
const ONLY: &str = "root/only";
/// Whoever installs a root does not want to do it again soon.
const ROOT_DAYS: i64 = 3650;
/// Apple refuses more than 825 days, and nobody needs them: they are renewed by themselves.
const MOST_DAYS: u32 = 397;

fn value<'a>(v: &'a Values, k: &str) -> Option<&'a Hidden> {
    v.iter().find(|x| x.0 == k).map(|x| &x.1)
}
fn text(v: &Values, k: &str) -> Result<String, Fault> {
    let t = value(v, k).and_then(|x| std::str::from_utf8(x.reveal()).ok());
    t.map(str::to_owned).ok_or_else(|| refused("this version holds no authority"))
}
/// Asked before a version leaves for an engine or a machine.
pub fn leaves(v: &Values) -> Result<(), Fault> {
    match value(v, KEY) {
        Some(_) => Err(refused("the key of the authority never leaves the courier")),
        None => Ok(()),
    }
}
fn bad(e: rcgen::Error) -> Fault {
    Fault::new("BadRequest", format!("no certificate can be made: {e}"))
}
/// The same for the root itself and for signing with it.
fn root(name: &str) -> CertificateParams {
    let mut p = CertificateParams::default();
    p.distinguished_name = DistinguishedName::new();
    p.distinguished_name.push(DnType::CommonName, name);
    p.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    p.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    p
}
/// `only`: the names below which it counts. Empty: everywhere.
pub fn fresh(name: &str, only: &[String], now: OffsetDateTime) -> Result<Values, Fault> {
    let key = keys::make()?;
    let mut p = root(name);
    (p.not_before, p.not_after) = (now - Duration::days(1), now + Duration::days(ROOT_DAYS));
    if !only.is_empty() {
        let names = only.iter().map(|n| GeneralSubtree::DnsName(n.clone())).collect();
        p.name_constraints = Some(NameConstraints { permitted_subtrees: names, excluded_subtrees: vec![] });
    }
    let pem = p.self_signed(&keys::rcgen_key(&key)?).map_err(bad)?.pem();
    Ok(vec![
        (KEY.into(), key),
        (CERTIFICATE.into(), Hidden::new(pem.into_bytes())),
        (NAME.into(), Hidden::new(name.as_bytes().to_vec())),
        (ONLY.into(), Hidden::new(only.join(" ").into_bytes())),
    ])
}
/// A certificate for the key of a page.
pub fn sign(
    authority: &Values,
    key: &Hidden,
    hosts: &[String],
    days: u32,
    now: OffsetDateTime,
) -> Result<Issued, Fault> {
    let of_root = value(authority, KEY).ok_or_else(|| refused("this version holds no authority"))?;
    let issuer = Issuer::new(root(&text(authority, NAME)?), keys::rcgen_key(of_root)?);
    let mut p = CertificateParams::new(hosts.to_vec()).map_err(bad)?;
    p.distinguished_name = DistinguishedName::new();
    // Not longer than 64 characters (RFC 5280, `ub-common-name`). Everybody reads the other names.
    if let Some(h) = hosts.iter().find(|h| h.len() <= 64) {
        p.distinguished_name.push(DnType::CommonName, h);
    }
    p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    p.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    p.use_authority_key_identifier_extension = true;
    (p.not_before, p.not_after) =
        (now - Duration::hours(1), now + Duration::days(days.clamp(1, MOST_DAYS).into()));
    let ms = |t: OffsetDateTime| u64::try_from(t.unix_timestamp()).unwrap_or(0) * 1000;
    let (from, until) = (ms(p.not_before), ms(p.not_after));
    let chain = p.signed_by(&keys::rcgen_key(key)?, &issuer).map_err(bad)?.pem();
    Ok(Issued { chain, from, until })
}
fn now() -> OffsetDateTime {
    let s = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    OffsetDateTime::from_unix_timestamp(s as i64).unwrap_or(OffsetDateTime::UNIX_EPOCH)
}

impl Courier {
    /// Makes the authority with this version, once. The answer is always the one that is there.
    pub(crate) async fn page_authority(
        &self,
        uid: u32,
        what: &VersionRef,
        name: &str,
        only: &[String],
    ) -> Result<Reply, Fault> {
        let v = self.read_or_make(what, || {
            let mut f = fields(what);
            f.push(("only", only.join(" ")));
            self.log("Authority", uid, &f)?;
            fresh(name, only, now())
        });
        let v = v.await?;
        let only = text(&v, ONLY)?.split_whitespace().map(str::to_owned).collect();
        Ok(Reply::PageAuthority { root: text(&v, CERTIFICATE)?, only })
    }
    pub(crate) async fn sign_page(
        &self,
        uid: u32,
        authority: &VersionRef,
        what: &VersionRef,
        hosts: &[String],
        days: u32,
    ) -> Result<Reply, Fault> {
        if hosts.is_empty() || hosts.len() > 100 {
            return Err(Fault::new("BadRequest", "a certificate has 1 to 100 names"));
        }
        let (root, page) = (self.must_read(authority).await?, self.must_read(what).await?);
        let key = keys::one(&page, KeyUse::Certificate)?;
        let mut f = fields(what);
        f.push(("names", hosts.join(" ")));
        self.log("SignPage", uid, &f)?;
        Ok(Reply::Issued(sign(&root, key, hosts, days, now())?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::{
        RootCertStore,
        client::{WebPkiServerVerifier, danger::ServerCertVerifier},
        pki_types::{CertificateDer, ServerName, UnixTime, pem::PemObject},
    };
    use std::sync::Arc;

    /// As a browser looks at it that has this root.
    fn trusted(root: &Values, i: &Issued, host: &str, at: OffsetDateTime) -> bool {
        let der = |t: &str| CertificateDer::from_pem_slice(t.as_bytes()).unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(der(&text(root, CERTIFICATE).unwrap())).unwrap();
        // The other provider needs a C build with parts under the OpenSSL licence.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let v = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider).build().unwrap();
        let at = UnixTime::since_unix_epoch(std::time::Duration::from_secs(at.unix_timestamp() as u64));
        let name = ServerName::try_from(host.to_owned()).unwrap();
        v.verify_server_cert(&der(&i.chain), &[], &name, &[], at).is_ok()
    }
    #[test]
    fn a_browser_with_the_root_trusts_its_pages() {
        let t = now();
        let (root, other) = (fresh("a 1", &[], t).unwrap(), fresh("a 1", &[], t).unwrap());
        let page = keys::fresh(KeyUse::Certificate).unwrap();
        let hosts = ["shop.example.com".to_owned(), "*.lab.example.com".to_owned()];
        let i = sign(&root, &page[0].1, &hosts, 90, t).unwrap();
        assert!(trusted(&root, &i, "shop.example.com", t) && trusted(&root, &i, "x.lab.example.com", t));
        assert!(!trusted(&root, &i, "example.com", t), "another name");
        assert!(!trusted(&other, &i, "shop.example.com", t), "another root with the same name");
        assert!(!trusted(&root, &i, "shop.example.com", t + Duration::days(91)), "over");
        assert_eq!(i.until - i.from, (90 * 24 + 1) * 3_600_000);
        assert!(trusted(&root, &i, "shop.example.com", t - Duration::minutes(50)), "a clock that is late");
    }
    #[test]
    fn a_root_with_limits_counts_only_there() {
        let t = now();
        let root = fresh("a 2", &["example.com".into()], t).unwrap();
        let page = keys::fresh(KeyUse::Certificate).unwrap();
        for (host, good) in [("shop.example.com", true), ("example.com", true), ("bank.example.net", false)] {
            let i = sign(&root, &page[0].1, &[host.to_owned()], 90, t).unwrap();
            assert_eq!(trusted(&root, &i, host, t), good, "{host}");
        }
    }
    #[test]
    fn its_key_never_leaves() {
        let root = fresh("a 1", &[], now()).unwrap();
        assert_eq!(leaves(&root).unwrap_err().code, "NotAllowed");
        let page = keys::fresh(KeyUse::Certificate).unwrap();
        assert!(leaves(&page).is_ok());
        assert!(sign(&page, &page[0].1, &["a.example".into()], 90, now()).is_err(), "a page signs nothing");
        // Nobody can store a value under this name.
        assert!(crate::check_names([KEY.to_owned()].iter()).is_err());
    }
}
