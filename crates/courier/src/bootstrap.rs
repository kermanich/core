//! Brings an empty OpenBao into the state that the courier needs. Used once by `kermanich setup`;
//! after an interruption it goes on where it stopped.
use crate::bao::{Bao, Health, odd};
use base64::Engine;
use kermanich_proto::{Fault, secrets::Hidden};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use std::time::Duration;
use zeroize::Zeroizing;

const COURIER: &str = r#"
path "secrets/data/*" { capabilities = ["create", "read"] }
path "identity-ca/sign/workload" { capabilities = ["update"] }
path "identity-ca/cert/ca" { capabilities = ["read"] }
path "signing/sign/workload-token/sha2-256" { capabilities = ["update"] }
path "signing/keys/workload-token" { capabilities = ["read"] }
"#;
/// Only for the moment in which a key for tokens is added or removed.
const KEYS: &str = r#"
path "signing/keys/workload-token/rotate" { capabilities = ["update"] }
path "signing/keys/workload-token/config" { capabilities = ["update"] }
"#;
/// The courier decides who gets what. OpenBao only checks the form.
const MEMBERS: &str = r#"
path "sys/storage/raft/configuration" { capabilities = ["read"] }
path "sys/storage/raft/remove-peer" { capabilities = ["update"] }
"#;
/// The answer is encrypted with the key that unlocks OpenBao.
const BACKUP: &str = r#"
path "sys/storage/raft/snapshot" { capabilities = ["read"] }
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
pub async fn configure(
    bao: &Bao,
    birth: &Birth,
    courier_public_pem: &str,
    installation: &str,
    test: bool,
) -> Result<(), Fault> {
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
    if !mounts["data"]["identity-ca/"].is_object() {
        let lives = json!({"max_lease_ttl": "87600h"});
        call("POST", "sys/mounts/identity-ca", json!({"type": "pki", "config": lives})).await?;
    }
    let known: Json = bao.json("GET", "identity-ca/cert/ca", Some(&token), &Json::Null).await?.read()?;
    if known["data"]["certificate"].as_str().is_none_or(str::is_empty) {
        // Five years, because nothing replaces it yet. The design has six months.
        let root = json!({"common_name": root_name(installation, test), "key_type": "ec", "key_bits": 256,
            "ttl": "43800h", "issuer_name": "first", "uri_sans": format!("spiffe://{}", trust_domain(installation))});
        call("POST", "identity-ca/root/generate/internal", root).await?;
    }
    let role = json!({
        "key_type": "ec", "key_bits": 256, "ttl": "24h", "max_ttl": "24h", "not_before_duration": "60s",
        "allowed_uri_sans": format!("spiffe://{}/w/*", trust_domain(installation)), "allow_any_name": true,
        "enforce_hostnames": false, "cn_validations": ["disabled"], "allow_ip_sans": false,
        "use_csr_common_name": false, "use_csr_sans": false, "no_store": true, "server_flag": true,
        "client_flag": true, "key_usage": ["DigitalSignature"], "basic_constraints_valid_for_non_ca": true,
    });
    call("POST", "identity-ca/roles/workload", role).await?;
    if !mounts["data"]["signing/"].is_object() {
        call("POST", "sys/mounts/signing", json!({"type": "transit"})).await?;
    }
    // The answer for a key that exists already is its description, and nothing is changed.
    let key = json!({"type": "rsa-2048", "exportable": false, "allow_plaintext_backup": false});
    call("POST", "signing/keys/workload-token", key).await?;
    let made: Json = call("GET", "signing/keys/workload-token", Json::Null).await?.read()?;
    if made["data"]["exportable"] != false || made["data"]["allow_plaintext_backup"] != false {
        return Err(odd("OpenBao made a key for tokens that can be taken out"));
    }
    for (name, policy) in
        [("courier", COURIER), ("destroy", DESTROY), ("members", MEMBERS), ("backup", BACKUP), ("keys", KEYS)]
    {
        call("PUT", &format!("sys/policies/acl/{name}"), json!({"policy": policy})).await?;
    }
    let logins: Json = call("GET", "sys/auth", Json::Null).await?.read()?;
    if !logins["data"]["hosts/"].is_object() {
        call("POST", "sys/auth/hosts", json!({"type": "jwt"})).await?;
    }
    let keys = json!({"jwt_validation_pubkeys": [courier_public_pem], "jwt_supported_algs": ["EdDSA"]});
    call("POST", "auth/hosts/config", keys).await?;
    for (name, lives) in
        [("courier", "24h"), ("destroy", "1m"), ("members", "1m"), ("backup", "15m"), ("keys", "1m")]
    {
        let role = json!({
            "role_type": "jwt", "user_claim": "sub", "bound_audiences": ["openbao"], "bound_subject": name,
            "token_type": "batch", "token_ttl": lives, "token_max_ttl": lives, "token_policies": [name],
            "token_no_default_policy": true,
        });
        call("POST", &format!("auth/hosts/role/{name}"), role).await?;
    }
    Ok(())
}

/// The name of the authority. Also says for ever whether this is an installation for tests: OpenBao makes the
/// certificate once, and the courier has no right to make another one.
pub fn root_name(installation: &str, test: bool) -> String {
    format!("{installation}{} workloads", if test { " test" } else { "" })
}
/// Whether a certificate has exactly this name: the identifier of `commonName` (2.5.4.3), and then the text.
pub fn is_named(pem: &str, name: &str) -> bool {
    let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    let Ok(der) = base64::engine::general_purpose::STANDARD.decode(body.trim()) else { return false };
    // UTF8String or PrintableString. Names here are far shorter than 128 bytes.
    [0x0c, 0x13].into_iter().any(|kind| {
        let mut want = vec![0x06, 0x03, 0x55, 0x04, 0x03, kind, name.len() as u8];
        want.extend(name.as_bytes());
        name.len() < 128 && der.windows(want.len()).any(|w| w == want)
    })
}

/// The first part of every name of a workload.
pub fn trust_domain(installation: &str) -> String {
    format!("{installation}.internal")
}

/// The last step. Afterwards only three of the five recovery shares can make a new root token.
/// Everything that OpenBao has, from the member that is active. A standby gives what it has itself, without a word, and
/// that can be old: cut off from the others, it had none of 50 new secrets. Or it answers with a redirect
/// (`alwaysRedirectPaths` in `internal/http/handler.go` of 2.7.4), which is not followed. `others` are the members that
/// our own core knows. The login is made there too: our own one may hang, or be cut off, and then it refuses even that
/// (307 on machines). So nothing goes to a member that does not say that it is the active one.
pub async fn save(
    here: &Bao,
    others: &[Bao],
    key: &crate::login::LoginKey,
    to: &mut std::fs::File,
) -> Result<(), Fault> {
    use std::io::Seek;
    const NONE: &str = "no member of OpenBao is the active one, as far as this machine can see";
    let none = |more: String| odd(format!("{NONE}{more}")).fix("kermanich doctor on each member");
    let mut why = none(String::new());
    let begin = std::time::Instant::now();
    // The active one may change in the middle. What came until then is thrown away.
    while begin.elapsed() < std::time::Duration::from_secs(30) {
        for bao in std::iter::once(here).chain(others) {
            match bao.health().await {
                Ok(Health::Active) => {}
                Ok(_) => continue,
                Err(f) => {
                    why = none(format!(". One of them: {}", f.text));
                    continue;
                }
            }
            let token = match key.log_in(bao, "backup").await {
                Ok(t) => t,
                Err(f) if f.text.contains("could not be found") => {
                    let from_before =
                        "this OpenBao is from before there were backups. It needs a new installation";
                    return Err(f.fix(from_before));
                }
                Err(f) => {
                    why = f;
                    continue;
                }
            };
            to.set_len(0).and_then(|()| to.rewind()).map_err(|e| odd(format!("cannot be stored: {e}")))?;
            match bao.download("sys/storage/raft/snapshot", &token, to).await {
                // Another one may have taken over meanwhile, and know more.
                Ok(()) if bao.health().await == Ok(Health::Active) => return Ok(()),
                Ok(()) => why = odd("another member of OpenBao became the active one in the middle"),
                Err(f) => why = f,
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
    Err(why)
}
/// Replaces everything in a new, empty OpenBao that has the same seal key. Its own tokens end with that.
pub async fn restore(bao: &Bao, birth: &Birth, snapshot: Vec<u8>) -> Result<(), Fault> {
    let token = Hidden::new(birth.root_token.as_bytes().to_vec());
    bao.upload("sys/storage/raft/snapshot-force", &token, Hidden::new(snapshot)).await
}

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
    /// With more than one machine.
    pub cluster: Option<Cluster<'a>>,
}
/// OpenBao on several machines. Only who has the key to `certificate` may connect, so nobody without the
/// kit of a member gets as far as a login.
pub struct Cluster<'a> {
    pub node: &'a str,
    pub address: std::net::Ipv4Addr,
    /// Members that a new one asks. Empty on the first.
    pub join: &'a [std::net::Ipv4Addr],
    /// Trusted as it is: one certificate for all members.
    pub certificate: &'a str,
    pub key: &'a str,
}
/// Name in that certificate.
pub const CLUSTER_NAME: &str = "openbao.kermanich.internal";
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
            cluster: more,
        } = self;
        let cluster = port + 1;
        let (mut id, mut at, mut scheme, mut tls) =
            ("1", "127.0.0.1".to_owned(), "http", "  tls_disable = true\n".to_owned());
        let mut join = String::new();
        if let Some(Cluster { node, address, join: l, certificate, key }) = more {
            (id, at, scheme) = (node, address.to_string(), "https");
            tls = format!(
                "  tls_cert_file = \"{certificate}\"\n  tls_key_file = \"{key}\"\n  tls_client_ca_file = \"{certificate}\"\n  \
                 tls_require_and_verify_client_cert = true\n  tls_min_version = \"tls13\"\n"
            );
            for a in *l {
                join += &format!(
                    "  retry_join {{\n    leader_api_addr = \"https://{a}:{port}\"\n    leader_tls_servername = \"{CLUSTER_NAME}\"\n    \
                     leader_ca_cert_file = \"{certificate}\"\n    leader_client_cert_file = \"{certificate}\"\n    \
                     leader_client_key_file = \"{key}\"\n  }}\n"
                );
            }
        }
        format!(
            r#"# Written by `kermanich setup`.
cluster_name = "kermanich"
cluster_addr = "https://{at}:{cluster}"
api_addr = "{scheme}://{at}:{port}"
ui = false
raw_storage_endpoint = false
seal "static" {{
  current_key_id = "1"
  current_key = "file://{seal_key}"
}}
storage "raft" {{
  path = "{folder}"
  node_id = "{id}"
{join}}}
listener "unix" {{
  address = "{socket}"
  socket_mode = "{socket_mode}"
  socket_user = "{user}"
  socket_group = "{group}"
}}
listener "tcp" {{
  address = "{at}:{port}"
{tls}}}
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
