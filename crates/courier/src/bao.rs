//! A small client for OpenBao: over its Unix socket, or at another member. One connection per request: they are rare.
use base64::{Engine, engine::general_purpose::STANDARD};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, body::Bytes};
use hyper_util::rt::TokioIo;
use kermanich_proto::{Fault, secrets::Hidden};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, pem::PemObject};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value as Json;
use std::path::PathBuf;
use std::{collections::BTreeMap, net::SocketAddr, sync::Arc, time::Duration};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpStream, UnixStream};
use tokio_rustls::TlsConnector;
use zeroize::Zeroizing;

const LIMIT: Duration = Duration::from_secs(20);
/// For everything at once.
const LARGE: Duration = Duration::from_secs(600);
const MAX_ANSWER: usize = 4 << 20;

#[derive(Clone)]
pub struct Bao {
    door: Door,
}
#[derive(Clone)]
enum Door {
    Here(PathBuf),
    /// Another member, over the connection that only members can make.
    There(SocketAddr, TlsConnector),
}
trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

/// Status and content of an answer. The content may hold a value, so it cannot be printed.
pub struct Answer {
    pub status: u16,
    pub body: Hidden,
}
impl Answer {
    pub fn read<T: DeserializeOwned>(&self) -> Result<T, Fault> {
        serde_json::from_slice(self.body.reveal())
            .map_err(|_| odd("OpenBao gave an answer that cannot be read"))
    }
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
    /// What OpenBao complains about. Only for requests without secret content.
    pub fn complaint(&self) -> String {
        let j: Json = serde_json::from_slice(self.body.reveal()).unwrap_or_default();
        let text = j["errors"][0].as_str().unwrap_or("no reason given");
        let clean: String = text.chars().filter(|c| !c.is_control()).take(200).collect();
        format!("{clean} ({})", self.status)
    }
}
pub fn odd(text: impl Into<String>) -> Fault {
    Fault::new("OpenBao", text)
}
pub const NO_LEADER: &str = "NoLeader";
/// The program is well, and it is alone.
pub fn nobody_leads() -> Fault {
    Fault::new(NO_LEADER, "no member of OpenBao leads, as far as the one on this machine knows")
        .fix("kermanich doctor on each member")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Active,
    Standby,
    Sealed,
    NotInitialized,
}

impl Bao {
    pub fn new(socket: impl Into<PathBuf>) -> Bao {
        Bao { door: Door::Here(socket.into()) }
    }
    /// The OpenBao of another member. `certificate` and `key` are PEM and the same on each member: who answers there
    /// has to show that they have this key, and nothing is said before that.
    pub fn at(address: SocketAddr, certificate: &[u8], key: &[u8]) -> Result<Bao, Fault> {
        let bad =
            |e: &dyn std::fmt::Display| odd(format!("the certificate of the members cannot be used: {e}"));
        let own = CertificateDer::from_pem_slice(certificate).map_err(|e| bad(&e))?;
        let key = PrivateKeyDer::from_pem_slice(key).map_err(|e| bad(&e))?;
        let mut roots = rustls::RootCertStore::empty();
        roots.add(own.clone()).map_err(|e| bad(&e))?;
        // The other provider needs a C build with parts under the OpenSSL licence.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| bad(&e))?
            .with_root_certificates(roots)
            .with_client_auth_cert(vec![own], key)
            .map_err(|e| bad(&e))?;
        Ok(Bao { door: Door::There(address, Arc::new(tls).into()) })
    }
    async fn open(&self) -> std::io::Result<Box<dyn Stream>> {
        Ok(match &self.door {
            Door::Here(p) => Box::new(UnixStream::connect(p).await?),
            Door::There(a, tls) => {
                let reach = async {
                    let name = ServerName::try_from(crate::bootstrap::CLUSTER_NAME).expect("a valid name");
                    tls.connect(name, TcpStream::connect(a).await?).await
                };
                let s = tokio::time::timeout(Duration::from_secs(5), reach).await;
                Box::new(s.map_err(|_| std::io::Error::other("no answer within 5 s"))??)
            }
        })
    }
    pub async fn call(
        &self,
        method: &str,
        path: &str,
        token: Option<&Hidden>,
        body: Hidden,
    ) -> Result<Answer, Fault> {
        self.talk(method, path, token, body, LIMIT, None).await
    }
    /// Its members, as raft on this machine sees them at this moment.
    pub async fn servers(&self, token: &Hidden) -> Result<Vec<Json>, Fault> {
        let none = Hidden::new(vec![]);
        let a = self.call("GET", "sys/storage/raft/configuration", Some(token), none).await?;
        if !a.ok() {
            return Err(odd(format!("OpenBao does not name its members: {}", a.complaint())));
        }
        let a: Json = a.read()?;
        Ok(a["data"]["config"]["servers"].as_array().cloned().unwrap_or_default())
    }
    /// The whole content, written to a file while it comes. For the backup.
    pub async fn download(&self, path: &str, token: &Hidden, to: &mut std::fs::File) -> Result<(), Fault> {
        let a = self.talk("GET", path, Some(token), Hidden::new(vec![]), LARGE, Some(to)).await?;
        if a.ok() { Ok(()) } else { Err(odd(format!("{path}: {}", a.complaint()))) }
    }
    pub async fn upload(&self, path: &str, token: &Hidden, body: Hidden) -> Result<(), Fault> {
        let a = self.talk("POST", path, Some(token), body, LARGE, None).await?;
        if a.ok() { Ok(()) } else { Err(odd(format!("{path}: {}", a.complaint()))) }
    }
    async fn talk(
        &self,
        method: &str,
        path: &str,
        token: Option<&Hidden>,
        body: Hidden,
        limit: Duration,
        to: Option<&mut std::fs::File>,
    ) -> Result<Answer, Fault> {
        let down = |e: &dyn std::fmt::Display| {
            let at = if let Door::There(a, _) = &self.door { format!(" at {a}") } else { String::new() };
            Fault::new("OpenBaoDown", format!("OpenBao{at} does not answer: {e}"))
                .fix("systemctl status openbao")
        };
        let work = async {
            let s = self.open().await.map_err(|e| down(&e))?;
            let (mut send, connection) =
                hyper::client::conn::http1::handshake(TokioIo::new(s)).await.map_err(|e| down(&e))?;
            let connection = tokio::spawn(connection);
            let mut q =
                Request::builder().method(method).uri(format!("/v1/{path}")).header("host", "openbao");
            if let Some(t) = token {
                let mut t =
                    hyper::header::HeaderValue::from_bytes(t.reveal()).map_err(|_| odd("bad token"))?;
                t.set_sensitive(true);
                q = q.header("x-vault-token", t);
            }
            let q = q
                .header("content-type", "application/json")
                .body(Full::new(Bytes::copy_from_slice(body.reveal())))
                .map_err(|_| odd("bad request"))?;
            let a = send.send_request(q).await.map_err(|e| down(&e))?;
            let status = a.status().as_u16();
            if let Some(to) = to.filter(|_| status == 200) {
                let mut body = a.into_body();
                while let Some(f) = body.frame().await {
                    let f = f.map_err(|_| odd("the answer broke off"))?;
                    if let Some(b) = f.data_ref() {
                        std::io::Write::write_all(to, b)
                            .map_err(|e| odd(format!("cannot be stored: {e}")))?;
                    }
                }
                connection.abort();
                return Ok(Answer { status, body: Hidden::new(vec![]) });
            }
            let body = Limited::new(a.into_body(), MAX_ANSWER).collect().await;
            let body = body.map_err(|_| odd("the answer broke off"))?.to_bytes();
            connection.abort();
            Ok(Answer { status, body: Hidden::new(body.to_vec()) })
        };
        match tokio::time::timeout(limit, work).await {
            Ok(r) => r,
            Err(_) => Err(down(&format!(
                "no answer within {} s. A full disk for its audit files has this effect",
                limit.as_secs()
            ))),
        }
    }
    pub async fn json(
        &self,
        method: &str,
        path: &str,
        token: Option<&Hidden>,
        body: &Json,
    ) -> Result<Answer, Fault> {
        let b = if body.is_null() { vec![] } else { body.to_string().into_bytes() };
        self.call(method, path, token, Hidden::new(b)).await
    }
    pub async fn health(&self) -> Result<Health, Fault> {
        #[derive(Deserialize)]
        struct H {
            initialized: bool,
            sealed: bool,
            standby: bool,
        }
        let h: H = self.json("GET", "sys/health", None, &Json::Null).await?.read()?;
        Ok(match h {
            H { initialized: false, .. } => Health::NotInitialized,
            H { sealed: true, .. } => Health::Sealed,
            H { standby: true, .. } => Health::Standby,
            _ => Health::Active,
        })
    }
    /// The last record that this one has applied. It says so without a login, and also without a leader
    /// (`GetLeaderStatusLocked`, `internal/vault/logical_system.go` of 2.7.4).
    pub async fn applied(&self) -> Result<u64, Fault> {
        #[derive(Deserialize)]
        struct L {
            #[serde(default)]
            raft_applied_index: u64,
        }
        let l: L = self.json("GET", "sys/leader", None, &Json::Null).await?.read()?;
        Ok(l.raft_applied_index)
    }
}

/// A value on its way through JSON.
struct Encoded(Hidden);
impl<'de> Deserialize<'de> for Encoded {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Encoded, D::Error> {
        struct V;
        impl serde::de::Visitor<'_> for V {
            type Value = Encoded;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("base64")
            }
            // Serde would put the text itself into its error.
            fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<Encoded, E> {
                STANDARD.decode(s).map(|b| Encoded(Hidden::new(b))).map_err(|_| E::custom("not base64"))
            }
        }
        d.deserialize_str(V)
    }
}
#[derive(Deserialize)]
struct Outer {
    data: Option<Inner>,
}
#[derive(Deserialize)]
struct Inner {
    data: Option<BTreeMap<String, Encoded>>,
}
pub type Values = Vec<(String, Hidden)>;

/// Values of a KV answer. `None`: the version was deleted.
pub fn values_of(a: &Answer) -> Result<Option<Values>, Fault> {
    let o: Outer = a.read()?;
    let values = o.data.and_then(|d| d.data);
    Ok(values.map(|m| m.into_iter().map(|(k, v)| (k, v.0)).collect()))
}
/// A KV write that fails when the path exists.
pub fn body_of(values: &[(String, Hidden)]) -> Hidden {
    let mut t = Zeroizing::new(String::with_capacity(
        64 + values.iter().map(|v| v.1.reveal().len() * 2 + 300).sum::<usize>(),
    ));
    t.push_str(r#"{"options":{"cas":0},"data":{"#);
    for (i, (k, v)) in values.iter().enumerate() {
        if i > 0 {
            t.push(',');
        }
        t.push_str(&Json::from(k.as_str()).to_string());
        t.push_str(":\"");
        STANDARD.encode_string(v.reveal(), &mut t);
        t.push('"');
    }
    t.push_str("}}");
    Hidden::new(t.as_bytes().to_vec())
}
