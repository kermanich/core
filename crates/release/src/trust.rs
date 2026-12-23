//! Whose signature counts.
use crate::{FOR_INDEX, FOR_RELEASE, INDEX, Index, RELEASE, Release, Version, fault};
use kermanich_proto::{Fault, version::RELEASED};
use kermanich_sign::Public;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Signs every release. Each signature is one approval of the owner.
    Main,
    /// Lies offline, and can end the main one.
    Spare,
}
#[derive(Clone, Debug, Default)]
pub struct Trust {
    keys: Vec<(Role, Public)>,
    /// Fingerprints of keys that the spare one has ended.
    ended: Vec<String>,
}

/// Keys of a build for tests. No release can have them.
const TEST: Option<&str> = option_env!("KERMANICH_TEST_KEYS");
const _: () = assert!(TEST.is_none() || RELEASED.is_none(), "a release has no keys for tests");
// `built_in` below listens to whoever starts a debug build.
const _: () = assert!(!cfg!(debug_assertions) || RELEASED.is_none(), "a release is no debug build");

impl Trust {
    /// Of this program.
    pub fn built_in() -> Result<Trust, Fault> {
        // Tests of the whole command cannot build it anew for each key. Only a debug build looks here.
        #[cfg(debug_assertions)]
        if let Ok(t) = std::env::var("KERMANICH_TEST_KEYS") {
            return Trust::read(&t);
        }
        Trust::read(TEST.unwrap_or(include_str!("../../../release/keys")))
    }
    pub fn read(text: &str) -> Result<Trust, Fault> {
        let mut keys = vec![];
        for l in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let (role, line) = l.split_once(' ').unwrap_or_default();
            let role = match role {
                "main" => Role::Main,
                "spare" => Role::Spare,
                _ => return Err(fault("a key for releases is written as `main ssh-ed25519 …`")),
            };
            keys.push((role, Public::parse(line).map_err(fault)?));
        }
        Ok(Trust { keys, ended: vec![] })
    }
    /// Keys that this machine has once heard to be ended stay so.
    pub fn without(mut self, ended: &[String]) -> Trust {
        self.ended.extend(ended.iter().cloned());
        self
    }
    fn signer(&self, name: &str, b: &[u8], purpose: &str, signature: &[u8]) -> Result<Role, Fault> {
        if self.keys.is_empty() {
            return Err(fault("this build of kermanich knows no key that signs releases")
                .fix("take a released one: https://kermanich.github.io/get/"));
        }
        let no = |w: String| {
            Fault::new("BadSignature", format!("{name}: {w}. Nothing of it was used"))
                .fix("get it again. If it happens twice, do not use it, and tell us")
        };
        let text = std::str::from_utf8(signature).map_err(|_| no("the signature is damaged".into()))?;
        let key = kermanich_sign::verify(b, purpose, text).map_err(no)?;
        let print = key.fingerprint();
        let known = self.keys.iter().find(|k| k.1 == key);
        let known = known.ok_or_else(|| no(format!("signed by {print}, which may not sign releases")))?;
        match self.ended.contains(&print) {
            true => Err(no(format!("its key {print} was ended"))),
            false => Ok(known.0),
        }
    }
    /// `asked`: the version that somebody wanted. Without it an old release under a new name would be a good one.
    pub fn release(&self, b: &[u8], signature: &[u8], asked: Option<Version>) -> Result<Release, Fault> {
        self.signer(RELEASE, b, FOR_RELEASE, signature)?;
        let r = Release::read(b)?;
        match asked.filter(|v| *v != r.version) {
            Some(v) => {
                let t = format!("this is release {}, not {v}. Nothing of it was used", r.version);
                Err(Fault::new("OtherVersion", t))
            }
            None => Ok(r),
        }
    }
    pub fn index(&self, b: &[u8], signature: &[u8]) -> Result<Index, Fault> {
        let role = self.signer(INDEX, b, FOR_INDEX, signature)?;
        let mut i = Index::read(b)?;
        // Whoever has stolen the main key must not end the spare one with it.
        if role == Role::Main {
            i.ended.clear();
        }
        Ok(i)
    }
}
