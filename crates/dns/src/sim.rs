//! Simulated name servers, for tests: one that has the zones, some that copy it later, and one that looks anywhere.
//! They check what BIND checks with `update-policy { grant <key> name <name> TXT; }`: the signature, the time, and
//! whether this key may change this name.
use crate::{
    Algorithm, Net,
    wire::{self, Data, Message, Signed, answers::answer},
};
use kermanich_proto::BoxFuture;
use ring::hmac;
use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
    sync::{Arc, Mutex},
};

pub const RESOLVER: &str = "192.0.2.1:53";
/// Takes the changes.
pub const FIRST: &str = "192.0.2.53:53";
/// Copies the first one.
pub const SECOND: &str = "192.0.2.54:53";

#[derive(Default)]
struct World {
    zones: BTreeSet<String>,
    texts: BTreeSet<(String, String)>,
    /// What the second one has.
    copied: BTreeSet<(String, String)>,
    leads: BTreeMap<String, String>,
    /// Name and value of a key, and the names that it may change.
    keys: BTreeMap<String, (Vec<u8>, BTreeSet<String>)>,
    /// The second one does not copy.
    stuck: bool,
    /// Nobody answers.
    away: bool,
    changes: usize,
}
#[derive(Clone)]
pub struct Servers {
    world: Arc<Mutex<World>>,
    now: Arc<dyn Fn() -> u64 + Send + Sync>,
}
impl Servers {
    /// `now` in milliseconds.
    pub fn new(now: impl Fn() -> u64 + Send + Sync + 'static) -> Servers {
        Servers { world: Arc::default(), now: Arc::new(now) }
    }
    pub fn zone(&self, name: &str) {
        self.world.lock().unwrap().zones.insert(name.into());
    }
    /// `HMAC-SHA256` with this value may change the texts of these names.
    pub fn key(&self, name: &str, value: &[u8], may: &[&str]) {
        let may = may.iter().map(|n| (*n).to_owned()).collect();
        self.world.lock().unwrap().keys.insert(name.into(), (value.into(), may));
    }
    pub fn cname(&self, name: &str, to: &str) {
        self.world.lock().unwrap().leads.insert(name.into(), to.into());
    }
    pub fn no_cname(&self, name: &str) {
        self.world.lock().unwrap().leads.remove(name);
    }
    pub fn text(&self, name: &str, text: &str) {
        let mut w = self.world.lock().unwrap();
        w.texts.insert((name.into(), text.into()));
        w.copied = w.texts.clone();
    }
    pub fn remove(&self, name: &str, text: &str) {
        let mut w = self.world.lock().unwrap();
        w.texts.remove(&(name.into(), text.into()));
        w.copied = w.texts.clone();
    }
    /// What everybody can read at a name.
    pub fn texts(&self, name: &str) -> Vec<String> {
        let w = self.world.lock().unwrap();
        let at = w.leads.get(name).map_or(name, String::as_str);
        w.copied.iter().filter(|t| t.0 == at).map(|t| t.1.clone()).collect()
    }
    pub fn stuck(&self, on: bool) {
        let mut w = self.world.lock().unwrap();
        w.stuck = on;
        if !on {
            w.copied = w.texts.clone();
        }
    }
    pub fn away(&self, on: bool) {
        self.world.lock().unwrap().away = on;
    }
    pub fn changes(&self) -> usize {
        self.world.lock().unwrap().changes
    }
    fn say(&self, server: SocketAddr, q: &[u8]) -> Result<Vec<u8>, String> {
        let mut w = self.world.lock().unwrap();
        if w.away {
            return Err("connection refused".into());
        }
        let m = Message::read(q).ok_or("a message that cannot be read")?;
        let (name, kind) = m.question.clone().ok_or("no question")?;
        let zone_of = |w: &World, n: &str| {
            let inside =
                |z: &&String| n == *z || n.strip_suffix(z.as_str()).is_some_and(|r| r.ends_with('.'));
            w.zones.iter().filter(inside).max_by_key(|z| z.len()).cloned()
        };
        if m.change {
            if server.to_string() != FIRST || !w.zones.contains(&name) {
                return Ok(answer(q, false, 9, &[]));
            }
            return Ok(self.change(&mut w, q, &m));
        }
        let name = name.as_str();
        if server.to_string() == RESOLVER {
            let to = w.leads.get(name).cloned();
            let a = |a: &str| Data::Address(a.parse::<SocketAddr>().expect("ours").ip());
            let own = |k, d| vec![(name.to_owned(), k, d)];
            let all = match (kind, name) {
                (wire::CNAME, _) => to.map(|t| own(wire::CNAME, Data::Name(t))).unwrap_or_default(),
                (wire::NS, z) if w.zones.contains(z) => ["ns1.example.net", "ns2.example.net"]
                    .map(|n| (name.to_owned(), wire::NS, Data::Name(n.into())))
                    .to_vec(),
                (wire::A, "ns1.example.net") => own(wire::A, a(FIRST)),
                (wire::A, "ns2.example.net") => own(wire::A, a(SECOND)),
                _ => vec![],
            };
            return Ok(answer(q, false, if all.is_empty() { 3 } else { 0 }, &all));
        }
        if zone_of(&w, name).is_none() {
            return Ok(answer(q, false, 5, &[]));
        }
        let texts = if server.to_string() == FIRST { &w.texts } else { &w.copied };
        let mine = texts.iter().filter(|t| t.0 == name && kind == wire::TXT);
        let all: Vec<_> = mine.map(|t| (t.0.clone(), wire::TXT, Data::Text(t.1.clone()))).collect();
        Ok(answer(q, true, if all.is_empty() { 3 } else { 0 }, &all))
    }
    fn change(&self, w: &mut World, q: &[u8], m: &Message) -> Vec<u8> {
        let now = (self.now)() / 1000;
        let Some(s) = &m.signed else { return answer(q, false, 5, &[]) };
        let wrong = |error| {
            let s = Signed { error, mac: vec![], other: vec![], ..s.clone() };
            s.sign().put(answer(&m.without, false, 9, &[]), &[])
        };
        let Some((value, may)) = w.keys.get(&s.key).cloned() else { return wrong(17) };
        if s.algorithm != Algorithm::Sha256.name() {
            return wrong(17);
        }
        let key = hmac::Key::new(hmac::HMAC_SHA256, &value);
        let text = s.sign().text(None, &m.without).expect("names that were read");
        if hmac::verify(&key, &text, &s.mac).is_err() {
            return wrong(16);
        }
        if now.abs_diff(s.at) > u64::from(s.fudge) {
            return wrong(18);
        }
        let zone = m.question.as_ref().expect("looked at before").0.clone();
        let mut code = 0;
        for r in &m.records {
            let Data::Text(t) = &r.data else {
                code = 5;
                break;
            };
            if !may.contains(&r.name) || !r.name.ends_with(&zone) {
                code = 5;
                break;
            }
            let one = (r.name.clone(), t.clone());
            if r.class == wire::NONE {
                w.texts.remove(&one)
            } else {
                w.texts.insert(one)
            };
            w.changes += 1;
        }
        if !w.stuck {
            w.copied = w.texts.clone();
        }
        let a = answer(&m.without, false, code, &[]);
        let own = Signed { at: now, ..s.clone() };
        let text = own.sign().text(Some(&s.mac), &a).expect("names that were read");
        own.sign().put(a, hmac::sign(&key, &text).as_ref())
    }
}
impl Net for Servers {
    fn ask<'a>(&'a self, server: SocketAddr, message: Vec<u8>) -> BoxFuture<'a, Result<Vec<u8>, String>> {
        Box::pin(async move {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            self.say(server, &message)
        })
    }
}
