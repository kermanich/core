use super::{sim::*, *};
use ring::hmac;

struct Mine(&'static str, &'static [u8], Algorithm);
impl Key for Mine {
    fn name(&self) -> &str {
        self.0
    }
    fn algorithm(&self) -> Algorithm {
        self.2
    }
    fn mac(&self, text: Vec<u8>) -> BoxFuture<'_, Result<Vec<u8>, Fault>> {
        let k = hmac::Key::new(hmac::HMAC_SHA256, self.1);
        Box::pin(async move { Ok(hmac::sign(&k, &text).as_ref().to_vec()) })
    }
}
const NOW: u64 = 1_800_000_000;
const NAME: &str = "_acme-challenge.example.com";
fn world() -> Servers {
    let s = Servers::new(|| NOW * 1000);
    s.zone("example.com");
    s.zone("proofs.example.net");
    s.key("proof", b"0123456789abcdef0123456789abcdef", &[NAME]);
    s
}
const KEY: Mine = Mine("proof", b"0123456789abcdef0123456789abcdef", Algorithm::Sha256);
fn at(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_text_comes_and_goes_and_others_stay() {
    let s = world();
    s.text(NAME, "of somebody else");
    for _ in 0..2 {
        change(
            &s,
            &KEY,
            at(FIRST),
            Change { zone: "example.com", name: NAME, text: "mine", there: true },
            NOW,
        )
        .await
        .unwrap();
    }
    assert_eq!(texts(&s, at(SECOND), NAME).await.unwrap(), ["mine", "of somebody else"]);
    for _ in 0..2 {
        change(
            &s,
            &KEY,
            at(FIRST),
            Change { zone: "Example.com.", name: NAME, text: "mine", there: false },
            NOW + 200,
        )
        .await
        .unwrap();
    }
    assert_eq!(texts(&s, at(FIRST), NAME).await.unwrap(), ["of somebody else"]);
    assert_eq!(texts(&s, at(FIRST), "x.example.com").await.unwrap(), [""; 0]);
}
#[tokio::test(start_paused = true)]
async fn why_a_change_is_refused() {
    let s = world();
    let other = Mine("proof", b"x", Algorithm::Sha256);
    let unknown = Mine("nobody", b"x", Algorithm::Sha256);
    let kind = Mine("proof", KEY.1, Algorithm::Sha512);
    for (key, name, zone, now, says) in [
        (&other, NAME, "example.com", NOW, "another one there"),
        (&unknown, NAME, "example.com", NOW, "does not know a key nobody"),
        (&kind, NAME, "example.com", NOW, "hmac-sha512"),
        (&KEY, NAME, "example.com", NOW + 400, "clock"),
        (&KEY, "www.example.com", "example.com", NOW, "may not do that"),
        (&KEY, "a.example.org", "example.org", NOW, "not the one for this zone"),
        (&KEY, "a.example.org", "example.com", NOW, "cannot be written into"),
    ] {
        let e =
            change(&s, key, at(FIRST), Change { zone, name, text: "t", there: true }, now).await.unwrap_err();
        assert!(e.text.contains(says), "{says}: {}", e.text);
    }
    assert_eq!(s.changes(), 0);
    s.away(true);
    assert!(
        change(&s, &KEY, at(FIRST), Change { zone: "example.com", name: NAME, text: "t", there: true }, NOW)
            .await
            .is_err()
    );
}
/// Says "done" without the key, or changes the answer on the way.
struct Liar(Servers, usize);
impl Net for Liar {
    fn ask<'a>(&'a self, server: SocketAddr, message: Vec<u8>) -> BoxFuture<'a, Result<Vec<u8>, String>> {
        Box::pin(async move {
            let q = Message::read(&message).unwrap();
            if self.1 == 0 {
                return Ok(wire::answers::answer(&q.without, false, 0, &[]));
            }
            let mut a = self.0.ask(server, message).await?;
            let n = a.len() - self.1;
            a[n] ^= 1;
            Ok(a)
        })
    }
}
#[tokio::test(start_paused = true)]
async fn only_the_holder_of_the_key_can_say_done() {
    // Any single bit in the signature record, and an answer without one.
    for n in 0..60 {
        let r = change(
            &Liar(world(), n),
            &KEY,
            at(FIRST),
            Change { zone: "example.com", name: NAME, text: "t", there: true },
            NOW,
        )
        .await;
        assert!(r.is_err(), "{n}");
    }
}
#[tokio::test(start_paused = true)]
async fn where_a_proof_belongs() {
    let s = world();
    let from = [at("192.0.2.9:53"), at(RESOLVER)];
    assert_eq!(end_of(&s, &from[1..], NAME).await.unwrap(), NAME);
    s.cname(NAME, "a.proofs.example.net");
    assert_eq!(end_of(&s, &from[1..], NAME).await.unwrap(), "a.proofs.example.net");
    s.cname("a.proofs.example.net", NAME);
    assert!(end_of(&s, &from[1..], NAME).await.unwrap_err().text.contains("on and on"));
    let all = servers(&s, &from[1..], "example.com").await.unwrap();
    assert_eq!(all.iter().map(|x| x.1.to_string()).collect::<Vec<_>>(), [FIRST, SECOND]);
    assert!(servers(&s, &from[1..], "www.example.com").await.is_err());
    // Asked for a zone that is not theirs.
    assert!(texts(&s, at(FIRST), "a.example.org").await.is_err());
}
/// Whatever arrives: no panic, and no circle.
#[test]
fn nonsense_is_read_with_bounds() {
    let good = wire::question(7, "a.example.com", wire::TXT).unwrap();
    let texts = [("a.example.com".to_owned(), wire::TXT, Data::Text("x".into()))];
    let good = wire::answers::answer(&good, true, 0, &texts);
    let m = Message::read(&good).unwrap();
    assert_eq!((m.records.len(), m.own, m.asked("A.example.com.", wire::TXT)), (1, true, true));
    for n in 0..good.len() {
        assert!(Message::read(&good[..n]).is_none(), "{n}");
        for x in 0..=255 {
            let mut b = good.clone();
            b[n] = x;
            let _ = Message::read(&b);
        }
    }
    let mut circle = good[..12].to_vec();
    circle.extend([0xc0, 12, 0, 16, 0, 1]);
    assert!(Message::read(&circle).is_none());
}
#[test]
fn reads_the_file_of_the_system() {
    let t = "# x\nsearch a\nnameserver 192.0.2.1\nnameserver 2001:db8::1\nnameserver x\noptions edns0\n";
    let all: Vec<String> = resolvers(t).iter().map(ToString::to_string).collect();
    assert_eq!(all, ["192.0.2.1:53", "[2001:db8::1]:53"]);
}
