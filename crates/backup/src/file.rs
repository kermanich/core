//! One backup is one encrypted file. Machines have only the public half of the recovery key, so a
//! stolen machine cannot read what it wrote before. They also have a key that shows where a backup comes
//! from (HPKE in its mode `Auth`), so whoever can only write to the place cannot put one of their own there.
//! It follows from the recovery key, and the recovery key does not follow from it.
//!
//! ```text
//! "KERMBAK2" | length u32, head as JSON | length u32, share of the key exchange | sealed file key, 48 bytes
//! | parts of 1 MiB, each with 16 bytes that prove it is whole. The last one is marked as the last
//! ```
//! Inside: (length u16, name | length u64, content)*. The split into parts is the STREAM construction
//! (Hoang, Reyhanitabar, Rogaway, Vizár 2015), as in age: a missing, moved or added part is noticed.
use hpke::{
    Deserializable, Kem as _, OpModeR, OpModeS, Serializable, aead::ChaCha20Poly1305, kdf::HkdfSha256,
    kem::X25519HkdfSha256,
};
use kermanich_proto::Fault;
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use zeroize::Zeroizing;

type Kem = X25519HkdfSha256;
const MAGIC: &[u8; 8] = b"KERMBAK2";
const INFO: &[u8] = b"kermanich backup 2";
const PART: usize = 1 << 20;
const TAG: usize = 16;
const LARGEST_HEAD: u32 = 64 << 10;

/// Readable without the key, and protected against changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    pub installation: String,
    /// The member that wrote it.
    pub member: String,
    pub revision: u64,
    /// Milliseconds since 1970.
    pub time: u64,
    /// Version of the programs.
    pub version: String,
    /// The recovery key that opens it.
    pub key: String,
}

fn bad(what: impl Into<String>) -> Fault {
    Fault::new("Backup", what)
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}
fn unhex(s: &str) -> Option<Zeroizing<Vec<u8>>> {
    let s: Zeroizing<String> =
        Zeroizing::new(s.chars().filter(|c| !c.is_whitespace() && *c != '-').collect());
    let mut out = Zeroizing::new(Vec::with_capacity(s.len() / 2));
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    for i in (0..s.len()).step_by(2) {
        out.push(u8::from_str_radix(&s[i..i + 2], 16).ok()?);
    }
    Some(out)
}
/// Two bytes that show a mistake in typing.
fn sum(b: &[u8]) -> [u8; 2] {
    let d = ring::digest::digest(&ring::digest::SHA256, b);
    [d.as_ref()[0], d.as_ref()[1]]
}

type Pair = (<Kem as hpke::Kem>::PrivateKey, <Kem as hpke::Kem>::PublicKey);
/// What a machine needs to write backups: the public half, and the secret key of origin.
#[derive(Clone)]
pub struct WriterKey {
    pub to: PublicKey,
    origin: Zeroizing<Vec<u8>>,
}
impl WriterKey {
    pub fn text(&self) -> Zeroizing<String> {
        Zeroizing::new(format!("{}-{}", self.to.text(), *Zeroizing::new(hex(&self.origin))))
    }
    pub fn read(s: &str) -> Result<WriterKey, Fault> {
        let wrong = || bad("this is not the key of a machine that writes backups");
        let (to, origin) = s.trim().rsplit_once('-').ok_or_else(wrong)?;
        let (to, origin) = (PublicKey::read(to)?, unhex(origin).filter(|o| o.len() == 32).ok_or_else(wrong)?);
        let k = WriterKey { to, origin };
        k.pair().map(|_| k)
    }
    fn pair(&self) -> Result<Pair, Fault> {
        let k = <Kem as hpke::Kem>::PrivateKey::from_bytes(&self.origin);
        let k = k.map_err(|_| bad("this is not the key of a machine that writes backups"))?;
        let public = Kem::sk_to_pk(&k);
        Ok((k, public))
    }
}
impl std::fmt::Debug for WriterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{} and the key of origin", self.to.text())
    }
}
impl PartialEq for WriterKey {
    fn eq(&self, o: &WriterKey) -> bool {
        self.to == o.to && self.origin == o.origin
    }
}
impl Eq for WriterKey {}

/// Says for whom a backup is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicKey([u8; 32]);
impl PublicKey {
    pub fn text(&self) -> String {
        format!("kermanich-backup-{}", hex(&self.0))
    }
    pub fn read(s: &str) -> Result<PublicKey, Fault> {
        let wrong =
            || bad("this is not the public half of a recovery key, which starts with `kermanich-backup-`");
        let b = unhex(s.trim().strip_prefix("kermanich-backup-").ok_or_else(wrong)?).ok_or_else(wrong)?;
        let b: [u8; 32] = b[..].try_into().map_err(|_| wrong())?;
        <Kem as hpke::Kem>::PublicKey::from_bytes(&b).map_err(|_| wrong())?;
        Ok(PublicKey(b))
    }
}
/// The half that a person keeps. 68 hex digits in groups of four, the last group for typing mistakes.
pub struct RecoveryKey(Zeroizing<Vec<u8>>);
impl RecoveryKey {
    pub fn fresh() -> Result<RecoveryKey, Fault> {
        let mut seed = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut *seed).map_err(|e| bad(format!("no random numbers: {e}")))?;
        let (private, _) = Kem::derive_keypair(&*seed);
        Ok(RecoveryKey(Zeroizing::new(private.to_bytes().to_vec())))
    }
    pub fn text(&self) -> Zeroizing<String> {
        let mut t = Zeroizing::new(String::with_capacity(96));
        for (i, pair) in self.0.iter().chain(&sum(&self.0)).enumerate() {
            if i > 0 && i % 2 == 0 {
                t.push('-');
            }
            t.push_str(&format!("{pair:02x}"));
        }
        t
    }
    pub fn read(s: &str) -> Result<RecoveryKey, Fault> {
        let wrong =
            || bad("this is not a recovery key. It has 17 groups of 4 characters, from 0 to 9 and a to f");
        let b = unhex(s.trim()).ok_or_else(wrong)?;
        let Some((key, end)) = b.split_at_checked(32).filter(|x| x.1.len() == 2) else { return Err(wrong()) };
        if sum(key) != end {
            return Err(bad("there is a mistake in the recovery key. Compare it group by group"));
        }
        <Kem as hpke::Kem>::PrivateKey::from_bytes(key).map_err(|_| wrong())?;
        Ok(RecoveryKey(Zeroizing::new(key.to_vec())))
    }
    pub fn public(&self) -> PublicKey {
        let k = <Kem as hpke::Kem>::PrivateKey::from_bytes(&self.0).expect("it was checked");
        PublicKey(Kem::sk_to_pk(&k).to_bytes().into())
    }
    fn origin(&self) -> Pair {
        let k = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &self.0);
        Kem::derive_keypair(ring::hmac::sign(&k, b"kermanich backup origin").as_ref())
    }
    pub fn writer(&self) -> WriterKey {
        WriterKey { to: self.public(), origin: Zeroizing::new(self.origin().0.to_bytes().to_vec()) }
    }
}

fn nonce(n: u64, last: bool) -> Nonce {
    let mut b = [0u8; 12];
    b[3..11].copy_from_slice(&n.to_be_bytes());
    b[11] = last as u8;
    Nonce::assume_unique_for_key(b)
}
fn cipher(key: &[u8]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, key).expect("32 bytes"))
}

pub struct Writer<W: Write> {
    out: W,
    key: LessSafeKey,
    part: Vec<u8>,
    n: u64,
}
impl<W: Write> Writer<W> {
    pub fn new(mut out: W, head: &Head, with: &WriterKey) -> Result<Writer<W>, Fault> {
        let no = |e: &dyn std::fmt::Display| bad(format!("the backup cannot be written: {e}"));
        let head = serde_json::to_vec(head).map_err(|e| no(&e))?;
        let mut key = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut *key).map_err(|e| no(&e))?;
        let public = <Kem as hpke::Kem>::PublicKey::from_bytes(&with.to.0).map_err(|e| no(&e))?;
        let (share, sealed) = hpke::single_shot_seal::<ChaCha20Poly1305, HkdfSha256, Kem>(
            &OpModeS::Auth(with.pair()?),
            &public,
            INFO,
            &*key,
            &head,
        )
        .map_err(|e| no(&e))?;
        let share = share.to_bytes();
        let start = [
            &MAGIC[..],
            &(head.len() as u32).to_le_bytes(),
            &head,
            &(share.len() as u32).to_le_bytes(),
            &share,
            &sealed,
        ]
        .concat();
        out.write_all(&start).map_err(|e| no(&e))?;
        Ok(Writer { out, key: cipher(&*key), part: Vec::with_capacity(PART + TAG), n: 0 })
    }
    fn flush_part(&mut self, last: bool) -> io::Result<()> {
        self.key
            .seal_in_place_append_tag(nonce(self.n, last), Aad::empty(), &mut self.part)
            .map_err(|_| io::Error::other("the part cannot be encrypted"))?;
        self.out.write_all(&self.part)?;
        self.part.clear();
        self.n += 1;
        Ok(())
    }
    fn put(&mut self, mut b: &[u8]) -> io::Result<()> {
        while !b.is_empty() {
            // Only when more follows, so that the last part is never written as an ordinary one.
            if self.part.len() == PART {
                self.flush_part(false)?;
            }
            let n = b.len().min(PART - self.part.len());
            self.part.extend_from_slice(&b[..n]);
            b = &b[n..];
        }
        Ok(())
    }
    /// Copies exactly `len` bytes. A source that is shorter is an error: half a file is no backup.
    pub fn add(&mut self, name: &str, len: u64, mut from: impl Read) -> Result<(), Fault> {
        let no = |e: &dyn std::fmt::Display| bad(format!("{name} cannot be written to the backup: {e}"));
        let size = u16::try_from(name.len()).map_err(|e| no(&e))?;
        self.put(&size.to_le_bytes())
            .and_then(|()| self.put(name.as_bytes()))
            .and_then(|()| self.put(&len.to_le_bytes()))
            .map_err(|e| no(&e))?;
        let (mut left, mut b) = (len, Zeroizing::new(vec![0; 64 << 10]));
        while left > 0 {
            let most = b.len().min(left as usize);
            match from.read(&mut b[..most]).map_err(|e| no(&e))? {
                0 => return Err(no(&"the file became shorter meanwhile")),
                n => {
                    self.put(&b[..n]).map_err(|e| no(&e))?;
                    left -= n as u64;
                }
            }
        }
        Ok(())
    }
    pub fn end(mut self) -> Result<W, Fault> {
        self.flush_part(true).map_err(|e| bad(format!("the backup cannot be finished: {e}")))?;
        Ok(self.out)
    }
}

/// The head of a file. It is proven only by `open`.
pub fn head(from: &mut impl Read) -> Result<Head, Fault> {
    start(from).and_then(|(_, h)| parse(&h))
}
fn parse(h: &[u8]) -> Result<Head, Fault> {
    serde_json::from_slice(h).map_err(|_| bad("the head of this backup cannot be read"))
}
fn start(from: &mut impl Read) -> Result<(u32, Vec<u8>), Fault> {
    let short = |e: io::Error| bad(format!("this backup is cut off at its start: {e}"));
    let mut magic = [0; 8];
    from.read_exact(&mut magic).map_err(short)?;
    if magic != *MAGIC {
        return Err(bad("this is no backup of kermanich, or one of a newer version"));
    }
    let mut n = [0; 4];
    from.read_exact(&mut n).map_err(short)?;
    let n = u32::from_le_bytes(n);
    if n > LARGEST_HEAD {
        return Err(bad("the head of this backup is damaged"));
    }
    let mut h = vec![0; n as usize];
    from.read_exact(&mut h).map_err(short)?;
    Ok((n, h))
}

/// Everything inside, in order. `each` gets a name, a size and the content. Nothing that it does counts
/// before this function has returned without a fault: only then the end was seen.
pub fn open(
    mut from: impl Read,
    key: &RecoveryKey,
    mut each: impl FnMut(&str, u64, &mut dyn Read) -> Result<(), Fault>,
) -> Result<Head, Fault> {
    let (_, head) = start(&mut from)?;
    let parsed = parse(&head)?;
    if parsed.key != key.public().text() {
        return Err(bad("this backup was made for another recovery key")
            .fix(format!("it needs the one whose public half is {}", parsed.key)));
    }
    let damaged = |_| {
        bad("the key inside this backup does not open. It is damaged, or no machine of this installation wrote it")
            .fix("do not use it, and look who can write to this place")
    };
    let cut = |e: io::Error| bad(format!("this backup is cut off: {e}"));
    let mut n = [0; 4];
    from.read_exact(&mut n).map_err(cut)?;
    if u32::from_le_bytes(n) != 32 {
        return Err(bad("the key inside this backup is damaged"));
    }
    let (mut share, mut sealed) = ([0; 32], [0; 48]);
    from.read_exact(&mut share).and_then(|()| from.read_exact(&mut sealed)).map_err(cut)?;
    let private = <Kem as hpke::Kem>::PrivateKey::from_bytes(&key.0).map_err(damaged)?;
    let share = <Kem as hpke::Kem>::EncappedKey::from_bytes(&share).map_err(damaged)?;
    let file_key = Zeroizing::new(
        hpke::single_shot_open::<ChaCha20Poly1305, HkdfSha256, Kem>(
            &OpModeR::Auth(key.origin().1),
            &private,
            &share,
            INFO,
            &sealed,
            &head,
        )
        .map_err(damaged)?,
    );
    let mut r =
        Reader { from, key: cipher(&file_key), next: vec![], plain: vec![], at: 0, n: 0, over: false };
    r.ahead().map_err(cut)?;
    let no = |e: io::Error| bad(format!("this backup cannot be read: {e}"));
    loop {
        let mut size = [0; 2];
        if r.read(&mut size[..1]).map_err(no)? == 0 {
            return Ok(parsed);
        }
        r.read_exact(&mut size[1..]).map_err(no)?;
        let mut name = vec![0; u16::from_le_bytes(size) as usize];
        let mut len = [0; 8];
        r.read_exact(&mut name).and_then(|()| r.read_exact(&mut len)).map_err(no)?;
        let name = String::from_utf8(name).map_err(|_| bad("a name in this backup cannot be read"))?;
        let len = u64::from_le_bytes(len);
        let mut content = (&mut r).take(len);
        each(&name, len, &mut content)?;
        // Whatever was not wanted is checked all the same.
        io::copy(&mut content, &mut io::sink()).map_err(no)?;
        if content.limit() != 0 {
            return Err(bad(format!("{name} is cut off in this backup")));
        }
    }
}
struct Reader<R: Read> {
    from: R,
    key: LessSafeKey,
    /// One part ahead, because only the end of the file says which one is the last.
    next: Vec<u8>,
    plain: Vec<u8>,
    at: usize,
    n: u64,
    over: bool,
}
impl<R: Read> Reader<R> {
    fn ahead(&mut self) -> io::Result<()> {
        self.next.clear();
        (&mut self.from).take((PART + TAG) as u64).read_to_end(&mut self.next)?;
        Ok(())
    }
}
impl<R: Read> Read for Reader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.at == self.plain.len() {
            if self.over {
                return Ok(0);
            }
            let mut now = std::mem::take(&mut self.next);
            self.ahead()?;
            let last = self.next.is_empty();
            let plain = self.key.open_in_place(nonce(self.n, last), Aad::empty(), &mut now);
            let len = plain
                .map_err(|_| io::Error::other(format!("part {} is damaged or missing", self.n + 1)))?
                .len();
            now.truncate(len);
            (self.plain, self.at, self.over) = (now, 0, last);
            self.n += 1;
        }
        let n = out.len().min(self.plain.len() - self.at);
        out[..n].copy_from_slice(&self.plain[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn h(k: &RecoveryKey) -> Head {
        let key = k.public().text();
        Head { installation: "a".into(), member: "m1".into(), revision: 7, time: 1, version: "0".into(), key }
    }
    fn file(k: &RecoveryKey, parts: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = Writer::new(vec![], &h(k), &k.writer()).unwrap();
        for (n, b) in parts {
            w.add(n, b.len() as u64, *b).unwrap();
        }
        w.end().unwrap()
    }
    fn all(b: &[u8], k: &RecoveryKey) -> Result<Vec<(String, Vec<u8>)>, Fault> {
        let mut l = vec![];
        open(b, k, |n, len, r| {
            let mut x = vec![];
            r.read_to_end(&mut x).map_err(|e| bad(e.to_string()))?;
            assert_eq!(x.len() as u64, len);
            l.push((n.to_owned(), x));
            Ok(())
        })?;
        Ok(l)
    }
    #[test]
    fn there_and_back_at_every_border() {
        let k = RecoveryKey::fresh().unwrap();
        for size in [0, 1, PART - 20, PART - 11, PART - 10, PART, PART + 1, 3 * PART - 11] {
            let big: Vec<u8> = (0..size).map(|i| (i * 7 + i / 251) as u8).collect();
            let parts = [("x", &big[..]), ("y/z", b"hi")];
            let got = all(&file(&k, &parts), &k).unwrap();
            assert!(got == parts.map(|(n, b)| (n.to_owned(), b.to_vec())), "{size}");
        }
        assert!(all(&file(&k, &[]), &k).unwrap().is_empty());
        let b = file(&k, &[("x", b"1")]);
        assert_eq!(head(&mut &b[..]).unwrap(), h(&k));
    }
    #[test]
    fn any_damage_is_noticed() {
        let k = RecoveryKey::fresh().unwrap();
        let big = vec![5u8; 2 * PART + 100];
        let b = file(&k, &[("x", &big)]);
        let r = fastrand::Rng::with_seed(3);
        let mut r = r;
        for _ in 0..60 {
            let mut x = b.clone();
            let i = r.usize(..x.len());
            x[i] ^= 1 << r.u8(..8);
            assert!(all(&x, &k).is_err(), "one bit at {i}");
            assert!(all(&b[..r.usize(..b.len())], &k).is_err(), "cut off");
        }
        // Cut exactly between two parts, where no part is damaged.
        let start = b.len() - (2 * PART + 100 + 11 + 3 * TAG);
        for n in 0..3 {
            assert!(all(&b[..start + n * (PART + TAG)], &k).is_err(), "{n} parts left");
        }
        // Two parts changed their places.
        let mut x = b.clone();
        x[start..start + 2 * (PART + TAG)].rotate_left(PART + TAG);
        assert!(all(&x, &k).is_err());
        let mut x = b.clone();
        x.push(0);
        assert!(all(&x, &k).is_err());
    }
    #[test]
    fn only_the_right_key_opens() {
        let (k, other) = (RecoveryKey::fresh().unwrap(), RecoveryKey::fresh().unwrap());
        let b = file(&k, &[("x", b"1")]);
        assert!(all(&b, &other).unwrap_err().text.contains("another recovery key"));
        let same = RecoveryKey::read(&k.text()).unwrap();
        assert_eq!(all(&b, &same).unwrap().len(), 1);
        assert_eq!(PublicKey::read(&k.public().text()).unwrap(), k.public());
    }
    /// Somebody who can only write to the place knows the public half from the head of any backup.
    #[test]
    fn a_backup_from_a_stranger_does_not_open() {
        let (k, stranger) = (RecoveryKey::fresh().unwrap(), RecoveryKey::fresh().unwrap());
        let planted = WriterKey { to: k.public(), origin: stranger.writer().origin };
        let mut w = Writer::new(vec![], &h(&k), &planted).unwrap();
        w.add("x", 1, &b"1"[..]).unwrap();
        let e = all(&w.end().unwrap(), &k).unwrap_err();
        assert!(e.text.contains("no machine of this installation"), "{}", e.text);
        let w = k.writer();
        assert_eq!(WriterKey::read(&w.text()).unwrap(), w);
        assert!(!format!("{w:?}").contains(&*hex(&w.origin)));
        assert!(WriterKey::read(&k.public().text()).is_err() && WriterKey::read("").is_err());
    }
    #[test]
    fn typing_mistakes() {
        let k = RecoveryKey::fresh().unwrap().text();
        assert_eq!(k.split('-').count(), 17);
        assert!(RecoveryKey::read(&k.replace('-', " ").to_uppercase()).is_ok());
        let c = if k.as_bytes()[0] == b'1' { "2" } else { "1" };
        assert!(RecoveryKey::read(&format!("{c}{}", &k[1..])).err().unwrap().text.contains("mistake"));
        for bad in ["", "abc", &k[1..], "kermanich-backup-00", "ä".repeat(34).as_str()] {
            assert!(RecoveryKey::read(bad).is_err(), "{bad}");
        }
    }
}
