use super::*;
use crate::sim::{Authority, DIRECTORY};
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _},
};
use std::sync::{Arc, Mutex};

struct Mine(EcdsaKeyPair);
impl Mine {
    fn new() -> Mine {
        let r = SystemRandom::new();
        let k = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &r).unwrap();
        Mine(EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, k.as_ref(), &r).unwrap())
    }
}
impl Key for Mine {
    fn public(&self) -> BoxFuture<'_, Result<Vec<u8>, Fault>> {
        Box::pin(async { Ok(self.0.public_key().as_ref().to_vec()) })
    }
    fn sign(&self, text: Vec<u8>) -> BoxFuture<'_, Result<Vec<u8>, Fault>> {
        Box::pin(async move { Ok(self.0.sign(&SystemRandom::new(), &text).unwrap().as_ref().to_vec()) })
    }
}
type Records = Arc<Mutex<Vec<(String, String)>>>;
fn world() -> (Authority, Records) {
    let (records, start) = (Records::default(), tokio::time::Instant::now());
    let r = records.clone();
    let dns = move |n: &str| r.lock().unwrap().iter().filter(|x| x.0 == n).map(|x| x.1.clone()).collect();
    (Authority::new(move || 1_790_000_000_000 + start.elapsed().as_millis() as u64, Arc::new(dns)), records)
}
fn request(name: &str) -> (rcgen::KeyPair, Vec<u8>) {
    let k = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let p = rcgen::CertificateParams::new(vec![name.into()]).unwrap();
    let der = p.serialize_request(&k).unwrap().der().to_vec();
    (k, der)
}

#[tokio::test(start_paused = true)]
async fn from_the_order_to_the_certificate() {
    let (a, records) = world();
    let key = Mine::new();
    let c = Client { wire: &a, key: &key, directory: DIRECTORY, agreed: true };
    let o = c.order("shop.example.com", Way::Record, None).await.unwrap();
    records.lock().unwrap().push(("_acme-challenge.shop.example.com".into(), o.proof.clone()));
    let (leaf_key, csr) = request("shop.example.com");
    let Progress::Issued(chain) = c.advance(&o, &csr).await.unwrap() else { panic!("not issued") };
    assert_eq!(chain.matches("BEGIN CERTIFICATE").count(), 2);
    let l = leaf(&chain).unwrap();
    assert_eq!(l.key, rcgen::PublicKeyData::der_bytes(&leaf_key));
    assert_eq!((l.until - l.from) / 3_600_000, 90 * 24 + 1);
    // Said again, it gives the same one. The account is the same as well.
    assert_eq!(c.advance(&o, &csr).await.unwrap(), Progress::Issued(chain));
    c.order("other.example.com", Way::Record, None).await.unwrap();
    assert_eq!(a.count(), (2, 1, 1));
}
#[tokio::test(start_paused = true)]
async fn a_wrong_record_ends_the_order_and_too_many_are_refused() {
    let (a, _) = world();
    let key = Mine::new();
    let c = Client { wire: &a, key: &key, directory: DIRECTORY, agreed: true };
    for _ in 0..5 {
        let o = c.order("shop.example.com", Way::Record, None).await.unwrap();
        let r = c.advance(&o, &[]).await.unwrap();
        assert!(matches!(&r, Progress::Failed(w) if w.contains("no TXT record")), "{r:?}");
    }
    let f = c.order("shop.example.com", Way::Record, None).await.unwrap_err();
    assert_eq!((f.fault.code.as_str(), f.after), ("RateLimited", Some(3600)), "{f:?}");
}
#[tokio::test(start_paused = true)]
async fn lost_answers_and_foreign_orders() {
    let (a, _) = world();
    let (key, other) = (Mine::new(), Mine::new());
    let c = Client { wire: &a, key: &key, directory: DIRECTORY, agreed: true };
    a.silent(1);
    assert_eq!(c.order("a.example.com", Way::Record, None).await.unwrap_err().fault.code, "Authority");
    let o = c.order("a.example.com", Way::Record, None).await.unwrap();
    let d = Client { wire: &a, key: &other, directory: DIRECTORY, agreed: true };
    assert!(matches!(d.advance(&o, &[]).await.unwrap(), Progress::Failed(_)));
    // With another key at the same address the proof would be another one.
    assert_ne!(proof("t", &key.public().await.unwrap()), proof("t", &other.public().await.unwrap()));
}
/// The example of RFC 7638, section 3.1, is for RSA. This one is made from the text of the same section.
#[test]
fn thumbprint_has_the_members_in_order() {
    let p = [vec![4u8], vec![1; 32], vec![2; 32]].concat();
    let j = format!(
        r#"{{"crv":"P-256","kty":"EC","x":"{}","y":"{}"}}"#,
        URL.encode([1u8; 32]),
        URL.encode([2u8; 32])
    );
    assert_eq!(thumbprint(&p), URL.encode(digest(&SHA256, j.as_bytes())));
}

#[tokio::test(start_paused = true)]
async fn port_80_and_the_next_certificate() {
    let (a, _) = world();
    let served: Records = Arc::default();
    let seen = served.clone();
    let a = a.with_port80(Arc::new(move |name, path| {
        let all = seen.lock().unwrap();
        let one = all.iter().find(|x| x.0 == format!("{name}{path}")).map(|x| x.1.clone());
        one.ok_or_else(|| "connection refused".into())
    }));
    let key = Mine::new();
    let c = Client { wire: &a, key: &key, directory: DIRECTORY, agreed: true };
    let (_, csr) = request("shop.example.com");
    let o = c.order("shop.example.com", Way::Port80, None).await.unwrap();
    assert_eq!(o.terms.as_deref(), Some("https://acme.test/terms.pdf"));
    let r = c.advance(&o, &csr).await.unwrap();
    assert!(matches!(&r, Progress::Failed(w) if w.contains("connection refused")), "{r:?}");

    let get = async |replaces: Option<&str>| {
        let o = c.order("shop.example.com", Way::Port80, replaces).await.unwrap();
        let at = format!("shop.example.com/.well-known/acme-challenge/{}", o.token.as_ref().unwrap());
        assert!(o.proof.starts_with(&format!("{}.", o.token.as_ref().unwrap())));
        served.lock().unwrap().push((at, o.proof.clone()));
        let Progress::Issued(chain) = c.advance(&o, &csr).await.unwrap() else { panic!("not issued") };
        chain
    };
    let chain = get(None).await;
    let l = leaf(&chain).unwrap();
    let w = c.window(&chain).await.unwrap().unwrap();
    assert!(l.from < w.from && w.from < w.until && w.until < l.until && w.after == 21_600_000, "{w:?}");
    get(Some(&chain)).await;
    assert_eq!(a.followed(), 1);
    // Said twice, the authority refuses the hint, and the order goes without it.
    get(Some(&chain)).await;
    assert_eq!((a.followed(), a.asked().1), (1, 0));

    // One that does not know about it, and one that nobody has agreed with.
    let mut b = a.other("other.test");
    b.windows = false;
    let at = b.directory();
    let d = Client { wire: &b, key: &key, directory: &at, agreed: true };
    assert_eq!(d.window(&chain).await.unwrap(), None);
    let d = Client { agreed: false, ..d };
    let f = d.order("shop.example.com", Way::Port80, None).await.unwrap_err();
    assert!(f.fault.text.contains("accepted the terms") && b.count() == (0, 0, 0));
    a.mad(true);
    assert!(c.order("shop.example.com", Way::Port80, None).await.is_err() && c.window(&chain).await.is_err());
}
/// It becomes a part of a path and of the configuration of a proxy.
#[test]
fn a_token_that_is_none() {
    for bad in ["", "a/b", "a b", "../x", "a\"b", &"a".repeat(201)] {
        assert!(plain(bad).is_err(), "{bad}");
    }
    assert!(plain("LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0").is_ok());
}
