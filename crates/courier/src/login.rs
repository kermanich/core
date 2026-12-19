//! Logging in to OpenBao with a signed note that is valid for one minute.
use crate::bao::{Bao, odd};
use base64::{Engine, engine::general_purpose::STANDARD, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use kermanich_proto::{Fault, secrets::Hidden};
use serde::Deserialize;
use serde_json::json;
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;
use zeroize::Zeroizing;

/// The Ed25519 key that OpenBao knows the public half of. In `dev` it is a file with 32 bytes.
pub struct LoginKey(SigningKey);
impl LoginKey {
    pub fn load(path: &Path) -> io::Result<LoginKey> {
        let mut b = Zeroizing::new([0u8; 32]);
        let mut f = std::fs::File::open(path)?;
        f.read_exact(&mut *b)?;
        if f.read(&mut [0u8; 1])? != 0 {
            return Err(io::Error::other("a login key has exactly 32 bytes"));
        }
        Ok(LoginKey(SigningKey::from_bytes(&b)))
    }
    /// Makes a key file that only its owner can read. Never replaces one.
    pub fn create(path: &Path) -> io::Result<LoginKey> {
        let b = crate::bootstrap::random_key()?;
        let tmp = path.with_extension("new");
        let _ = std::fs::remove_file(&tmp);
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o400).open(&tmp)?;
        f.write_all(&*b).and_then(|()| f.sync_all())?;
        // Unlike a rename, a link fails when the name is taken.
        std::fs::hard_link(&tmp, path)?;
        std::fs::remove_file(&tmp)?;
        Ok(LoginKey(SigningKey::from_bytes(&b)))
    }
    pub fn public_pem(&self) -> String {
        // The fixed start of every Ed25519 public key (RFC 8410).
        let mut der = vec![0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];
        der.extend(self.0.verifying_key().as_bytes());
        format!("-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n", STANDARD.encode(der))
    }
    fn note(&self, subject: &str) -> String {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let head = URL_SAFE_NO_PAD.encode(r#"{"alg":"EdDSA","typ":"JWT"}"#);
        let body = json!({"sub": subject, "aud": "openbao", "iat": now, "nbf": now, "exp": now + 60});
        let text = format!("{head}.{}", URL_SAFE_NO_PAD.encode(body.to_string()));
        let signature = URL_SAFE_NO_PAD.encode(self.0.sign(text.as_bytes()).to_bytes());
        format!("{text}.{signature}")
    }
    /// A token for one role: `courier` reads and creates, `destroy` deletes.
    pub async fn log_in(&self, bao: &Bao, role: &str) -> Result<Hidden, Fault> {
        #[derive(Deserialize)]
        struct Outer {
            auth: Auth,
        }
        #[derive(Deserialize)]
        struct Auth {
            client_token: Zeroizing<String>,
        }
        let q = json!({"role": role, "jwt": self.note(role)});
        let a = bao.json("POST", "auth/hosts/login", None, &q).await?;
        if !a.ok() {
            return Err(odd(format!("OpenBao refused the login as `{role}`: {}", a.complaint())));
        }
        let o: Outer = a.read()?;
        Ok(Hidden::new(o.auth.client_token.as_bytes().to_vec()))
    }
}

const REPLACE: Duration = Duration::from_secs(3600);
const LIVES: Duration = Duration::from_secs(24 * 3600);

/// The day token. It is replaced every hour, and an old one is used while a login fails.
pub struct Session {
    pub key: LoginKey,
    token: Mutex<Option<(Hidden, Instant)>>,
}
impl Session {
    pub fn new(key: LoginKey) -> Session {
        Session { key, token: Mutex::new(None) }
    }
    pub async fn token(&self, bao: &Bao) -> Result<Hidden, Fault> {
        let mut t = self.token.lock().await;
        let old = t.as_ref().filter(|(_, at)| at.elapsed() < LIVES);
        if let Some((token, at)) = old
            && at.elapsed() < REPLACE
        {
            return Ok(token.clone());
        }
        match (self.key.log_in(bao, "courier").await, old) {
            (Ok(new), _) => {
                *t = Some((new.clone(), Instant::now()));
                Ok(new)
            }
            (Err(_), Some((token, _))) => Ok(token.clone()),
            (Err(e), None) => Err(e),
        }
    }
    /// After a refusal: the next use logs in again.
    pub async fn forget(&self) {
        *self.token.lock().await = None;
    }
}
