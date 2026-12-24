//! The courier: the only client of OpenBao. It decides who may have which version of a secret, from
//! the placement table and from nothing that a request says, and encrypts values for one node.
pub mod audit;
pub mod backups;
pub mod bao;
pub mod bootstrap;
pub mod brought;
pub mod keys;
pub mod login;
pub mod own;
mod token;

use audit::Audit;
use bao::{Bao, Health, Values, body_of, odd, values_of};
use hpke::{
    Deserializable, OpModeS, Serializable, aead::ChaCha20Poly1305, kdf::HkdfSha256, kem::X25519HkdfSha256,
};
use kermanich_model::Id;
use kermanich_proto::{Fault, mode::Says, secrets::*, tls::PublicKey, wire};
use login::Session;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

type Kem = X25519HkdfSha256;
const INFO: &[u8] = b"kermanich envelope 1";
/// All values of one version together.
const MAX_VALUES: usize = 64 << 10;

/// Who a user ID of the kernel is for us.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caller {
    /// The node agent.
    Root,
    Core,
    Engine,
    /// Lends credentials of AWS. It gets its own certificate and nothing else.
    Broker,
    Nobody,
}

pub struct Courier {
    pub installation: String,
    /// What `installation.yaml` says about tests.
    pub file: Says,
    pub bao: Bao,
    pub session: Session,
    pub audit: Audit,
    /// Written by the core before it needs a delivery.
    pub placements: PathBuf,
    /// One file per node with its public key.
    pub nodes: PathBuf,
    /// Names of the keys for tokens that were seen. A version never changes.
    pub token_keys: Mutex<BTreeMap<u32, String>>,
    /// The place of the backups and its login, as JSON.
    pub login: PathBuf,
    /// The same of the place from before. It only reads there.
    pub old_login: PathBuf,
    pub said: backups::Said,
}

fn refused(what: &str) -> Fault {
    Fault::new("NotAllowed", what)
}
fn path_of(v: &VersionRef) -> String {
    format!("{}/{}/{}", v.namespace, v.secret, v.version)
}
fn fields(v: &VersionRef) -> Vec<(&'static str, String)> {
    vec![
        ("namespace", v.namespace.to_string()),
        ("secret", v.secret.to_string()),
        ("version", v.version.to_string()),
    ]
}

enum Found {
    Values(Values),
    /// The active member says that this version does not exist.
    Nothing,
    /// It existed once and was deleted. Its name is never used again.
    Deleted,
}

impl Courier {
    pub async fn answer(&self, who: Caller, uid: u32, q: Request) -> Result<Reply, Fault> {
        let allowed = match q {
            Request::NodeKey { .. }
            | Request::Envelope { .. }
            | Request::Certificate { .. }
            | Request::Token { .. }
            | Request::BackupFile { .. } => {
                // From the node on this machine, or from the core for a node elsewhere, whose key it has
                // checked. Only the node itself can open the answer.
                matches!(who, Caller::Root | Caller::Core)
            }
            // The core needs addresses and logins for alerts. Only for an object that the table lists.
            Request::Use { .. } => matches!(who, Caller::Engine | Caller::Core),
            Request::Health | Request::Standing | Request::Authority | Request::Mode => {
                matches!(who, Caller::Core | Caller::Root)
            }
            Request::BrokerCertificate { .. } => who == Caller::Broker,
            _ => who == Caller::Core,
        };
        if !allowed {
            return Err(refused(&format!("the user with ID {uid} may not ask this")));
        }
        match q {
            Request::Generate { what, keys } => self.generate(uid, &what, &keys).await,
            Request::Store { what, keys } => self.store(uid, &what, keys).await,
            Request::Copy { from, to } => self.copy(uid, &from, &to).await,
            Request::Show { what } => self.show(uid, &what).await,
            Request::Use { what, for_object } => self.use_by(uid, &what, &for_object).await,
            Request::Envelope { copy, node } => self.envelope(uid, &copy, &node).await,
            Request::Certificate { copy, node, csr } => self.certificate(uid, &copy, &node, &csr).await,
            Request::Token { copy, node, audience } => self.token(uid, &copy, &node, &audience).await,
            Request::TokenKeys => Ok(Reply::TokenKeys(self.keys_for_tokens().await?)),
            Request::NewTokenKey => self.new_token_key(uid).await,
            Request::DropTokenKeys { before } => self.drop_token_keys(uid, before).await,
            Request::RetireMember { address, up } => self.retire_member(uid, &address, up.as_deref()).await,
            Request::NodeKey { node, public, identity } => self.node_key(uid, &node, &public, identity),
            Request::Forget { what, permit } => self.forget(uid, &what, &permit).await,
            Request::Exists { what } => {
                Ok(Reply::Exists(matches!(self.read(&what).await?, Found::Values(_))))
            }
            Request::Health => Ok(Reply::Health(self.health().await)),
            Request::Standing => Ok(Reply::Standing(self.standing().await?)),
            Request::KeyPair { what, purpose } => self.key_pair(uid, &what, purpose).await,
            Request::SignAs { what, text } => self.sign_as(uid, &what, &text).await,
            Request::SigningRequest { what, name } => self.signing_request(uid, &what, &name).await,
            Request::BrokerCertificate { csr } => {
                let name = self.name_of(BROKER);
                self.log("BrokerCertificate", uid, &[("name", name.clone())])?;
                self.signed(&csr, BROKER, &name, "1h").await
            }
            Request::Authority => self.authority().await,
            Request::PageAuthority { what, name, only } => {
                self.page_authority(uid, &what, &name, &only).await
            }
            Request::SignPage { authority, what, hosts, days } => {
                self.sign_page(uid, &authority, &what, &hosts, days).await
            }
            Request::Mac { what, object, algorithm, text } => {
                self.mac(uid, &what, &object, &algorithm, &text).await
            }
            Request::CheckPage { what, object, name } => self.check_page(uid, &what, &object, &name).await,
            Request::Mode => Ok(Reply::Mode(self.mode().await)),
            Request::BackupFile { node, volume, number, ask } => {
                self.backup_file(uid, &node, &volume, number, &ask).await
            }
        }
    }

    fn log(&self, what: &str, uid: u32, f: &[(&str, String)]) -> Result<(), Fault> {
        self.audit.write(what, uid, f).map_err(|e| {
            Fault::new(
                "NoAudit",
                format!("the audit file cannot be written: {e}. Nothing is delivered without it"),
            )
            .fix("kermanich doctor")
        })
    }

    /// One call with the day token, and once more with a fresh one if it is refused.
    async fn with_token(&self, method: &str, path: &str, body: &Hidden) -> Result<bao::Answer, Fault> {
        let token = self.session.token(&self.bao).await?;
        let a = self.bao.call(method, path, Some(&token), body.clone()).await?;
        if a.status != 403 {
            return Ok(a);
        }
        self.session.forget().await;
        let token = self.session.token(&self.bao).await?;
        self.bao.call(method, path, Some(&token), body.clone()).await
    }

    /// What our own OpenBao says. `None`: it is not the active one and does not know this version. Then nobody can say
    /// from here whether it was lost, comes in a moment, or never was.
    async fn look(&self, v: &VersionRef) -> Result<Option<Found>, Fault> {
        let path = format!("secrets/data/{}", path_of(v));
        for round in 0..2 {
            let a = self.with_token("GET", &path, &Hidden::new(vec![])).await?;
            match a.status {
                200 => {
                    let values =
                        values_of(&a)?.ok_or_else(|| odd("OpenBao gave a version without content"))?;
                    return Ok(Some(Found::Values(values)));
                }
                // A deleted version still has its metadata.
                404 if a.read::<serde_json::Value>()?["data"]["metadata"].is_object() => {
                    return Ok(Some(Found::Deleted));
                }
                404 => {}
                _ => return Err(odd(format!("OpenBao cannot read this version ({})", a.status))),
            }
            // "Not found" counts when the active member says it, so it must be active both before and after
            // the second question.
            if self.bao.health().await? != Health::Active {
                return Ok(None);
            }
            if round == 1 {
                return Ok(Some(Found::Nothing));
            }
        }
        unreachable!("the second round always returns")
    }
    /// `NotSure` is no "no": whoever gets it waits.
    async fn read(&self, v: &VersionRef) -> Result<Found, Fault> {
        // What was just written needs a moment to get here.
        for _ in 0..10 {
            if let Some(f) = self.look(v).await? {
                return Ok(f);
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let text = "this machine's OpenBao is not the active one and does not have this version. That does not mean \
                    that it is lost: only the active one can say so. It waits until the version arrives, or until the \
                    core leads on the machine where OpenBao is active";
        Err(Fault::new("NotSure", text).fix(
            "nothing at first: it is tried again. If it stays, restart kermanich-core on the member that leads \
             (kermanich member list), until it leads where OpenBao is active (kermanich doctor)",
        ))
    }
    /// The version as it is, or made now. If this OpenBao is not sure, it is made as well: it hands the write to the
    /// active one, which only takes a version that is not there (`cas` 0). So nothing is ever replaced.
    async fn read_or_make(
        &self,
        v: &VersionRef,
        fresh: impl FnOnce() -> Result<Values, Fault>,
    ) -> Result<Values, Fault> {
        let deleted = || Err(refused("this version was deleted. Make a new version"));
        match self.look(v).await? {
            Some(Found::Values(x)) => return Ok(x),
            Some(Found::Deleted) => return deleted(),
            Some(Found::Nothing) | None => {}
        }
        let new = fresh()?;
        if self.create(v, &new).await? {
            return Ok(new);
        }
        // Somebody was faster, or our own answer from before was lost. What is there counts.
        match self.read(v).await? {
            Found::Values(x) => Ok(x),
            Found::Deleted => deleted(),
            Found::Nothing => Err(odd("OpenBao refused to create this version").fix("kermanich doctor")),
        }
    }
    async fn must_read(&self, v: &VersionRef) -> Result<Values, Fault> {
        match self.read(v).await? {
            Found::Values(x) => Ok(x),
            _ => Err(Fault::new(
                "NotStored",
                format!("version {} of the secret {} has no value", v.version, v.secret),
            )
            .fix("kermanich secret set Secret/<name> --key <key>")),
        }
    }
    /// True if this call made the version. The policy allows to create and not to change, so a
    /// version that exists can never be replaced, whatever happens here.
    async fn create(&self, v: &VersionRef, values: &Values) -> Result<bool, Fault> {
        let a = self.with_token("POST", &format!("secrets/data/{}", path_of(v)), &body_of(values)).await?;
        match a.status {
            200 | 204 => Ok(true),
            // "Exists" is one of both: no right to change it, or the wrong version.
            400 | 403 => Ok(false),
            s => Err(odd(format!("OpenBao did not store the version ({s})"))),
        }
    }

    async fn generate(&self, uid: u32, v: &VersionRef, keys: &[(String, Recipe)]) -> Result<Reply, Fault> {
        check_names(keys.iter().map(|k| &k.0))?;
        self.read_or_make(v, || {
            let values =
                keys.iter().map(|(k, r)| Ok((k.clone(), make(r)?))).collect::<Result<Values, Fault>>()?;
            check_size(&values)?;
            self.log("Generate", uid, &fields(v))?;
            Ok(values)
        })
        .await?;
        Ok(Reply::Ok)
    }
    async fn store(&self, uid: u32, v: &VersionRef, mut keys: Values) -> Result<Reply, Fault> {
        check_names(keys.iter().map(|k| &k.0))?;
        check_size(&keys)?;
        keys.sort_by(|a, b| a.0.cmp(&b.0));
        self.log("Store", uid, &fields(v))?;
        if self.create(v, &keys).await? {
            return Ok(Reply::Ok);
        }
        match self.read(v).await? {
            Found::Values(old) if equal(&old, &keys) => Ok(Reply::Ok),
            Found::Nothing => Err(odd("OpenBao refused to create this version").fix("kermanich doctor")),
            _ => Err(Fault::new("Exists", "this version exists with other content. Versions never change")),
        }
    }
    /// The core has no part in it but the two names. In production a secret has one place, so nothing is copied there.
    async fn copy(&self, uid: u32, from: &VersionRef, to: &VersionRef) -> Result<Reply, Fault> {
        if !self.mode().await.is_test() {
            return Err(refused("this is not a test installation, so no secret is copied"));
        }
        // Whoever asks again gets what the first copy holds, also when the source is gone by then.
        match self.read(to).await? {
            Found::Values(_) => return Ok(Reply::Ok),
            Found::Deleted => return Err(refused("this version was deleted. Make a new version")),
            Found::Nothing => {}
        }
        let values = self.must_read(from).await?;
        let mut f = fields(to);
        f.push(("from", from.secret.to_string()));
        f.push(("from_version", from.version.to_string()));
        self.log("Copy", uid, &f)?;
        if self.create(to, &values).await? || matches!(self.read(to).await?, Found::Values(_)) {
            return Ok(Reply::Ok);
        }
        Err(odd("OpenBao refused to create this version").fix("kermanich doctor"))
    }
    async fn show(&self, uid: u32, v: &VersionRef) -> Result<Reply, Fault> {
        if !self.mode().await.is_test() {
            return Err(refused("this is not a test installation, so nobody is shown a secret"));
        }
        self.log("Show", uid, &fields(v))?;
        Ok(Reply::Values(self.must_read(v).await?))
    }
    async fn forget(&self, uid: u32, what: &[VersionRef], permit: &str) -> Result<Reply, Fault> {
        if permit.is_empty() {
            return Err(refused("deleting a version needs a permit"));
        }
        let p = self.placements()?;
        let used: BTreeSet<&VersionRef> =
            p.copies.iter().flat_map(|c| &c.secrets).chain(p.uses.iter().map(|u| &u.1)).collect();
        if let Some(v) = what.iter().find(|v| used.contains(v)) {
            return Err(Fault::new(
                "InUse",
                format!("version {} of {} is still in use", v.version, v.secret),
            ));
        }
        let token = self.session.key.log_in(&self.bao, "destroy").await?;
        for v in what {
            let mut f = fields(v);
            f.push(("permit", permit.chars().take(200).collect()));
            self.log("Forget", uid, &f)?;
            let path = format!("secrets/metadata/{}", path_of(v));
            let a = self.bao.call("DELETE", &path, Some(&token), Hidden::new(vec![])).await?;
            if !a.ok() {
                return Err(odd(format!("OpenBao did not delete the version ({})", a.status)));
            }
        }
        Ok(Reply::Ok)
    }

    /// Read afresh each time. Without it nothing is delivered.
    fn placements(&self) -> Result<Placements, Fault> {
        let no =
            |e: String| Fault::new("NoPlacements", format!("cannot read {}: {e}", self.placements.display()));
        let b = std::fs::read(&self.placements).map_err(|e| no(e.to_string()))?;
        wire::decode(&b).map_err(|e| no(e.to_string()))
    }
    async fn use_by(&self, uid: u32, v: &VersionRef, object: &Id) -> Result<Reply, Fault> {
        if !self.placements()?.uses.iter().any(|(o, w)| o == object && w == v) {
            return Err(refused("this object may not use this version"));
        }
        let mut f = fields(v);
        f.push(("object", object.to_string()));
        self.log("Use", uid, &f)?;
        let values = self.must_read(v).await?;
        own::leaves(&values)?;
        Ok(Reply::Values(values))
    }
    async fn envelope(&self, uid: u32, copy: &Id, node: &Id) -> Result<Reply, Fault> {
        let p = self.placements()?;
        let placed = p.copies.iter().find(|c| c.copy == *copy && c.node == *node);
        let placed = placed.ok_or_else(|| refused("this copy is not placed on this node"))?;
        let public = self.known_key(node)?.ok_or_else(|| {
            Fault::new("NoNodeKey", "the key of this node is not known")
                .fix("systemctl restart kermanich-node")
        })?;
        let mut values = Vec::with_capacity(placed.secrets.len());
        for v in &placed.secrets {
            let mut f = fields(v);
            f.extend([("copy", copy.to_string()), ("node", node.to_string())]);
            self.log("Envelope", uid, &f)?;
            let of_version = self.must_read(v).await?;
            own::leaves(&of_version)?;
            values.push((v.clone(), of_version));
        }
        let failed = |_| Fault::new("Internal", "the envelope cannot be made");
        let bound_to = wire::encode(&(&self.installation, copy, node)).map_err(failed)?;
        let plain = Hidden::new(wire::encode(&Opened { values }).map_err(failed)?);
        let key = <Kem as hpke::Kem>::PublicKey::from_bytes(&public)
            .map_err(|_| Fault::new("NoNodeKey", "the key of this node is damaged"))?;
        let (part, ciphertext) = hpke::single_shot_seal::<ChaCha20Poly1305, HkdfSha256, Kem>(
            &OpModeS::Base,
            &key,
            INFO,
            plain.reveal(),
            &bound_to,
        )
        .map_err(|_| Fault::new("Internal", "the envelope cannot be sealed"))?;
        Ok(Reply::Envelope(Sealed { encapsulated: part.to_bytes().to_vec(), ciphertext, bound_to }))
    }

    /// The name comes from the placement table. OpenBao would accept any, and none.
    async fn certificate(&self, uid: u32, copy: &Id, node: &Id, csr: &[u8]) -> Result<Reply, Fault> {
        let p = self.placements()?;
        let placed = p.copies.iter().find(|c| c.copy == *copy && c.node == *node);
        let who = placed.and_then(|c| c.identity.clone());
        let who = who.ok_or_else(|| refused("this copy has no certificate on this node"))?;
        let name = self.name_of(who.as_str());
        let f = [("copy", copy.to_string()), ("node", node.to_string()), ("name", name.clone())];
        self.log("Certificate", uid, &f)?;
        self.signed(csr, who.as_str(), &name, "24h").await
    }
    fn name_of(&self, who: &str) -> String {
        format!("spiffe://{}/w/{who}", bootstrap::trust_domain(&self.installation))
    }
    /// The root certificate is made once by setup. The courier may read it, and nobody can change it.
    async fn mode(&self) -> Says {
        let ca = match self.authority().await {
            Ok(Reply::Authority { ca, .. }) => ca,
            Ok(_) => return Says::Unclear("OpenBao gave no certificate".into()),
            Err(f) => return Says::Unclear(format!("OpenBao cannot be asked: {}", f.text)),
        };
        match (&self.file, bootstrap::is_named(&ca, &bootstrap::root_name(&self.installation, true))) {
            (Says::Test, true) => Says::Test,
            (Says::Production, false) => Says::Production,
            (Says::Unclear(why), _) => Says::Unclear(why.clone()),
            (Says::Test, false) => Says::Unclear("installation.yaml says test, and OpenBao does not".into()),
            (Says::Production, true) => {
                Says::Unclear("OpenBao says test, and installation.yaml does not".into())
            }
        }
    }
    async fn authority(&self) -> Result<Reply, Fault> {
        let a = self.with_token("GET", "identity-ca/cert/ca", &Hidden::new(vec![])).await?;
        let a: serde_json::Value = if a.ok() { a.read()? } else { Default::default() };
        let ca = a["data"]["certificate"].as_str().filter(|c| !c.is_empty());
        let ca = ca.ok_or_else(|| odd("OpenBao does not show its authority for workloads"))?;
        Ok(Reply::Authority { ca: ca.trim().to_owned() + "\n", broker: self.name_of(BROKER) })
    }
    /// The role in OpenBao allows no name outside this installation and no more than 24 hours.
    async fn signed(&self, csr: &[u8], who: &str, name: &str, ttl: &str) -> Result<Reply, Fault> {
        let body = serde_json::json!({
            "csr": pem("CERTIFICATE REQUEST", csr), "common_name": who, "uri_sans": name,
            "exclude_cn_from_sans": true, "format": "pem", "ttl": ttl,
        });
        let body = Hidden::new(body.to_string().into_bytes());
        let a = self.with_token("POST", "identity-ca/sign/workload", &body).await?;
        if !a.ok() {
            return Err(odd(format!("OpenBao did not sign the certificate: {}", a.complaint())));
        }
        let a: serde_json::Value = a.read()?;
        let text =
            |k: &str| a["data"][k].as_str().filter(|s| !s.is_empty()).map(|s| s.trim().to_owned() + "\n");
        let (Some(chain), Some(ca), Some(until)) =
            (text("certificate"), text("issuing_ca"), a["data"]["expiration"].as_u64())
        else {
            return Err(odd("OpenBao gave an incomplete certificate"));
        };
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let from = now.as_millis() as u64;
        Ok(Reply::Certificate(Certificate { chain, ca, from, until: until * 1000 }))
    }
    async fn standing(&self) -> Result<Standing, Fault> {
        let active = match self.bao.health().await? {
            Health::Active => true,
            Health::Standby => false,
            _ => return Err(odd("OpenBao is locked, or was never set up")),
        };
        let (led, votes) = match active {
            false => (self.session.key.somebody_leads(&self.bao, Health::Standby).await.is_ok(), vec![]),
            true => {
                let token = self.session.key.log_in(&self.bao, "members").await?;
                let all = self.bao.servers(&token).await?;
                let votes = all.iter().filter(|s| s["voter"] == true);
                (true, votes.filter_map(host).map(str::to_owned).collect())
            }
        };
        // Last: never more than what the list above was read with.
        Ok(Standing { active, applied: self.bao.applied().await?, votes, led })
    }
    /// Nothing to do when no member has this address: a repetition, or a machine without OpenBao.
    async fn retire_member(&self, uid: u32, address: &str, up: Option<&[String]>) -> Result<Reply, Fault> {
        let token = self.session.key.log_in(&self.bao, "members").await?;
        let end = tokio::time::Instant::now() + Duration::from_secs(20);
        let all = loop {
            let all = self.bao.servers(&token).await?;
            let Some(why) = up.and_then(|up| no_majority_without(&all, address, up)) else { break all };
            // One that has just joined gets its vote after about ten seconds, and then this may go.
            if tokio::time::Instant::now() >= end {
                return Err(Fault::new("Refused", why));
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        };
        let here = |s: &&serde_json::Value| host(s) == Some(address);
        for id in all.iter().filter(here).filter_map(|s| s["node_id"].as_str()) {
            self.log("RetireMember", uid, &[("address", address.into()), ("member", id.into())])?;
            let q = serde_json::json!({"server_id": id});
            let a = self.bao.json("POST", "sys/storage/raft/remove-peer", Some(&token), &q).await?;
            if !a.ok() {
                return Err(odd(format!("OpenBao did not remove {id}: {}", a.complaint())));
            }
        }
        Ok(Reply::Ok)
    }

    fn known_key(&self, node: &Id) -> Result<Option<Vec<u8>>, Fault> {
        match std::fs::read(self.nodes.join(node.as_str())) {
            Ok(b) if b.len() == 32 => Ok(Some(b)),
            Ok(_) => Err(Fault::new("NoNodeKey", "the stored key of this node is damaged")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => {
                Err(Fault::new("NoNodeKey", format!("the stored key of this node cannot be read: {e}")))
            }
        }
    }
    fn node_key(
        &self,
        uid: u32,
        node: &Id,
        public: &[u8],
        identity: Option<PublicKey>,
    ) -> Result<Reply, Fault> {
        if <Kem as hpke::Kem>::PublicKey::from_bytes(public).is_err() {
            return Err(Fault::new("BadRequest", "a node key is an X25519 public key of 32 bytes"));
        }
        let path = self.nodes.join(node.as_str());
        // Who it was when the key came. In a file of its own, because older couriers read the first one.
        let whose = path.with_extension("identity");
        let wrong = |e: std::io::Error| Fault::new("Internal", format!("the node key cannot be stored: {e}"));
        let before = match std::fs::read(&whose) {
            Ok(b) => Some(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(wrong(e)),
        };
        let now = identity.map(|k| k.0.to_vec());
        let known = self.known_key(node)?;
        // A person has let this node in again with a new identity, so its key for envelopes is new as well.
        let replaced = matches!((&before, &now), (Some(b), Some(n)) if b != n);
        let named = || match &now {
            Some(n) if before.as_ref() != Some(n) => put(&whose, n).map_err(wrong),
            _ => Ok(()),
        };
        match &known {
            Some(k) if k == public => return named().map(|()| Reply::Ok),
            Some(_) if replaced => {
                self.log("NodeKeyReplaced", uid, &[("node", node.to_string())])?;
                // The identity comes last: if this breaks off between the two, asking again finishes it.
                put(&path, public).map_err(wrong)?;
                return named().map(|()| Reply::Ok);
            }
            Some(_) => return Err(refused("this node is known with another key")),
            None => {}
        }
        self.log("NodeKey", uid, &[("node", node.to_string())])?;
        let tmp = path.with_extension("new");
        let save = || {
            let _ = std::fs::remove_file(&tmp);
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
            f.write_all(public)?;
            f.sync_all()?;
            // A link never replaces a key that another request stored meanwhile.
            std::fs::hard_link(&tmp, &path)?;
            std::fs::remove_file(&tmp)?;
            std::fs::File::open(&self.nodes)?.sync_all()
        };
        save().map_err(wrong)?;
        named().map(|()| Reply::Ok)
    }

    async fn health(&self) -> Result<String, Fault> {
        let health = self.bao.health().await?;
        match health {
            Health::Active | Health::Standby => {}
            Health::Sealed => return Err(odd("OpenBao is locked").fix("journalctl -u openbao")),
            Health::NotInitialized => return Err(odd("OpenBao was never set up").fix("kermanich setup")),
        }
        // First, because without a leader a login can fail for that reason alone.
        self.session.key.somebody_leads(&self.bao, health).await?;
        self.session.token(&self.bao).await?;
        Ok("OpenBao is unlocked and accepts the courier".into())
    }
}

/// Replaces a file as a whole.
fn put(path: &std::path::Path, content: &[u8]) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    f.write_all(content)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)?;
    std::fs::File::open(path.parent().unwrap_or(std::path::Path::new("/")))?.sync_all()
}

fn pem(what: &str, der: &[u8]) -> String {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let text = STANDARD.encode(der);
    let lines: Vec<&str> = text.as_bytes().chunks(64).map(|c| std::str::from_utf8(c).unwrap_or("")).collect();
    format!("-----BEGIN {what}-----\n{}\n-----END {what}-----\n", lines.join("\n"))
}
fn check_names<'a>(keys: impl Iterator<Item = &'a String>) -> Result<(), Fault> {
    let mut seen = BTreeSet::new();
    for k in keys {
        let plain = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
        if k.is_empty() || k.len() > 253 || !k.bytes().all(plain) || !seen.insert(k) {
            return Err(Fault::new(
                "BadRequest",
                "a key has letters, digits, `.`, `_` and `-`, and appears once",
            ));
        }
    }
    if seen.is_empty() { Err(Fault::new("BadRequest", "a version needs at least one key")) } else { Ok(()) }
}
fn check_size(v: &Values) -> Result<(), Fault> {
    match v.iter().map(|x| x.1.reveal().len()).sum::<usize>() {
        0..=MAX_VALUES => Ok(()),
        _ => Err(Fault::new("TooLarge", "the values of one version are at most 64 KiB together")),
    }
}
/// Compares everything, whatever differs first.
fn equal(a: &Values, b: &Values) -> bool {
    let one = |x: &Hidden, y: &Hidden| {
        let (x, y) = (x.reveal(), y.reveal());
        x.len() == y.len() && x.iter().zip(y).fold(0, |d, (a, b)| d | (a ^ b)) == 0
    };
    a.len() == b.len() && a.iter().zip(b).fold(true, |ok, (x, y)| ok & (x.0 == y.0) & one(&x.1, &y.1))
}
fn make(r: &Recipe) -> Result<Hidden, Fault> {
    if let Recipe::Base64(n) = *r {
        use base64::{Engine, engine::general_purpose::STANDARD};
        return Ok(Hidden::new(STANDARD.encode(make(&Recipe::Bytes(n))?.reveal()).into_bytes()));
    }
    let (n, letters) = match *r {
        Recipe::Bytes(n) => (n as usize, false),
        Recipe::Password(n) => (n as usize, true),
        Recipe::Base64(_) => unreachable!("handled above"),
    };
    if !(1..=MAX_VALUES).contains(&n) {
        return Err(Fault::new("BadRequest", "a generated value has 1 to 65536 bytes"));
    }
    const ALPHABET: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut out = zeroize::Zeroizing::new(Vec::with_capacity(n));
    let mut b = zeroize::Zeroizing::new([0u8; 256]);
    while out.len() < n {
        getrandom::fill(&mut *b).map_err(|_| Fault::new("Internal", "the system has no random numbers"))?;
        let room = n - out.len();
        match letters {
            false => out.extend(b.iter().take(room)),
            // 248 is four times 62: larger bytes would prefer some letters.
            true => out.extend(b.iter().filter(|x| **x < 248).map(|x| ALPHABET[*x as usize % 62]).take(room)),
        }
    }
    Ok(Hidden::new(std::mem::take(&mut *out)))
}

fn host(server: &serde_json::Value) -> Option<&str> {
    server["address"].as_str()?.rsplit_once(':').map(|(host, _)| host)
}
/// Why OpenBao would have no majority without the member at `address`. It does not look itself: `RemovePeer` in
/// `internal/physical/raft/raft.go` of 2.7.4 removes whom it is told to, and then waits for votes that never come.
fn no_majority_without(servers: &[serde_json::Value], address: &str, up: &[String]) -> Option<String> {
    let votes = |s: &&serde_json::Value| s["voter"] == true;
    // Nothing changes for the votes.
    servers.iter().filter(votes).find(|s| host(s) == Some(address))?;
    let rest: Vec<&str> =
        servers.iter().filter(votes).filter_map(host).filter(|host| *host != address).collect();
    let (there, away): (Vec<&str>, Vec<&str>) =
        rest.iter().copied().partition(|host| up.iter().any(|u| u == host));
    if there.len() * 2 > rest.len() {
        return None;
    }
    Some(format!(
        "OpenBao would lose its majority, and with it every secret: without {address} it counts {} votes, and {} \
         does not answer. Leave {address} on until this has gone through",
        rest.len(),
        away.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn openbao_keeps_a_majority() {
        let all = |l: &[(&str, bool)]| -> Vec<serde_json::Value> {
            let one = |(a, v): &(&str, bool)| serde_json::json!({"address": format!("{a}:8201"), "voter": v});
            l.iter().map(one).collect()
        };
        let up = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // As it happened on machines: 2 is off, and 5 has just joined and has no vote yet.
        let mut l = [("1", true), ("2", true), ("3", true), ("5", false)];
        let why = no_majority_without(&all(&l), "3", &up(&["1", "5"])).unwrap();
        assert!(why.contains("counts 2 votes, and 2 does not answer"), "{why}");
        l[3].1 = true;
        assert_eq!(no_majority_without(&all(&l), "3", &up(&["1", "5"])), None);
        // A dead one may go as long as the others are there.
        assert_eq!(no_majority_without(&all(&l[..3]), "3", &up(&["1", "2"])), None);
        // One of two dead of five, while the other one still counts.
        let five = [("1", true), ("2", true), ("3", true), ("4", true), ("5", true)];
        assert_eq!(no_majority_without(&all(&five), "4", &up(&["1", "2", "3"])), None);
        // Nobody with this address, or one without a vote: nothing is lost.
        assert_eq!(no_majority_without(&all(&l), "9", &[]), None);
        assert_eq!(no_majority_without(&all(&[("1", true), ("5", false)]), "5", &[]), None);
    }
    #[test]
    fn recipes() {
        let p = make(&Recipe::Password(1000)).unwrap();
        assert!(p.reveal().len() == 1000 && p.reveal().iter().all(u8::is_ascii_alphanumeric));
        assert_ne!(make(&Recipe::Bytes(32)).unwrap().reveal(), make(&Recipe::Bytes(32)).unwrap().reveal());
        let b = make(&Recipe::Base64(32)).unwrap();
        assert!(b.reveal().len() == 44 && b.reveal().ends_with(b"=") && b.reveal().is_ascii());
        assert!(make(&Recipe::Base64(0)).is_err());
        assert!(make(&Recipe::Bytes(0)).is_err() && make(&Recipe::Bytes(u32::MAX)).is_err());
    }
    #[test]
    fn names() {
        for bad in ["", "a/b", "a b", "../x", "a\"b"] {
            assert!(check_names([bad.to_owned()].iter()).is_err(), "{bad}");
        }
        assert!(check_names(["a".to_owned(), "a".to_owned()].iter()).is_err());
        assert!(check_names(["api-key".to_owned(), "x.y_z".to_owned()].iter()).is_ok());
    }
}
