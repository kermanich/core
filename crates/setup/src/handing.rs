//! The keys of an installation on their way to a new member: `spec4.md`, section 21.
//!
//! One side is `kermanich member add` as root on a member, the other one `kermanich setup --join` on the new
//! machine. The core between them sees only what the new machine alone can open.
use crate::{ETC, LIB, fault, files::*, member};
use hpke::{
    Deserializable, Kem as _, OpModeR, OpModeS, Serializable, aead::ChaCha20Poly1305, kdf::HkdfSha256,
    kem::X25519HkdfSha256,
};
use kermanich_proto::{
    Fault,
    client::{Reply, Request},
    cluster::{
        AskAnswer, AskMember, AskingView, ClusterReply, ClusterRequest, MemberToken, Newcomer, same_code,
        token_hash,
    },
    join::CoreAt,
    secrets::Sealed,
    tls::{Dialer, PublicKey, Purpose, SecretKey},
    version::Program,
    wire,
};
use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use zeroize::Zeroizing;

type Kem = X25519HkdfSha256;
const INFO: &[u8] = b"kermanich: keys for a new member, 1";
/// The same key that the core uses later.
pub(crate) const MEMBER_KEY: &str = "/var/lib/kermanich/member.key";

/// Kept until the keys are written down, so that a setup that was cut off goes on with the same code.
fn receiving() -> PathBuf {
    Path::new(ETC).join("joining.key")
}
/// Nobody needs it any more, and with a record of the connection it would open the keys.
pub(crate) fn forget() -> Result<(), Fault> {
    let p = receiving();
    match fs::remove_file(&p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(fault(format!("{}: {e}", p.display()))),
        _ => Ok(()),
    }
}
fn bound_to(installation: &str, token: &str, is: &Newcomer) -> Vec<u8> {
    // Another program version may ask again after a restart.
    let is = Newcomer { program: Program::default(), ..is.clone() };
    wire::encode(&(installation, token, is)).expect("plain data")
}

/// For the machine whose code a person has typed, and for nobody else. The code is worked out here, from the very
/// keys that are used: what the core says about it does not count.
pub fn seal(
    a: &AskingView,
    typed: &str,
    keys: &dyn Fn() -> Result<Zeroizing<Vec<u8>>, Fault>,
) -> Result<Sealed, Fault> {
    if !same_code(typed, &a.is.code(&a.installation, &a.token)) {
        return Err(Fault::new("WrongCode", "this is not the code of the machine that asks").fix(
            "read it from the screen of the new machine. If it is the same there, somebody else is asking",
        ));
    }
    let to = <Kem as hpke::Kem>::PublicKey::from_bytes(&a.is.receiving)
        .map_err(|_| fault("the new machine asks with a key that is none"))?;
    let bound_to = bound_to(&a.installation, &a.token, &a.is);
    let keys = keys()?;
    let (part, ciphertext) = hpke::single_shot_seal::<ChaCha20Poly1305, HkdfSha256, Kem>(
        &OpModeS::Base,
        &to,
        INFO,
        &keys,
        &bound_to,
    )
    .map_err(|_| fault("the keys cannot be encrypted"))?;
    Ok(Sealed { encapsulated: part.to_bytes().to_vec(), ciphertext, bound_to })
}
/// `secret`: 32 random bytes from which the receiving key is made.
fn open(
    secret: &[u8],
    installation: &str,
    token: &str,
    is: &Newcomer,
    s: &Sealed,
) -> Option<Zeroizing<Vec<u8>>> {
    let (key, _) = Kem::derive_keypair(secret);
    let part = <Kem as hpke::Kem>::EncappedKey::from_bytes(&s.encapsulated).ok()?;
    // Never what the message says that it is bound to.
    let bound_to = bound_to(installation, token, is);
    hpke::single_shot_open::<ChaCha20Poly1305, HkdfSha256, Kem>(
        &OpModeR::Base,
        &key,
        &part,
        INFO,
        &s.ciphertext,
        &bound_to,
    )
    .ok()
    .map(Zeroizing::new)
}
fn public_half(secret: &[u8]) -> Vec<u8> {
    Kem::derive_keypair(secret).1.to_bytes().to_vec()
}

/// Over TLS, in which both sides prove their keys.
pub(crate) async fn ask(key: &SecretKey, to: &CoreAt, q: &Request) -> Result<Reply, Fault> {
    let no = |e: std::io::Error| Fault::new("Unreachable", e.to_string());
    let dial = Dialer::new(key).map_err(no)?;
    let work = async {
        let s = dial.dial(&to.address.to_string(), &[to.key], Purpose::Person).await.map_err(no)?;
        wire::call_over(s, q).await
    };
    let late = |_| Fault::new("Unreachable", "no answer within 20 s");
    tokio::time::timeout(Duration::from_secs(20), work).await.map_err(late)?
}

/// What a member says that leads now, about the key in this file. Silence is no answer.
pub(crate) async fn still_member(key: &Path, others: &[CoreAt]) -> Result<bool, Fault> {
    let key = SecretKey::load_or_create(key).map_err(|e| fault(format!("{}: {e}", key.display())))?;
    let q = Request::Cluster(ClusterRequest::StillMember { key: key.public() });
    let mut last = fault("nobody was asked");
    for c in others {
        match ask(&key, c, &q).await {
            Ok(Reply::Cluster(ClusterReply::StillMember(is))) => return Ok(is),
            Ok(_) => last = fault("an answer that does not fit"),
            Err(f) => last = f,
        }
    }
    Err(Fault::new(&last.code, format!("no other member says whether this one is out: {}", last.text))
        .fix("nothing was changed here. Bring them back, or upgrade them, and run this again"))
}

/// The new machine, which has no keys yet.
pub(crate) struct Asks {
    token: MemberToken,
    is: Newcomer,
    key: SecretKey,
    receiving: SecretKey,
}
impl Asks {
    pub(crate) fn new(t: &MemberToken, address: SocketAddr) -> Result<Asks, Fault> {
        let at = |p: &Path, e: std::io::Error| fault(format!("{}: {e}", p.display()));
        let p = Path::new(MEMBER_KEY);
        let key = SecretKey::load_or_create(p).map_err(|e| at(p, e))?;
        own(p, "kermanich", "kermanich", 0o600)?;
        let p = receiving();
        let receiving = SecretKey::load_or_create(&p).map_err(|e| at(&p, e))?;
        let is = Newcomer {
            name: t.name.clone(),
            address: address.to_string(),
            key: key.public(),
            node: Some(agent_key()?),
            receiving: public_half(&*receiving.seed()),
            program: Program::this(),
        };
        Ok(Asks { token: t.clone(), is, key, receiving })
    }
    async fn ask(&self, to: &CoreAt, done: bool) -> Result<AskAnswer, Fault> {
        let q = AskMember { secret: self.token.secret.clone(), is: self.is.clone(), done };
        let q = Request::Cluster(ClusterRequest::AskMember(Box::new(q)));
        match ask(&self.key, to, &q).await? {
            Reply::Cluster(ClusterReply::Ask(a)) => Ok(a),
            _ => Err(Fault::new("Unreachable", "an answer that does not fit")),
        }
    }
    /// Shows the code and waits until a person has typed it on a member.
    pub(crate) async fn keys(
        &mut self,
        say: &mut (dyn FnMut(String) + Send),
    ) -> Result<Zeroizing<Vec<u8>>, Fault> {
        let (installation, token) = (self.token.installation.clone(), token_hash(&self.token.secret));
        let code = self.is.code(&installation, &token);
        let (mut shown, mut last) = (false, String::new());
        // A token is good for 15 minutes, and for 15 more once it is accepted.
        let end = tokio::time::Instant::now() + Duration::from_secs(31 * 60);
        while tokio::time::Instant::now() < end {
            for c in &self.token.cores {
                match self.ask(c, false).await {
                    Ok(AskAnswer::Waiting) if shown => break,
                    Ok(AskAnswer::Waiting) => {
                        shown = true;
                        say(format!(
                            "The code of this machine: {code}\n  Type it where `kermanich member add` waits. If \
                             nothing waits, on any member:\n    sudo kermanich member accept {} {code}",
                            self.is.name
                        ));
                        break;
                    }
                    Ok(AskAnswer::Accepted(Some(s))) => {
                        let seed = self.receiving.seed();
                        return open(&*seed, &installation, &token, &self.is, &s).ok_or_else(|| {
                            fault("the keys that came are not for this machine. Nothing was changed")
                                .fix(format!("make a new token: kermanich member add {}", self.is.name))
                        });
                    }
                    Ok(AskAnswer::Accepted(None)) => {
                        return Err(fault("the others believe that this machine has the keys already")
                            .fix(format!("make a new token: kermanich member add {}", self.is.name)));
                    }
                    Err(f) if ["BadToken", "BadAddress", "NotAllowed"].contains(&f.code.as_str()) => {
                        return Err(f);
                    }
                    // It is off, or there is an election, or a release from before leads for a moment.
                    Err(f) if f.text == last => {}
                    Err(f) => {
                        say(format!("{}: {}. Asking again", c.address, f.text));
                        last = f.text;
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        Err(fault("nobody has accepted this machine in time")
            .fix(format!("make a new token: kermanich member add {}", self.is.name)))
    }
    /// So that nobody keeps them for this machine any longer. If it does not arrive, they are dropped in time.
    pub(crate) async fn done(&self) {
        for c in &self.token.cores {
            if self.ask(c, true).await.is_ok() {
                return;
            }
        }
    }
}
/// The agent makes its key and seals it with the TPM, so nobody else reads the file.
fn agent_key() -> Result<PublicKey, Fault> {
    let p = Path::new(LIB).join("kermanich-node");
    let o = Command::new(&p).arg("key").output().map_err(|e| fault(format!("{}: {e}", p.display())))?;
    let text = String::from_utf8_lossy(&o.stdout);
    PublicKey::from_hex(text.trim()).filter(|_| o.status.success()).ok_or_else(|| {
        fault(format!("{} gives no key: {}", p.display(), String::from_utf8_lossy(&o.stderr).trim()))
    })
}
/// All keys of this member, for `seal`.
pub fn own_keys() -> Result<Zeroizing<Vec<u8>>, Fault> {
    member::pack()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The new machine in `e2e/members/local.sh`, which needs root and folders of its own.
    #[tokio::test]
    #[ignore = "started by a script"]
    async fn a_new_machine_asks() {
        let get = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} is not set"));
        let t = MemberToken::read(&get("KERMANICH_TOKEN")).unwrap();
        // Two runs that are cut off are the same machine with the same code.
        let at = "192.0.2.2:14611".parse().unwrap();
        let first = Asks::new(&t, at).unwrap().is;
        let mut asks = Asks::new(&t, at).unwrap();
        assert_eq!(first, asks.is);
        let keys =
            asks.keys(&mut |l| println!("{l}")).await.unwrap_or_else(|f| panic!("{}: {}", f.text, f.fix));
        let kit: serde_json::Value = serde_json::from_slice(&keys).unwrap();
        let bytes: Vec<u8> = serde_json::from_value(kit["seal"].clone()).unwrap();
        fs::write(get("KERMANICH_GOT"), bytes).unwrap();
        asks.done().await;
        forget().unwrap();
        assert!(!receiving().exists());
    }
    #[test]
    fn only_the_machine_with_the_code_opens_the_keys() {
        let k = || SecretKey::fresh();
        let (mine, thief) = (k(), k());
        let is = Newcomer {
            name: "m2".into(),
            address: "192.0.2.12:14611".into(),
            key: k().public(),
            node: Some(k().public()),
            receiving: public_half(&*mine.seed()),
            program: Program::default(),
        };
        let a = AskingView {
            is: is.clone(),
            token: "t".into(),
            installation: "home".into(),
            accepted: false,
            given: false,
            done: false,
        };
        let code = is.code("home", "t");
        let read = std::cell::Cell::new(0);
        let keys = || {
            read.set(read.get() + 1);
            Ok(Zeroizing::new(b"the keys".to_vec()))
        };
        let s = seal(&a, &code, &keys).unwrap();
        assert_eq!(*open(&*mine.seed(), "home", "t", &is, &s).unwrap(), b"the keys");
        assert!(!s.ciphertext.windows(8).any(|w| w == b"the keys"));

        // Not another key, not for another token, and not as another machine.
        assert!(open(&*thief.seed(), "home", "t", &is, &s).is_none());
        assert!(open(&*mine.seed(), "home", "u", &is, &s).is_none());
        assert!(open(&*mine.seed(), "work", "t", &is, &s).is_none());
        let other = Newcomer { key: k().public(), ..is.clone() };
        assert!(open(&*mine.seed(), "home", "t", &other, &s).is_none());

        // A core that was taken over shows its own receiving key. The code of the real machine does not fit it,
        // and the keys are not even read.
        let before = read.get();
        let lie =
            AskingView { is: Newcomer { receiving: public_half(&*thief.seed()), ..is.clone() }, ..a.clone() };
        assert_eq!(seal(&lie, &code, &keys).unwrap_err().code, "WrongCode");
        assert_eq!(seal(&a, "", &keys).unwrap_err().code, "WrongCode");
        assert_eq!(read.get(), before);
        // A receiving key that gives everybody the same shared secret.
        let zero = AskingView { is: Newcomer { receiving: vec![0; 32], ..is }, ..a };
        assert!(seal(&zero, &zero.is.code("home", "t"), &keys).is_err());
    }
}
