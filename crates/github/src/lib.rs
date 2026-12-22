//! Plans on pull requests: a small client for a GitHub App, the text of the one check and the one
//! comment, and webhooks that only say "look now".
//!
//! Everything that comes from GitHub or from plan files was written by somebody else: titles,
//! branch names and authors are data, and nothing here decides anything because of them.
pub mod auth;
mod client;
mod http;
pub mod mail;
pub mod oidc;
#[cfg(any(test, feature = "sim"))]
pub mod provider;
pub mod render;
#[cfg(any(test, feature = "sim"))]
pub mod sim;
pub mod webhook;

pub use auth::{Need, Signer, jwt};
pub use client::{Changed, Client, Kept, Options, Pull, Put, seconds};
pub use http::{call, certificate, controller, read_public};
use kermanich_proto::{BoxFuture, Fault};
use std::{fmt, str::FromStr, time::Duration};

#[cfg(test)]
mod tests;

/// Time comes from here, so that a test can decide it.
pub trait Clock: Send + Sync {
    /// Milliseconds since 1970.
    fn now(&self) -> u64;
    fn sleep(&self, ms: u64) -> BoxFuture<'_, ()>;
}
pub struct RealClock;
impl Clock for RealClock {
    fn now(&self) -> u64 {
        let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        d.map_or(0, |d| d.as_millis() as u64)
    }
    fn sleep(&self, ms: u64) -> BoxFuture<'_, ()> {
        Box::pin(tokio::time::sleep(Duration::from_millis(ms)))
    }
}

/// `owner/name`, with only the characters that GitHub allows, so it can go into an address.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Repo {
    owner: String,
    name: String,
}
impl Repo {
    pub fn owner(&self) -> &str {
        &self.owner
    }
    pub fn name(&self) -> &str {
        &self.name
    }
}
impl FromStr for Repo {
    type Err = Fault;
    fn from_str(s: &str) -> Result<Repo, Fault> {
        let good = |p: &str| {
            !matches!(p, "" | "." | "..")
                && p.len() <= 100
                && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        };
        match s.split_once('/') {
            Some((o, n)) if good(o) && good(n) => Ok(Repo { owner: o.into(), name: n.into() }),
            _ => Err(Fault::new("BadRepository", "this is not the name of a GitHub repository")
                .fix("write owner/name")),
        }
    }
}
impl fmt::Display for Repo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

/// The one check on a pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    /// Our own name for it (`external_id`). Together with the commit it identifies the check.
    pub id: String,
    pub outcome: Outcome,
    pub title: String,
    /// Markdown.
    pub summary: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// `in_progress`. Not `neutral`, because GitHub treats a neutral check as passed.
    Waiting,
    Success,
    Failure,
}
