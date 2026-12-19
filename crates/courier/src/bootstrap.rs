//! Brings an empty OpenBao into the state that the courier needs. Used once by `kermanich setup`;
//! after an interruption it goes on where it stopped.
use crate::bao::{Bao, Health, odd};
use kermanich_proto::{Fault, secrets::Hidden};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::time::Duration;
use zeroize::Zeroizing;

const COURIER: &str = r#"
path "secrets/data/*" { capabilities = ["create", "read"] }
"#;
const DESTROY: &str = r#"
path "secrets/metadata/*" { capabilities = ["delete"] }
"#;

/// What OpenBao gives out once. Kept in a file of root until the work is done.
#[derive(Serialize, Deserialize)]
pub struct Birth {
    pub root_token: Zeroizing<String>,
    #[serde(rename = "recovery_keys_base64")]
    pub shares: Vec<Zeroizing<String>>,
}

pub async fn wait_for(bao: &Bao, want: &[Health], seconds: u64) -> Result<Health, Fault> {
    let mut last = odd("OpenBao did not start");
    for _ in 0..seconds * 5 {
        match bao.health().await {
            Ok(h) if want.contains(&h) => return Ok(h),
            Ok(h) => last = odd(format!("OpenBao stays in the state {h:?}")).fix("journalctl -u openbao"),
            Err(e) => last = e,
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Err(last)
}

pub async fn initialize(bao: &Bao) -> Result<Birth, Fault> {
    let a =
        bao.json("PUT", "sys/init", None, &json!({"recovery_shares": 5, "recovery_threshold": 3})).await?;
    if !a.ok() {
        return Err(odd(format!("OpenBao cannot be initialised: {}", a.complaint())));
    }
    a.read()
}

/// Mounts, limits, policies and login. Every step can be repeated.
pub async fn configure(bao: &Bao, birth: &Birth, courier_public_pem: &str) -> Result<(), Fault> {
    let token = Hidden::new(birth.root_token.as_bytes().to_vec());
    let call = async |method: &str, path: &str, body: Json| {
        let a = bao.json(method, path, Some(&token), &body).await?;
        if a.ok() { Ok(a) } else { Err(odd(format!("{path}: {}", a.complaint()))) }
    };
    let mounts: Json = call("GET", "sys/mounts", Json::Null).await?.read()?;
    if !mounts["data"]["secrets/"].is_object() {
        call("POST", "sys/mounts/secrets", json!({"type": "kv", "options": {"version": "2"}})).await?;
    }
    // A fresh mount refuses work for a moment.
    let limits = json!({"max_versions": 1, "cas_required": true});
    let mut tries = 0;
    while let Err(e) = call("POST", "secrets/config", limits.clone()).await {
        tries += 1;
        if tries > 50 {
            return Err(e);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let set: Json = call("GET", "secrets/config", Json::Null).await?.read()?;
    if set["data"]["max_versions"] != 1 || set["data"]["cas_required"] != true {
        return Err(odd("OpenBao did not keep the limits for versions"));
    }
    for (name, policy) in [("courier", COURIER), ("destroy", DESTROY)] {
        call("PUT", &format!("sys/policies/acl/{name}"), json!({"policy": policy})).await?;
    }
    let logins: Json = call("GET", "sys/auth", Json::Null).await?.read()?;
    if !logins["data"]["hosts/"].is_object() {
        call("POST", "sys/auth/hosts", json!({"type": "jwt"})).await?;
    }
    let keys = json!({"jwt_validation_pubkeys": [courier_public_pem], "jwt_supported_algs": ["EdDSA"]});
    call("POST", "auth/hosts/config", keys).await?;
    for (name, lives) in [("courier", "24h"), ("destroy", "1m")] {
        let role = json!({
            "role_type": "jwt", "user_claim": "sub", "bound_audiences": ["openbao"], "bound_subject": name,
            "token_type": "batch", "token_ttl": lives, "token_max_ttl": lives, "token_policies": [name],
            "token_no_default_policy": true,
        });
        call("POST", &format!("auth/hosts/role/{name}"), role).await?;
    }
    Ok(())
}

/// The last step. Afterwards only three of the five recovery shares can make a new root token.
pub async fn revoke_root(bao: &Bao, birth: &Birth) -> Result<(), Fault> {
    let token = Hidden::new(birth.root_token.as_bytes().to_vec());
    bao.json("POST", "auth/token/revoke-self", Some(&token), &Json::Null).await?;
    // A refused lookup is the proof. After an interruption the token may be gone already.
    let a = bao.json("GET", "auth/token/lookup-self", Some(&token), &Json::Null).await?;
    if a.status == 403 { Ok(()) } else { Err(odd("the root token of OpenBao still works")) }
}

/// The configuration file of OpenBao. Raft needs a TCP listener. The unit has a network of its own
/// with nothing in it, so nobody reaches that one, and the Unix socket is the only way in.
pub struct Config<'a> {
    pub folder: &'a str,
    pub seal_key: &'a str,
    pub socket: &'a str,
    pub socket_mode: &'a str,
    /// User and group. OpenBao ignores the mode without a word unless all three are set.
    pub socket_owner: (&'a str, &'a str),
    pub port: u16,
    pub audit: [&'a str; 2],
}
impl Config<'_> {
    pub fn text(&self) -> String {
        let Config {
            folder,
            seal_key,
            socket,
            socket_mode,
            socket_owner: (user, group),
            port,
            audit: [one, two],
        } = self;
        let cluster = port + 1;
        format!(
            r#"# Written by `kermanich setup`.
cluster_name = "kermanich"
cluster_addr = "https://127.0.0.1:{cluster}"
api_addr = "http://127.0.0.1:{port}"
ui = false
raw_storage_endpoint = false
seal "static" {{
  current_key_id = "1"
  current_key = "file://{seal_key}"
}}
storage "raft" {{
  path = "{folder}"
  node_id = "1"
}}
listener "unix" {{
  address = "{socket}"
  socket_mode = "{socket_mode}"
  socket_user = "{user}"
  socket_group = "{group}"
}}
listener "tcp" {{
  address = "127.0.0.1:{port}"
  tls_disable = true
}}
audit "file" "one" {{
  options {{ file_path = "{one}" }}
}}
audit "file" "two" {{
  options {{ file_path = "{two}" }}
}}
"#
        )
    }
}

pub fn random_key() -> std::io::Result<Zeroizing<[u8; 32]>> {
    let mut b = Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut *b).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(b)
}
