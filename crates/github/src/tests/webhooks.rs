use crate::webhook::*;
use ring::hmac;

const SECRET: &[u8] = b"It's a Secret to Everybody";

fn signed(body: &[u8]) -> String {
    let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, SECRET), body);
    format!("sha256={}", tag.as_ref().iter().map(|b| format!("{b:02x}")).collect::<String>())
}
fn knock(d: &mut Door, body: &[u8], signature: &str, id: &str) -> Result<Knock, String> {
    let header = |n: &str| match n {
        "x-hub-signature-256" => Some(signature),
        "x-github-event" => Some("pull_request"),
        "x-github-delivery" => Some(id),
        _ => None,
    };
    d.knock(header, body).map_err(|f| f.code)
}
const BODY: &[u8] =
    br#"{"action":"opened","repository":{"full_name":"acme/shop"},"pull_request":{"number":7}}"#;

/// The example in GitHub's documentation.
#[test]
fn the_documented_signature() {
    let known = "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";
    assert_eq!(signed(b"Hello, World!"), known);
    let mut d = Door::new(SECRET).unwrap();
    // The signature is right, so only the content is complained about.
    assert_eq!(knock(&mut d, b"Hello, World!", known, "1"), Err("Unreadable".into()));
}

#[test]
fn only_signed_notices_count() {
    let mut d = Door::new(SECRET).unwrap();
    let good = signed(BODY);
    let hex = &good["sha256=".len()..];
    let mut flipped = good.clone().into_bytes();
    *flipped.last_mut().unwrap() ^= 1;
    let flipped = String::from_utf8(flipped).unwrap();
    for bad in ["", "sha256=", hex, &good[..70], &format!("sha1={hex}"), &flipped, &format!("{good}00")] {
        assert_eq!(knock(&mut d, BODY, bad, "1"), Err("BadSignature".into()), "{bad}");
    }
    let mut changed = BODY.to_vec();
    changed.push(b' ');
    assert_eq!(knock(&mut d, &changed, &good, "1"), Err("BadSignature".into()));
    // Without the check the same notice gets in, so the test above sees something.
    d.unchecked = true;
    assert!(knock(&mut d, BODY, "", "0").is_ok());
    d.unchecked = false;
    let look = Knock::Look {
        event: "pull_request".into(),
        repository: Some("acme/shop".parse().unwrap()),
        pull: Some(7),
    };
    // What was refused before did not use up the delivery ID.
    assert_eq!(knock(&mut d, BODY, &good, "1"), Ok(look));
    assert_eq!(knock(&mut d, BODY, &good, "1"), Ok(Knock::Again));
    assert!(matches!(knock(&mut d, BODY, &good, "2"), Ok(Knock::Look { .. })));
}

#[test]
fn size_secret_and_odd_content() {
    let mut d = Door::new(SECRET).unwrap();
    let large = vec![b' '; MAX_BODY + 1];
    assert_eq!(knock(&mut d, &large, &signed(&large), "1"), Err("TooLarge".into()));
    assert!(Door::new(b"").is_err() && Door::new(b"short").is_err());
    let ping = b"{\"zen\":\"x\"}";
    let nothing = Knock::Look { event: "pull_request".into(), repository: None, pull: None };
    assert_eq!(knock(&mut d, ping, &signed(ping), "1"), Ok(nothing.clone()));
    let odd = br#"{"repository":{"full_name":"../../x"}}"#;
    assert_eq!(knock(&mut d, odd, &signed(odd), "2"), Ok(nothing));
    assert_eq!(knock(&mut d, ping, &signed(ping), "a b"), Err("Unreadable".into()));
}
