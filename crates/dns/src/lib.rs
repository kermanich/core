//! Messages to name servers: questions, and changes that are signed with a key that lies elsewhere.
//!
//! Sources: RFC 1035 (messages), RFC 2136 (changes), RFC 8945 (TSIG), RFC 7766 (TCP).
//!
//! Prior art: lego `1da5445c`, `providers/dns/rfc2136/rfc2136.go`, MIT, read and not copied. It signs with HMAC-SHA1 if
//! nobody says otherwise. Here nothing below SHA-256 exists.
mod wire;

#[cfg(any(test, feature = "sim"))]
pub mod sim;

use kermanich_proto::{BoxFuture, Fault};
use std::{collections::BTreeSet, net::SocketAddr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
pub use wire::{Data, Message, Record};

const PATIENCE: Duration = Duration::from_secs(5);
/// How many names a `CNAME` may lead through.
const HOPS: usize = 8;
/// So long others may remember a proof, in seconds.
const TTL: u32 = 60;
/// How far the clocks of both sides may be apart, in seconds. RFC 8945, section 10, recommends it.
const FUDGE: u16 = 300;

/// The way to a name server.
pub trait Net: Send + Sync {
    /// One message there and one back. `Err`: nobody knows whether it arrived.
    fn ask<'a>(&'a self, server: SocketAddr, message: Vec<u8>) -> BoxFuture<'a, Result<Vec<u8>, String>>;
}
/// The real one. TCP only: every server has to speak it, and nobody can answer in the place of another so easily.
pub struct Tcp;
impl Net for Tcp {
    fn ask<'a>(&'a self, server: SocketAddr, message: Vec<u8>) -> BoxFuture<'a, Result<Vec<u8>, String>> {
        Box::pin(async move {
            let talk = async {
                let mut s = TcpStream::connect(server).await?;
                let len = u16::try_from(message.len()).map_err(std::io::Error::other)?;
                s.write_all(&[&len.to_be_bytes()[..], &message].concat()).await?;
                let mut out = vec![0; usize::from(s.read_u16().await?)];
                s.read_exact(&mut out).await?;
                Ok::<_, std::io::Error>(out)
            };
            match timeout(PATIENCE, talk).await {
                Ok(r) => r.map_err(|e| e.to_string()),
                Err(_) => Err("no answer in time".into()),
            }
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Algorithm {
    Sha256,
    Sha384,
    Sha512,
}
impl Algorithm {
    pub fn name(self) -> &'static str {
        match self {
            Algorithm::Sha256 => "hmac-sha256",
            Algorithm::Sha384 => "hmac-sha384",
            Algorithm::Sha512 => "hmac-sha512",
        }
    }
    pub fn parse(s: &str) -> Option<Algorithm> {
        [Algorithm::Sha256, Algorithm::Sha384, Algorithm::Sha512].into_iter().find(|a| a.name() == s)
    }
}
/// The key for changes, wherever it is.
pub trait Key: Send + Sync {
    fn name(&self) -> &str;
    fn algorithm(&self) -> Algorithm;
    fn mac(&self, text: Vec<u8>) -> BoxFuture<'_, Result<Vec<u8>, Fault>>;
}

fn failed(text: impl Into<String>) -> Fault {
    Fault::new("NameServer", text)
}
fn meaning(code: u8) -> String {
    let t = match code {
        1 => "it does not understand the message",
        2 => "it has a problem of its own",
        3 => "there is no such name",
        4 => "it takes no changes",
        5 => "it refuses: this key may not do that, or nobody may from here",
        9 => "it is not the one for this zone, or it does not take the key",
        10 => "the name is not in this zone",
        _ => return format!("it answers with code {code}"),
    };
    t.into()
}
/// Unpredictable, so that an answer of somebody else does not fit.
fn number() -> Result<u16, Fault> {
    let mut b = [0; 2];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b)
        .map_err(|_| failed("no random numbers"))?;
    Ok(u16::from_be_bytes(b))
}
async fn question(net: &dyn Net, server: SocketAddr, name: &str, kind: u16) -> Result<Message, Fault> {
    let id = number()?;
    let q = wire::question(id, name, kind).ok_or_else(|| failed(format!("{name} is no name")))?;
    let a = net.ask(server, q).await.map_err(|e| failed(format!("{server}: {e}")))?;
    let m = Message::read(&a).filter(|m| m.id == id && m.answer && m.asked(name, kind));
    m.ok_or_else(|| failed(format!("{server} gives no answer that can be read")))
}
/// Asks the first of these that answers.
async fn any(net: &dyn Net, servers: &[SocketAddr], name: &str, kind: u16) -> Result<Message, Fault> {
    let mut last = failed("this machine has no name server: /etc/resolv.conf");
    for s in servers {
        match question(net, *s, name, kind).await {
            Ok(m) if matches!(m.code, 0 | 3) => return Ok(m),
            Ok(m) => last = failed(format!("{s} was asked for {name}: {}", meaning(m.code))),
            Err(e) => last = e,
        }
    }
    Err(last)
}
/// Where the records of a name really are: follows `CNAME`. `resolvers`: servers that look anywhere.
pub async fn end_of(net: &dyn Net, resolvers: &[SocketAddr], name: &str) -> Result<String, Fault> {
    let mut at = wire::plain(name);
    for _ in 0..HOPS {
        let m = any(net, resolvers, &at, wire::CNAME).await?;
        let next = m.records.iter().find_map(|r| match &r.data {
            Data::Name(n) if r.kind == wire::CNAME && r.name == at => Some(n.clone()),
            _ => None,
        });
        match next {
            Some(n) => at = n,
            None => return Ok(at),
        }
    }
    Err(failed(format!("{name} is a CNAME that leads on and on")))
}
/// The name servers of a zone, each with one address.
pub async fn servers(
    net: &dyn Net,
    resolvers: &[SocketAddr],
    zone: &str,
) -> Result<Vec<(String, SocketAddr)>, Fault> {
    let m = any(net, resolvers, zone, wire::NS).await?;
    let names: BTreeSet<String> = m
        .records
        .iter()
        .filter(|r| r.kind == wire::NS && r.name == wire::plain(zone))
        .filter_map(|r| if let Data::Name(n) = &r.data { Some(n.clone()) } else { None })
        .collect();
    if names.is_empty() {
        return Err(failed(format!("nobody says which name servers {zone} has. Is it a zone of its own?")));
    }
    let mut out = vec![];
    for n in names {
        let mut found = None;
        for kind in [wire::A, wire::AAAA] {
            let m = any(net, resolvers, &n, kind).await?;
            found = m.records.iter().find_map(|r| if let Data::Address(a) = r.data { Some(a) } else { None });
            if found.is_some() {
                break;
            }
        }
        let a = found.ok_or_else(|| failed(format!("the name server {n} of {zone} has no address")))?;
        out.push((n, SocketAddr::new(a, 53)));
    }
    Ok(out)
}
/// Texts at a name, as this server has them itself.
pub async fn texts(net: &dyn Net, server: SocketAddr, name: &str) -> Result<Vec<String>, Fault> {
    let m = question(net, server, name, wire::TXT).await?;
    match m.code {
        0 if m.own => {}
        3 if m.own => return Ok(vec![]),
        0 | 3 => return Err(failed(format!("{server} does not have the zone of {name} itself"))),
        c => return Err(failed(format!("{server} was asked for {name}: {}", meaning(c)))),
    }
    let mine = m.records.into_iter().filter(|r| r.name == wire::plain(name));
    Ok(mine.filter_map(|r| if let Data::Text(t) = r.data { Some(t) } else { None }).collect())
}
/// One text at a name of a zone. `there`: add it, or take exactly this one away. Others at the same name stay.
#[derive(Clone, Copy, Debug)]
pub struct Change<'a> {
    pub zone: &'a str,
    pub name: &'a str,
    pub text: &'a str,
    pub there: bool,
}
/// Can be repeated. `now`: seconds since 1970.
pub async fn change(
    net: &dyn Net,
    key: &dyn Key,
    server: SocketAddr,
    what: Change<'_>,
    now: u64,
) -> Result<(), Fault> {
    let Change { zone, name, text, there } = what;
    let id = number()?;
    let m = wire::change(id, zone, name, text, there.then_some(TTL));
    let m = m.ok_or_else(|| failed(format!("{name} cannot be written into {zone}")))?;
    let sign = wire::Sign {
        key: key.name(),
        algorithm: key.algorithm().name(),
        at: now,
        fudge: FUDGE,
        error: 0,
        other: &[],
    };
    let mac = key.mac(sign.text(None, &m).ok_or_else(|| failed("the name of the key is no name"))?).await?;
    let a = net.ask(server, sign.put(m, &mac)).await.map_err(|e| failed(format!("{server}: {e}")))?;
    let strange = || failed(format!("{server} gives no answer that can be read"));
    let answer = Message::read(&a).filter(|x| x.id == id && x.answer).ok_or_else(strange)?;
    let said = |c: u8, e: u16| match e {
        // RFC 8945, section 3.
        16 => "the key is another one there: the value or the algorithm".to_owned(),
        17 => format!("it does not know a key {} with {}", key.name(), key.algorithm().name()),
        18 => "its clock and ours are more than 5 minutes apart".to_owned(),
        _ => meaning(c),
    };
    let error = answer.signed.as_ref().map_or(0, |s| s.error);
    if answer.code != 0 || error != 0 {
        // Nobody signs this one, so it may be a lie. All that it can do is to make us try again.
        return Err(failed(format!("{server} did not change {name}: {}", said(answer.code, error))));
    }
    // "Done" counts only when the holder of the key says it.
    let s = answer.signed.as_ref().ok_or_else(|| failed(format!("{server} did not sign its answer")))?;
    let same = s.key == wire::plain(key.name()) && s.algorithm == key.algorithm().name();
    let text = same.then(|| s.sign().text(Some(&mac), &answer.without)).flatten().ok_or_else(strange)?;
    let good = key.mac(text).await?;
    if s.at.abs_diff(now) > u64::from(FUDGE) || good.is_empty() || good != s.mac {
        return Err(failed(format!("the signature under the answer of {server} is wrong")));
    }
    Ok(())
}
/// The servers that `/etc/resolv.conf` names.
pub fn resolvers(file: &str) -> Vec<SocketAddr> {
    let one = |l: &str| {
        let mut w = l.split_whitespace();
        let a = w.next().filter(|k| *k == "nameserver").and_then(|_| w.next())?;
        Some(SocketAddr::new(a.parse().ok()?, 53))
    };
    file.lines().filter_map(one).collect()
}

#[cfg(test)]
mod tests;
