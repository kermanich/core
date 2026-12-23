//! Tokens that are right, and every way in which one can be wrong.
use crate::{oidc::*, provider::Key};
use ring::signature::RsaKeyPair;
use serde_json::{Value as Json, json};

const NOW: u64 = 1_800_000_000;
const ISSUER: &str = "https://id.example.com";
fn claims() -> Json {
    json!({"iss": ISSUER, "aud": "us", "sub": "42", "iat": NOW, "exp": NOW + 300, "nonce": "n", "groups": ["a", "b"]})
}
fn all(k: &[Json]) -> Keys {
    keys(json!({ "keys": k }).to_string().as_bytes()).unwrap()
}
fn test(token: &str, k: &Keys) -> Result<Claims, No> {
    check(token, k, &Expected { issuer: ISSUER, client: "us", nonce: Some("n"), now: NOW })
}
fn why(token: &str, k: &Keys) -> String {
    match test(token, k) {
        Err(No::Other(w)) => w,
        x => panic!("{x:?}"),
    }
}
/// `openssl` makes this key, because ring only signs with RSA. It lives as long as this test.
fn rsa() -> Key {
    let o = std::process::Command::new("openssl")
        .args(["genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048", "-outform", "DER"])
        .output()
        .expect("openssl is there");
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let k = RsaKeyPair::from_pkcs8(&o.stdout).or_else(|_| RsaKeyPair::from_der(&o.stdout));
    Key::Rsa(k.expect("a key"))
}

#[test]
fn a_good_token_says_who_it_is() {
    for k in [Key::curve(), rsa()] {
        let listed = all(&[k.public("one")]);
        let c = test(&k.sign("one", &claims()), &listed).unwrap();
        assert_eq!((c.subject.as_str(), c.list("groups")), ("42", Some(vec!["a".into(), "b".into()])));
        // Another key, or one byte more.
        assert_eq!(test(&Key::curve().sign("one", &claims()), &listed), Err(No::Key));
        let mut parts: Vec<String> = k.sign("one", &claims()).split('.').map(str::to_owned).collect();
        let other = k.sign("one", &json!({"sub": "1"}));
        parts[1] = other.split('.').nth(1).unwrap().into();
        assert_eq!(test(&parts.join("."), &listed), Err(No::Key));
        // The provider has new keys.
        assert_eq!(test(&k.sign("two", &claims()), &listed), Err(No::Key));
        assert_eq!(test(&k.sign("one", &claims()), &Keys::default()), Err(No::Key));
    }
}

#[test]
fn the_token_does_not_choose_how_it_is_checked() {
    let (rsa, curve) = (rsa(), Key::curve());
    let listed = all(&[rsa.public("one"), curve.public("two")]);
    for head in [
        json!({"alg": "none"}),
        json!({"alg": "HS256", "kid": "one"}),
        json!({"alg": "ES256", "kid": "one"}),
        json!({"kid": "one"}),
        json!({"alg": "RS256", "kid": "one", "crit": ["b64"]}),
    ] {
        assert!(test(&rsa.sign_as(&head, &claims()), &listed).is_err(), "{head}");
    }
    // Without a signature, and with a key of its own.
    let t = rsa.sign_as(&json!({"alg": "none"}), &claims());
    assert!(test(&t[..=t.rfind('.').unwrap()], &listed).is_err());
    let own = json!({"alg": "ES256", "jwk": Key::curve().public("x")});
    assert_eq!(test(&Key::curve().sign_as(&own, &claims()), &listed), Err(No::Key));
    // Keys that are not for this.
    let mut k = curve.public("two");
    k["use"] = "enc".into();
    assert_eq!(test(&curve.sign("two", &claims()), &all(&[k])), Err(No::Key));
    for t in ["", "a.b", "a.b.c.d", "..", "e30.e30.e30"] {
        assert!(test(t, &listed).is_err());
    }
}

#[test]
fn every_claim_counts() {
    let k = Key::curve();
    let listed = all(&[k.public("one")]);
    let with = |more: Json| {
        let mut c = claims();
        for (n, v) in more.as_object().unwrap() {
            match v.is_null() {
                true => drop(c.as_object_mut().unwrap().remove(n)),
                false => c[n] = v.clone(),
            }
        }
        k.sign("one", &c)
    };
    for (more, says) in [
        (json!({"iss": "https://id.example.com/"}), "another issuer"),
        (json!({"iss": "id.example.com"}), "another issuer"),
        (json!({"iss": null}), "another issuer"),
        (json!({"aud": "them"}), "another client"),
        (json!({"aud": null}), "another client"),
        (json!({"aud": ["us", "them"]}), "given to another"),
        (json!({"aud": ["us", "them"], "azp": "them"}), "given to another"),
        (json!({"azp": "them"}), "given to another"),
        (json!({"exp": NOW - 61}), "too old"),
        (json!({"exp": null}), "no `exp`"),
        (json!({"exp": "soon"}), "no `exp`"),
        (json!({"iat": null}), "no `iat`"),
        (json!({"iat": NOW + 120}), "future"),
        (json!({"iat": NOW - 3600}), "long ago"),
        (json!({"nbf": NOW + 120}), "future"),
        (json!({"nonce": "m"}), "another sign-in"),
        (json!({"nonce": null}), "another sign-in"),
        (json!({"sub": null}), "who it is"),
        (json!({"sub": ""}), "who it is"),
        (json!({"sub": 42}), "who it is"),
    ] {
        let w = why(&with(more.clone()), &listed);
        assert!(w.contains(says), "{more}: {w}");
    }
    for more in [
        json!({"aud": ["us", "them"], "azp": "us"}),
        json!({"exp": NOW - 30}),
        json!({"iat": NOW as f64 + 0.5}),
    ] {
        assert!(test(&with(more.clone()), &listed).is_ok(), "{more}");
    }
    // Only Google may leave out `https://`.
    let google = "https://accounts.google.com";
    let t = with(json!({"iss": "accounts.google.com"}));
    let want = |issuer| Expected { issuer, client: "us", nonce: Some("n"), now: NOW };
    assert!(check(&t, &listed, &want(google)).is_ok());
    assert!(check(&t, &listed, &want("https://accounts.google.com.example.com")).is_err());
    assert!(check(&t, &listed, &Expected { nonce: Some(""), ..want(google) }).is_err());
}

#[test]
fn what_a_provider_says_about_itself() {
    let good = json!({"issuer": ISSUER, "authorization_endpoint": "https://a.example/a", "token_endpoint": "https://a.example/t",
        "jwks_uri": "https://b.example/k"});
    let d = |more: Json, issuer: &str| {
        let mut g = good.clone();
        g.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        describe(issuer, g.to_string().as_bytes())
    };
    let p = d(json!({}), ISSUER).unwrap();
    assert!(!p.in_body && !p.groups && p.keys == "https://b.example/k");
    assert!(
        d(json!({"token_endpoint_auth_methods_supported": ["client_secret_post"]}), ISSUER).unwrap().in_body
    );
    assert!(d(json!({}), "https://evil.example").is_err());
    for bad in [
        json!({"token_endpoint": "http://a.example/t"}),
        json!({"jwks_uri": null}),
        json!({"authorization_endpoint": "javascript:x"}),
        json!({"code_challenge_methods_supported": ["plain"]}),
    ] {
        assert!(d(bad.clone(), ISSUER).is_err(), "{bad}");
    }
    assert!(describe(ISSUER, b"<html>").is_err());
    assert_eq!(description_of("https://x/y/"), "https://x/y/.well-known/openid-configuration");
    assert_eq!(form(&[("a", "b c&d"), ("e", "ü")]), "a=b%20c%26d&e=%C3%BC");
}
