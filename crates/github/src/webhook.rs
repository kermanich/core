//! A webhook only says "look now". Whoever could forge one would gain one more look, nothing else.
use crate::Repo;
use kermanich_proto::Fault;
use ring::hmac;
use serde::Deserialize;
use std::collections::{HashSet, VecDeque};

/// GitHub sends up to 25 MB. A larger notice than this is refused; the next regular look finds the change.
pub const MAX_BODY: usize = 1 << 20;
const REMEMBER: usize = 10_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Knock {
    Look {
        event: String,
        repository: Option<Repo>,
        pull: Option<u64>,
    },
    /// This delivery was here before.
    Again,
}

pub struct Door {
    key: hmac::Key,
    seen: HashSet<String>,
    order: VecDeque<String>,
    #[cfg(test)]
    pub(crate) unchecked: bool,
}
impl Door {
    pub fn new(secret: &[u8]) -> Result<Door, Fault> {
        if secret.len() < 16 {
            return Err(Fault::new("WeakSecret", "the secret of the webhook is missing or too short")
                .fix("use at least 16 random characters"));
        }
        Ok(Door {
            key: hmac::Key::new(hmac::HMAC_SHA256, secret),
            seen: HashSet::new(),
            order: VecDeque::new(),
            #[cfg(test)]
            unchecked: false,
        })
    }

    /// `body` as it arrived: the signature covers the bytes, not their meaning.
    pub fn knock<'a>(
        &mut self,
        header: impl Fn(&str) -> Option<&'a str>,
        body: &[u8],
    ) -> Result<Knock, Fault> {
        if body.len() > MAX_BODY {
            return Err(Fault::new("TooLarge", "this notice is too large"));
        }
        let signature = header("x-hub-signature-256").and_then(|s| unhex(s.strip_prefix("sha256=")?));
        // `verify` compares in constant time.
        let good = signature.is_some_and(|s| hmac::verify(&self.key, body, &s).is_ok());
        #[cfg(test)]
        let good = good || self.unchecked;
        if !good {
            return Err(Fault::new("BadSignature", "this notice is not signed with our secret"));
        }
        let word = |name: &str| {
            let w = header(name).unwrap_or_default();
            let fine = (1..=100).contains(&w.len())
                && w.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c));
            fine.then(|| w.to_owned()).ok_or_else(|| Fault::new("Unreadable", format!("{name} is missing")))
        };
        let (event, delivery) = (word("x-github-event")?, word("x-github-delivery")?);
        let n: Notice = serde_json::from_slice(body)
            .map_err(|_| Fault::new("Unreadable", "this notice cannot be read"))?;
        if !self.seen.insert(delivery.clone()) {
            return Ok(Knock::Again);
        }
        self.order.push_back(delivery);
        if self.order.len() > REMEMBER
            && let Some(old) = self.order.pop_front()
        {
            self.seen.remove(&old);
        }
        Ok(Knock::Look {
            event,
            repository: n.repository.and_then(|r| r.full_name.parse().ok()),
            pull: n.pull_request.map(|p| p.number),
        })
    }
}

#[derive(Deserialize)]
struct Notice {
    repository: Option<Named>,
    pull_request: Option<Numbered>,
}
#[derive(Deserialize)]
struct Named {
    full_name: String,
}
#[derive(Deserialize)]
struct Numbered {
    number: u64,
}

fn unhex(s: &str) -> Option<[u8; 32]> {
    let mut out = [0; 32];
    if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}
