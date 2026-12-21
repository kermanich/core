//! Who signs the tokens of workloads: the address that outsiders know, and which key counts there.
//!
//! Outsiders check a token with two files below that address: the description (OpenID Connect Discovery) and
//! the public keys. People put them on any web host. A key is changed in three steps, and each waits for the
//! one before: `new-key` makes it, `use-key` signs with it when outsiders had two days to see it, and
//! `drop-keys` removes the old ones when the last token of theirs has ended.
//!
//! Prior art, Kubernetes 1218fe6f: `pkg/serviceaccount/openidmetadata.go` (`NewOpenIDMetadata`): the same two
//! documents and the same rules for the address. Different: the files are static and lie outside, so nobody
//! has to reach the core; and the store says which key signs, where there an operator changes the flags of
//! each API server in the right order.
use crate::{
    api::Api,
    db::{CopyRow, Row, Tx, View, WriteError},
};
use kermanich_proto::{
    BoxFuture, Fault,
    client::Request,
    cluster::{ClusterReply, ClusterRequest, IssuerKey, IssuerView},
    secrets::{self, TokenIssuer, TokenKey},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

/// Long enough for everybody who keeps a copy of the keys. No cloud says how long that is.
const SEEN: u64 = 48 * 3_600_000;
/// A token lives an hour, and clocks differ.
const ENDED: u64 = 3_600_000 + 300_000;
const DESCRIPTION: &str = ".well-known/openid-configuration";
const KEYS: &str = "keys.json";

/// Reads a public address. Without a password, and without following to another one.
pub trait Reader: Send + Sync {
    fn read<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<Vec<u8>, String>>;
}

/// There is one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IssuerRow {
    #[serde(skip)]
    pub rev: u64,
    pub address: String,
    /// Signs from `since` on.
    pub key: u32,
    pub since: u64,
}
impl Row for IssuerRow {
    const TABLE: &'static str = "issuer";
    fn key(&self) -> String {
        "tokens".into()
    }
    fn rev(&mut self) -> &mut u64 {
        &mut self.rev
    }
}
fn row(v: &View) -> Option<IssuerRow> {
    v.row("tokens")
}
/// What the courier goes by.
pub fn signs(v: &View) -> Option<TokenIssuer> {
    row(v).map(|r| TokenIssuer { address: r.address, key: r.key })
}

/// Outsiders compare the address letter by letter, so there is one way to write it.
fn check_address(a: &str) -> Result<(), Fault> {
    let rest = a.strip_prefix("https://").unwrap_or("");
    let (host, path) = rest.split_once('/').map_or((rest, None), |(h, p)| (h, Some(p)));
    let name = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-.:".contains(&b);
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~".contains(&b);
    let good = !host.is_empty()
        && host.bytes().all(name)
        && path.is_none_or(|p| {
            p.split('/').all(|x| !x.is_empty() && x != "." && x != ".." && x.bytes().all(plain))
        })
        && a.len() <= 200;
    if good {
        return Ok(());
    }
    Err(Fault::new(
        "BadAddress",
        "write https:// and a host in small letters, perhaps with a path, and no `/` at the end",
    )
    .fix("for example https://id.example.com/prod"))
}
fn files(address: &str, keys: &[TokenKey]) -> Vec<(String, String)> {
    let about = json!({
        "issuer": address,
        "jwks_uri": format!("{address}/{KEYS}"),
        "response_types_supported": ["id_token"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["RS256"],
    });
    let key =
        |k: &TokenKey| json!({"use": "sig", "kty": "RSA", "kid": k.id, "alg": "RS256", "n": k.n, "e": k.e});
    let keys = json!({"keys": keys.iter().map(key).collect::<Vec<_>>()});
    [(DESCRIPTION, about), (KEYS, keys)].map(|(p, j)| (p.into(), format!("{j:#}\n"))).into()
}

impl Api {
    pub(crate) async fn issuer(&self, who: &str, q: &ClusterRequest) -> Option<Result<ClusterReply, Fault>> {
        let done = match q {
            ClusterRequest::Issuer => Ok(()),
            ClusterRequest::SetIssuer { address, replace } => {
                self.set_issuer(who, q, address, *replace).await
            }
            ClusterRequest::NewIssuerKey => self.new_issuer_key(who, q).await,
            ClusterRequest::UseIssuerKey { version, now } => {
                self.use_issuer_key(who, q, *version, *now).await
            }
            ClusterRequest::DropIssuerKeys { now } => self.drop_issuer_keys(who, q, *now).await,
            _ => return None,
        };
        Some(match done {
            Ok(()) => self.show_issuer().await.map(ClusterReply::Issuer),
            Err(e) => Err(e),
        })
    }
    async fn ask_for_keys(&self, q: secrets::Request) -> Result<Vec<TokenKey>, Fault> {
        match self.c.courier.ask(q).await? {
            secrets::Reply::TokenKeys(k) if !k.is_empty() => Ok(k),
            _ => Err(Fault::new("Bug", "the courier named no key for tokens")),
        }
    }
    async fn show_issuer(&self) -> Result<IssuerView, Fault> {
        let Some(r) = row(&self.db().view()) else {
            return Ok(IssuerView { address: String::new(), files: vec![], keys: vec![], wrong: None });
        };
        let keys = self.ask_for_keys(secrets::Request::TokenKeys).await?;
        let files = files(&r.address, &keys);
        let wrong = self.published(&files, &r.address).await.err();
        let view = |k: &TokenKey| IssuerKey {
            version: k.version,
            id: k.id.clone(),
            made: k.made,
            signs: k.version == r.key,
            ready: match k.version.cmp(&r.key) {
                std::cmp::Ordering::Less => r.since + ENDED,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => k.made + SEEN,
            },
        };
        Ok(IssuerView { keys: keys.iter().map(view).collect(), address: r.address, files, wrong })
    }
    /// Whether outsiders find what they need. Spaces and the order of names do not matter.
    async fn published(&self, files: &[(String, String)], address: &str) -> Result<(), String> {
        for (path, want) in files {
            let url = format!("{address}/{path}");
            let there = self.reader.read(&url).await.map_err(|e| format!("{url}: {e}"))?;
            let there: Json = serde_json::from_slice(&there).map_err(|_| format!("{url} is not JSON"))?;
            let want: Json = serde_json::from_str(want).unwrap_or_default();
            if there != want {
                return Err(format!("{url} has other content than `kermanich identity files` writes"));
            }
        }
        Ok(())
    }
    /// `f` gets the present row and says what comes instead.
    async fn change_issuer(
        &self,
        who: &str,
        q: &ClusterRequest,
        what: &str,
        f: impl Fn(&View, Option<IssuerRow>, &mut Tx) -> Result<(), Fault>,
    ) -> Result<(), Fault> {
        loop {
            let (v, mut tx) = (self.db().view(), self.db().tx(who));
            // Again here, so that a right that was just taken away is not used.
            crate::people::check(&v, who, &Request::Cluster(q.clone()))?;
            // A core of the release before would lead and write a table for the courier without it.
            if v.format() < 2 {
                return Err(Fault::new("UpgradeNotFinished", "older cores do not know tokens")
                    .fix("kermanich upgrade finish"));
            }
            tx.audit(None, what, format!("{q:?}").as_str().into());
            f(&v, row(&v), &mut tx)?;
            match self.db().commit(tx).await {
                Ok(_) => return Ok(()),
                Err(WriteError::Conflict(_)) => crate::world::sleep_ms(5).await,
                Err(e) => return Err(e.into()),
            }
        }
    }
    fn allowed(&self, who: &str, q: &ClusterRequest) -> Result<IssuerRow, Fault> {
        let v = self.db().view();
        crate::people::check(&v, who, &Request::Cluster(q.clone()))?;
        row(&v).ok_or_else(|| {
            Fault::new("NoIssuer", "nobody has said under which address tokens are signed")
                .fix("kermanich identity issuer https://…")
        })
    }
    async fn set_issuer(
        &self,
        who: &str,
        q: &ClusterRequest,
        address: &str,
        replace: bool,
    ) -> Result<(), Fault> {
        check_address(address)?;
        let keys = self.ask_for_keys(secrets::Request::TokenKeys).await?;
        self.change_issuer(who, q, "issuer changed", |v, old, tx| {
            let now = tx.now;
            let Some(old) = old else {
                let key = keys.iter().map(|k| k.version).max().unwrap_or(1);
                tx.put(IssuerRow { rev: 0, address: address.into(), key, since: now });
                return Ok(());
            };
            let used =
                v.rows::<CopyRow>("").iter().filter(|c| !c.is_over() && !c.audiences.is_empty()).count();
            if old.address != address && used > 0 && !replace {
                let text = format!(
                    "{used} copies have tokens of {}, and whoever trusts them does not know the new address",
                    old.address
                );
                return Err(Fault::new("InUse", text)
                    .fix("make all outsiders trust the new address as well, then repeat it with --replace"));
            }
            tx.put(IssuerRow { address: address.into(), ..old });
            Ok(())
        })
        .await
    }
    async fn new_issuer_key(&self, who: &str, q: &ClusterRequest) -> Result<(), Fault> {
        let r = self.allowed(who, q)?;
        let keys = self.ask_for_keys(secrets::Request::TokenKeys).await?;
        if let Some(k) = keys.iter().find(|k| k.version > r.key) {
            return Err(Fault::new(
                "Exists",
                format!("key {} is new already and signs nothing yet", k.version),
            )
            .fix(format!("kermanich identity use-key {}", k.version)));
        }
        // First the note, so that no key appears without one.
        self.change_issuer(who, q, "new key for tokens", |_, _, _| Ok(())).await?;
        self.ask_for_keys(secrets::Request::NewTokenKey).await.map(drop)
    }
    async fn use_issuer_key(
        &self,
        who: &str,
        q: &ClusterRequest,
        version: u32,
        now: bool,
    ) -> Result<(), Fault> {
        let r = self.allowed(who, q)?;
        let keys = self.ask_for_keys(secrets::Request::TokenKeys).await?;
        let Some(k) = keys.iter().find(|k| k.version == version) else {
            return Err(
                Fault::new("NotFound", format!("there is no key {version}")).fix("kermanich identity")
            );
        };
        if version == r.key {
            return Ok(());
        }
        if !now {
            let left = (k.made + SEEN).saturating_sub(self.db().world.now());
            if version > r.key && left > 0 {
                let text = format!(
                    "outsiders may not have seen key {version} yet. Wait {} more hours",
                    left.div_ceil(3_600_000)
                );
                return Err(Fault::new("TooEarly", text)
                    .fix("after a theft: --now, and some tokens are refused for a while"));
            }
            if let Err(e) = self.published(&files(&r.address, &keys), &r.address).await {
                return Err(Fault::new(
                    "NotPublished",
                    format!("outsiders cannot check with key {version}: {e}"),
                )
                .fix("kermanich identity files <folder>, and put them there"));
            }
        }
        self.change_issuer(who, q, "another key signs tokens", |_, old, tx| {
            match old {
                Some(old) if old.key == r.key => tx.put(IssuerRow { key: version, since: tx.now, ..old }),
                _ => {
                    return Err(
                        Fault::new("Changed", "somebody else has just changed it").fix("kermanich identity")
                    );
                }
            }
            Ok(())
        })
        .await
    }
    async fn drop_issuer_keys(&self, who: &str, q: &ClusterRequest, now: bool) -> Result<(), Fault> {
        let r = self.allowed(who, q)?;
        let left = (r.since + ENDED).saturating_sub(self.db().world.now());
        if left > 0 && !now {
            let text = format!("tokens of the old key still count for {} minutes", left.div_ceil(60_000));
            return Err(
                Fault::new("TooEarly", text).fix("after a theft: --now, and those tokens are refused")
            );
        }
        self.change_issuer(who, q, "old keys for tokens dropped", |_, _, _| Ok(())).await?;
        // The courier knows the key that signs from the table, which must have it by now.
        self.ask_for_keys(secrets::Request::DropTokenKeys { before: r.key }).await.map(drop)
    }
}

#[test]
fn addresses() {
    for good in ["https://id.example.com", "https://id.example.com/a/b_1", "https://localhost:8443"] {
        assert!(check_address(good).is_ok(), "{good}");
    }
    for bad in [
        "",
        "http://a.b",
        "https://",
        "https://a.b/",
        "https://A.b",
        "https://a.b//c",
        "https://a.b/../c",
        "https://a@b",
        "https://a.b/?x",
        "https://a.b/c#d",
    ] {
        assert!(check_address(bad).is_err(), "{bad}");
    }
}
