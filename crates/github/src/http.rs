//! One request over one connection. They are rare, and a fresh connection never leaves the question
//! whether an old one died before or after the request.
use crate::Options;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    HeaderMap, Request,
    body::Bytes,
    client::conn::http1,
    header::{AUTHORIZATION, HeaderValue},
};
use hyper_util::rt::TokioIo;
use kermanich_proto::Fault;
use rustls::{ClientConfig, RootCertStore, pki_types::ServerName};
use std::{fmt::Display, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::TlsConnector;

const HOST: &str = "api.github.com";
/// 100 pull requests with the longest possible descriptions fit.
const MAX_ANSWER: usize = 32 << 20;

/// Not `Debug`: an answer may hold a token.
pub struct Answer {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
}
impl Answer {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }
    pub fn number(&self, name: &str) -> Option<u64> {
        self.header(name)?.trim().parse().ok()
    }
}
pub enum Broken {
    /// Nothing of the request left this machine.
    NotSent(String),
    /// It may have arrived and worked.
    Unclear(String),
}
fn not(e: impl Display) -> Broken {
    Broken::NotSent(format!("GitHub cannot be reached: {e}"))
}
fn lost(e: impl Display) -> Broken {
    Broken::Unclear(format!("the connection to GitHub broke: {e}"))
}
const LATE: &str = "no answer in time";

enum To {
    GitHub(TlsConnector),
    /// Plain, and only on this machine: for tests.
    Local(SocketAddr),
}
pub struct Http {
    to: To,
    pub base: String,
    patience: Duration,
}
impl Http {
    pub fn new(o: &Options) -> Result<Http, Fault> {
        let patience = o.patience;
        if let Some(base) = &o.base {
            let address = base.strip_prefix("http://").and_then(|a| a.parse::<SocketAddr>().ok());
            return match address.filter(|a| a.ip().is_loopback()) {
                Some(a) => Ok(Http { to: To::Local(a), base: base.clone(), patience }),
                None => Err(Fault::new("BadAddress", "another address for GitHub is only for tests")
                    .fix("use http://127.0.0.1:<port>, or leave it out")),
            };
        }
        Ok(Http { to: To::GitHub(tls()?), base: format!("https://{HOST}"), patience })
    }
    /// Refuses every address outside `base`, so that a token cannot go to anybody else.
    pub async fn send(
        &self,
        method: &str,
        url: &str,
        token: &str,
        etag: Option<&str>,
        body: Option<String>,
    ) -> Result<Answer, Broken> {
        let path = url.strip_prefix(&self.base).filter(|p| p.starts_with('/'));
        let path = path.ok_or_else(|| not("the address belongs to somebody else"))?;
        let mut auth =
            HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| not("the token is damaged"))?;
        auth.set_sensitive(true);
        let host = match &self.to {
            To::GitHub(_) => HOST.to_owned(),
            To::Local(a) => a.to_string(),
        };
        let mut q = Request::builder()
            .method(method)
            .uri(path)
            .header("host", host)
            .header("user-agent", "kermanich")
            .header("accept", "application/vnd.github+json")
            .header("x-github-api-version", "2022-11-28")
            .header(AUTHORIZATION, auth);
        if let Some(e) = etag {
            q = q.header("if-none-match", e);
        }
        if body.is_some() {
            q = q.header("content-type", "application/json");
        }
        let q = q.body(Full::new(Bytes::from(body.unwrap_or_default()))).map_err(not)?;
        match &self.to {
            To::Local(a) => {
                let s = timeout(self.patience, TcpStream::connect(a)).await.map_err(|_| not(LATE))?;
                let s = s.map_err(not)?;
                // Thousands of requests of a test would otherwise use up the ports of this machine.
                s.set_zero_linger().map_err(not)?;
                exchange(s, q, self.patience, MAX_ANSWER).await
            }
            To::GitHub(tls) => {
                let connect = async {
                    let s = TcpStream::connect((HOST, 443)).await?;
                    let name = ServerName::try_from(HOST).map_err(std::io::Error::other)?;
                    tls.connect(name, s).await
                };
                let s = timeout(self.patience, connect).await.map_err(|_| not(LATE))?;
                exchange(s.map_err(not)?, q, self.patience, MAX_ANSWER).await
            }
        }
    }
}
fn tls() -> Result<TlsConnector, Fault> {
    // The list of the system, not one built in: companies add their own authority there, and a
    // revoked one disappears with an update of the system.
    let mut roots = RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    if roots.is_empty() {
        return Err(Fault::new("NoCertificates", "this machine has no list of trusted authorities")
            .fix("apt install ca-certificates"));
    }
    // The other provider needs a C build with parts under the OpenSSL licence.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| Fault::new("Tls", e.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(tls)))
}
async fn exchange<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    s: S,
    q: Request<Full<Bytes>>,
    patience: Duration,
    most: usize,
) -> Result<Answer, Broken> {
    let work = async {
        let (mut send, connection) = http1::handshake(TokioIo::new(s)).await.map_err(lost)?;
        let _connection = Stop(tokio::spawn(connection));
        let (head, body) = send.send_request(q).await.map_err(lost)?.into_parts();
        let body = Limited::new(body, most).collect().await.map_err(lost)?.to_bytes();
        Ok(Answer { status: head.status.as_u16(), headers: head.headers, body })
    };
    timeout(patience, work).await.map_err(|_| lost(LATE))?
}

/// Reads something small that everybody may read. Nothing secret goes there, and it does not follow to
/// another address.
pub async fn read_public(url: &str) -> Result<Vec<u8>, String> {
    let patience = Duration::from_secs(15);
    let rest = url.strip_prefix("https://").ok_or("the address does not begin with https://")?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (name, port) = match host.rsplit_once(':') {
        Some((n, p)) => (n, p.parse().map_err(|_| "the port is not a number")?),
        None => (host, 443),
    };
    let q = Request::builder().uri(format!("/{path}")).header("host", host).header("user-agent", "kermanich");
    let q = q.body(Full::default()).map_err(|e| e.to_string())?;
    let tls = tls().map_err(|f| f.text)?;
    let connect = async {
        let s = TcpStream::connect((name, port)).await?;
        let name = ServerName::try_from(name.to_owned()).map_err(std::io::Error::other)?;
        tls.connect(name, s).await
    };
    let s = timeout(patience, connect).await.map_err(|_| LATE)?.map_err(|e| e.to_string())?;
    match exchange(s, q, patience, 64 << 10).await {
        Ok(a) if a.status == 200 => Ok(a.body.to_vec()),
        Ok(a) => Err(format!("answers {}", a.status)),
        Err(Broken::NotSent(_) | Broken::Unclear(_)) => Err("the connection broke".into()),
    }
}
/// Closes the connection also when nobody waits for the answer any more.
struct Stop<T>(tokio::task::JoinHandle<T>);
impl<T> Drop for Stop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}
