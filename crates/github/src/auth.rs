//! Sign-in as a GitHub App.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as URL};
use kermanich_proto::{BoxFuture, Fault};
use ring::{rand::SystemRandom, rsa::KeyPair, signature::RSA_PKCS1_SHA256};
use rustls::pki_types::{PrivatePkcs1KeyDer, pem::PemObject};
use serde_json::{Value as Json, json};

/// Whoever holds the private key of the App. It gives a finished token for the App and never the key.
pub trait Signer: Send + Sync {
    fn token<'a>(&'a self, app: &'a str, now_seconds: u64) -> BoxFuture<'a, Result<String, Fault>>;
}

/// What a token is for. Each use has its own token with only these permissions, for one repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Need {
    /// Pull requests, their files, comments and checks.
    Read,
    WriteChecks,
    /// Covers the comments of pull requests too.
    WritePulls,
    /// For Git over HTTPS.
    ReadContents,
    /// Only for repositories where a promotion commits.
    WriteContents,
}
impl Need {
    pub(crate) fn permissions(self) -> Json {
        match self {
            Need::Read => json!({"metadata": "read", "pull_requests": "read", "checks": "read"}),
            Need::WriteChecks => json!({"checks": "write"}),
            Need::WritePulls => json!({"pull_requests": "write"}),
            Need::ReadContents => json!({"contents": "read"}),
            Need::WriteContents => json!({"contents": "write"}),
        }
    }
}

/// GitHub allows 10 minutes into the future. Eight leave room for a clock that is ahead of theirs;
/// one minute in the past, as they advise, is for the opposite.
const PAST: u64 = 60;
const FUTURE: u64 = 480;

/// The token that proves to be the App (RS256). For the courier, which holds the key.
pub fn jwt(app: &str, now_seconds: u64, pkcs1_pem: &str) -> Result<String, Fault> {
    let bad = || {
        Fault::new("BadKey", "the private key of the GitHub App cannot be used")
            .fix("store the .pem file that GitHub made for the App, unchanged")
    };
    let der = PrivatePkcs1KeyDer::from_pem_slice(pkcs1_pem.as_bytes()).map_err(|_| bad())?;
    let key = KeyPair::from_der(der.secret_pkcs1_der()).map_err(|_| bad())?;
    let claims = json!({"iat": now_seconds.saturating_sub(PAST), "exp": now_seconds + FUTURE, "iss": app});
    let text = format!("{}.{}", URL.encode(r#"{"alg":"RS256","typ":"JWT"}"#), URL.encode(claims.to_string()));
    let mut signature = vec![0; key.public().modulus_len()];
    key.sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), text.as_bytes(), &mut signature).map_err(|_| bad())?;
    Ok(format!("{text}.{}", URL.encode(signature)))
}
