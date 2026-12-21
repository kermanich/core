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
    let c = Client { wire: &a, key: &key, directory: DIRECTORY };
    let o = c.order("shop.example.com").await.unwrap();
    records.lock().unwrap().push(("_acme-challenge.shop.example.com".into(), o.proof.clone()));
    let (leaf_key, csr) = request("shop.example.com");
    let Progress::Issued(chain) = c.advance(&o, &csr).await.unwrap() else { panic!("not issued") };
    assert_eq!(chain.matches("BEGIN CERTIFICATE").count(), 2);
    let l = leaf(&chain).unwrap();
    assert_eq!(l.key, rcgen::PublicKeyData::der_bytes(&leaf_key));
    assert_eq!((l.until - l.from) / 3_600_000, 90 * 24 + 1);
    // Said again, it gives the same one. The account is the same as well.
    assert_eq!(c.advance(&o, &csr).await.unwrap(), Progress::Issued(chain));
    c.order("other.example.com").await.unwrap();
    assert_eq!(a.count(), (2, 1, 1));
}
#[tokio::test(start_paused = true)]
async fn a_wrong_record_ends_the_order_and_too_many_are_refused() {
    let (a, _) = world();
    let key = Mine::new();
    let c = Client { wire: &a, key: &key, directory: DIRECTORY };
    for _ in 0..5 {
        let o = c.order("shop.example.com").await.unwrap();
        let r = c.advance(&o, &[]).await.unwrap();
        assert!(matches!(&r, Progress::Failed(w) if w.contains("no TXT record")), "{r:?}");
    }
    let f = c.order("shop.example.com").await.unwrap_err();
    assert_eq!(f.code, "RateLimited", "{f:?}");
}
#[tokio::test(start_paused = true)]
async fn lost_answers_and_foreign_orders() {
    let (a, _) = world();
    let (key, other) = (Mine::new(), Mine::new());
    let c = Client { wire: &a, key: &key, directory: DIRECTORY };
    a.silent(1);
    assert_eq!(c.order("a.example.com").await.unwrap_err().code, "Authority");
    let o = c.order("a.example.com").await.unwrap();
    let d = Client { wire: &a, key: &other, directory: DIRECTORY };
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
