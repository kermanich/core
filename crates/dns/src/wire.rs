//! The bytes of a message. Everything that comes from outside is read with bounds.
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

pub const A: u16 = 1;
pub const NS: u16 = 2;
pub const CNAME: u16 = 5;
pub const SOA: u16 = 6;
pub const TXT: u16 = 16;
pub const AAAA: u16 = 28;
const TSIG: u16 = 250;
const IN: u16 = 1;
pub const NONE: u16 = 254;
const ANY: u16 = 255;
const CHANGE: u16 = 5 << 11;

/// As names are compared: small letters, no dot at the end.
pub fn plain(name: &str) -> String {
    name.trim_end_matches('.').to_ascii_lowercase()
}
fn put_name(out: &mut Vec<u8>, name: &str) -> Option<()> {
    let start = out.len();
    for l in plain(name).split('.').filter(|_| !plain(name).is_empty()) {
        if l.is_empty() || l.len() > 63 || !l.bytes().all(|b| b.is_ascii_graphic()) {
            return None;
        }
        out.push(l.len() as u8);
        out.extend(l.bytes());
    }
    out.push(0);
    (out.len() - start <= 255).then_some(())
}
fn head(id: u16, flags: u16, counts: [u16; 4]) -> Vec<u8> {
    [id, flags].into_iter().chain(counts).flat_map(u16::to_be_bytes).collect()
}
fn put(out: &mut Vec<u8>, all: &[u16]) {
    out.extend(all.iter().flat_map(|n| n.to_be_bytes()));
}
pub fn question(id: u16, name: &str, kind: u16) -> Option<Vec<u8>> {
    // It may ask others: a resolver does, and a server of a zone says no more than it has.
    let mut m = head(id, 0x0100, [1, 0, 0, 0]);
    put_name(&mut m, name)?;
    put(&mut m, &[kind, IN]);
    Some(m)
}
/// One TXT record. `ttl`: add it. `None`: take exactly this one away. RFC 2136, sections 2.5.1 and 2.5.4.
pub fn change(id: u16, zone: &str, name: &str, text: &str, ttl: Option<u32>) -> Option<Vec<u8>> {
    let (zone, name) = (plain(zone), plain(name));
    let inside = name == zone || name.strip_suffix(&zone).is_some_and(|n| n.ends_with('.'));
    let len = u8::try_from(text.len()).ok().filter(|l| *l > 0 && inside)?;
    let mut m = head(id, CHANGE, [1, 0, 1, 0]);
    put_name(&mut m, &zone)?;
    put(&mut m, &[SOA, IN]);
    put_name(&mut m, &name)?;
    put(&mut m, &[TXT, if ttl.is_some() { IN } else { NONE }]);
    m.extend(ttl.unwrap_or(0).to_be_bytes());
    put(&mut m, &[u16::from(len) + 1]);
    m.push(len);
    m.extend(text.bytes());
    Some(m)
}

/// What stands beside a signature. RFC 8945, sections 4.2 and 4.3.
pub struct Sign<'a> {
    pub key: &'a str,
    pub algorithm: &'a str,
    pub at: u64,
    pub fudge: u16,
    pub error: u16,
    pub other: &'a [u8],
}
impl Sign<'_> {
    fn time(&self) -> [u8; 6] {
        self.at.to_be_bytes()[2..].try_into().expect("six of eight")
    }
    /// What is signed. `request`: the signature of the message that this one answers.
    pub fn text(&self, request: Option<&[u8]>, message: &[u8]) -> Option<Vec<u8>> {
        let mut t = vec![];
        if let Some(r) = request {
            put(&mut t, &[u16::try_from(r.len()).ok()?]);
            t.extend(r);
        }
        t.extend(message);
        put_name(&mut t, self.key)?;
        put(&mut t, &[ANY, 0, 0]);
        put_name(&mut t, self.algorithm)?;
        t.extend(self.time());
        put(&mut t, &[self.fudge, self.error, self.other.len() as u16]);
        t.extend(self.other);
        Some(t)
    }
    /// The message with its signature behind it.
    pub fn put(&self, mut m: Vec<u8>, mac: &[u8]) -> Vec<u8> {
        let id = [m[0], m[1]];
        let more = u16::from_be_bytes([m[10], m[11]]) + 1;
        m[10..12].copy_from_slice(&more.to_be_bytes());
        // `text` has looked at both names already.
        let _ = put_name(&mut m, self.key);
        put(&mut m, &[TSIG, ANY, 0, 0]);
        let mut d = vec![];
        let _ = put_name(&mut d, self.algorithm);
        d.extend(self.time());
        put(&mut d, &[self.fudge, mac.len() as u16]);
        d.extend(mac);
        d.extend(id);
        put(&mut d, &[self.error, self.other.len() as u16]);
        d.extend(self.other);
        put(&mut m, &[d.len() as u16]);
        m.extend(d);
        m
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Data {
    /// Of `NS` and `CNAME`.
    Name(String),
    Text(String),
    Address(IpAddr),
    Other,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub name: String,
    pub kind: u16,
    pub class: u16,
    pub data: Data,
}
/// A signature as it came.
#[derive(Clone, Debug, PartialEq)]
pub struct Signed {
    pub key: String,
    pub algorithm: String,
    pub at: u64,
    pub fudge: u16,
    pub mac: Vec<u8>,
    pub error: u16,
    pub other: Vec<u8>,
}
impl Signed {
    pub fn sign(&self) -> Sign<'_> {
        let (key, algorithm) = (&self.key, &self.algorithm);
        Sign { key, algorithm, at: self.at, fudge: self.fudge, error: self.error, other: &self.other }
    }
}
#[derive(Debug, PartialEq)]
pub struct Message {
    pub id: u16,
    pub answer: bool,
    pub change: bool,
    /// The server has this zone itself.
    pub own: bool,
    pub code: u8,
    /// Name and kind. Of a change: the zone.
    pub question: Option<(String, u16)>,
    /// Of all three parts, without the signature.
    pub records: Vec<Record>,
    pub signed: Option<Signed>,
    /// The message without the signature, as it was signed.
    pub without: Vec<u8>,
}
struct Reader<'a> {
    all: &'a [u8],
    at: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let out = self.all.get(self.at..end)?;
        self.at = end;
        Some(out)
    }
    fn two(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes(self.take(2)?.try_into().ok()?))
    }
    /// Each pointer has to lead further to the front, so that none goes round in a circle.
    fn name(&mut self) -> Option<String> {
        let (mut out, mut at, mut end, mut before) = (String::new(), self.at, None, self.at);
        loop {
            let len = usize::from(*self.all.get(at)?);
            match len {
                0 => break,
                1..=63 => {
                    let l = self.all.get(at + 1..at + 1 + len)?;
                    // A dot inside a label would make another name of it.
                    if !l.iter().all(|b| b.is_ascii_graphic() && *b != b'.') || out.len() + len > 254 {
                        return None;
                    }
                    if !out.is_empty() {
                        out.push('.');
                    }
                    out.extend(l.iter().map(|b| char::from(b.to_ascii_lowercase())));
                    at += 1 + len;
                }
                192.. => {
                    let to = (len & 0x3f) << 8 | usize::from(*self.all.get(at + 1)?);
                    end.get_or_insert(at + 2);
                    if to >= before {
                        return None;
                    }
                    (at, before) = (to, to);
                }
                _ => return None,
            }
        }
        self.at = end.unwrap_or(at + 1);
        Some(out)
    }
    fn record(&mut self) -> Option<Record> {
        let name = self.name()?;
        let (kind, class) = (self.two()?, self.two()?);
        self.take(4)?;
        let len = usize::from(self.two()?);
        let end = self.at.checked_add(len).filter(|e| *e <= self.all.len())?;
        let mut inside = Reader { all: &self.all[..end], at: self.at };
        let data = match (kind, len) {
            (NS | CNAME, 1..) => Data::Name(inside.name()?),
            (TXT, 1..) => {
                let mut t = vec![];
                while inside.at < end {
                    let n = usize::from(inside.take(1)?[0]);
                    t.extend(inside.take(n)?);
                }
                Data::Text(String::from_utf8_lossy(&t).into_owned())
            }
            (A, 4) => Data::Address(Ipv4Addr::from(<[u8; 4]>::try_from(inside.take(4)?).ok()?).into()),
            (AAAA, 16) => Data::Address(Ipv6Addr::from(<[u8; 16]>::try_from(inside.take(16)?).ok()?).into()),
            _ => Data::Other,
        };
        self.at = end;
        Some(Record { name, kind, class, data })
    }
    fn signed(&mut self) -> Option<(Signed, [u8; 2])> {
        let key = self.name()?;
        let (kind, class) = (self.two()?, self.two()?);
        self.take(4)?;
        self.two()?;
        let algorithm = self.name()?;
        let at = self.take(6)?.iter().fold(0, |n, b| n << 8 | u64::from(*b));
        let (fudge, len) = (self.two()?, self.two()?);
        let mac = self.take(len.into())?.to_vec();
        let id = self.take(2)?.try_into().ok()?;
        let (error, len) = (self.two()?, self.two()?);
        let other = self.take(len.into())?.to_vec();
        // Nothing may follow it.
        let good = kind == TSIG && class == ANY && self.at == self.all.len();
        good.then_some((Signed { key, algorithm, at, fudge, mac, error, other }, id))
    }
}
impl Message {
    pub fn read(b: &[u8]) -> Option<Message> {
        let mut r = Reader { all: b, at: 0 };
        let (id, flags) = (r.two()?, r.two()?);
        let counts = [r.two()?, r.two()?, r.two()?, r.two()?];
        let mut question = None;
        for _ in 0..counts[0] {
            let q = (r.name()?, r.two()?);
            r.two()?;
            question.get_or_insert(q);
        }
        let n = counts[1..].iter().map(|n| usize::from(*n)).sum::<usize>();
        let (mut records, mut signed, mut without) = (vec![], None, b.to_vec());
        for i in 0..n {
            let start = r.at;
            // A signature is the last record of the last part.
            if i + 1 == n && counts[3] > 0 {
                if let Some((s, id)) = r.signed() {
                    without.truncate(start);
                    without[..2].copy_from_slice(&id);
                    without[10..12].copy_from_slice(&(counts[3] - 1).to_be_bytes());
                    signed = Some(s);
                    break;
                }
                r.at = start;
            }
            records.push(r.record()?);
        }
        Some(Message {
            id,
            answer: flags & 0x8000 != 0,
            change: flags & 0x7800 == CHANGE,
            own: flags & 0x0400 != 0,
            code: (flags & 15) as u8,
            question,
            records,
            signed,
            without,
        })
    }
    pub fn asked(&self, name: &str, kind: u16) -> bool {
        self.question.as_ref().is_some_and(|q| q.0 == plain(name) && q.1 == kind)
    }
}
#[cfg(any(test, feature = "sim"))]
pub mod answers {
    use super::*;
    /// The answer to `q`. `q` is a good message.
    pub fn answer(q: &[u8], own: bool, code: u8, records: &[(String, u16, Data)]) -> Vec<u8> {
        let flags = 0x8000 | (u16::from_be_bytes([q[2], q[3]]) & 0x7900) | if own { 0x0400 } else { 0 };
        let id = u16::from_be_bytes([q[0], q[1]]);
        let mut m = head(id, flags | u16::from(code), [1, records.len() as u16, 0, 0]);
        let mut r = Reader { all: q, at: 12 };
        r.name().and_then(|_| r.take(4)).expect("a question");
        m.extend(&q[12..r.at]);
        for (name, kind, data) in records {
            // The name of the question, as servers write it.
            let same = r.all.len() > 12 && Reader { all: q, at: 12 }.name().as_ref() == Some(name);
            if same {
                put(&mut m, &[0xc00c])
            } else {
                put_name(&mut m, name).expect("a name")
            }
            put(&mut m, &[*kind, IN, 0, 60]);
            let mut d = vec![];
            match data {
                Data::Name(n) => put_name(&mut d, n).expect("a name"),
                Data::Text(t) => {
                    d.push(t.len() as u8);
                    d.extend(t.bytes());
                }
                Data::Address(IpAddr::V4(a)) => d.extend(a.octets()),
                Data::Address(IpAddr::V6(a)) => d.extend(a.octets()),
                Data::Other => {}
            }
            put(&mut m, &[d.len() as u16]);
            m.extend(d);
        }
        m
    }
}
