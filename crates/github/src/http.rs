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
use std::{
    fmt::Display,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::{TlsConnector, client::TlsStream};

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

/// Where a call goes. Plain only to a private address: over any other way somebody could read it.
struct Place<'a> {
    tls: bool,
    /// As it was written, for the `host` header.
    host: &'a str,
    name: &'a str,
    port: u16,
    path: String,
}
fn place(url: &str) -> Result<Place<'_>, String> {
    let (tls, rest) = match (url.strip_prefix("https://"), url.strip_prefix("http://")) {
        (Some(r), _) => (true, r),
        (_, Some(r)) => (false, r),
        _ => return Err("the address does not begin with https://".into()),
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, path) = rest.split_at(end);
    let path = path.split('#').next().unwrap_or_default();
    let path = if path.starts_with('/') { path.to_owned() } else { format!("/{path}") };
    if host.is_empty() || host.contains('@') {
        return Err("the address has no host, or a name and password in it".into());
    }
    let (name, port) = match host.rsplit_once(':').filter(|(n, _)| !n.contains(':') || n.ends_with(']')) {
        Some((n, p)) => (n, p.parse().map_err(|_| "the port is not a number")?),
        None => (host, if tls { 443 } else { 80 }),
    };
    let name = name.trim_start_matches('[').trim_end_matches(']');
    let near = |a: IpAddr| match a {
        IpAddr::V4(a) => a.is_loopback() || a.is_private(),
        IpAddr::V6(a) => a.is_loopback() || a.is_unique_local(),
    };
    if !tls && name != "localhost" && !name.parse().is_ok_and(near) {
        return Err("http:// is only for private addresses such as 10.0.0.5. Use https://".into());
    }
    Ok(Place { tls, host, name, port, path })
}
trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}
type Line = Box<dyn Stream>;

/// The certificate has to be for `name`, by an authority that the system trusts.
pub(crate) async fn over_tls<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    name: &str,
    s: S,
) -> Result<TlsStream<S>, String> {
    let to = ServerName::try_from(name.to_owned()).map_err(|e| e.to_string())?;
    tls().map_err(|f| f.text)?.connect(to, s).await.map_err(|e| format!("no safe connection: {e}"))
}
/// One request to an address that a person gave. It does not follow to another one, and what it says about
/// a failure never has the address in it, because that may be a secret.
pub async fn call(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
    most: usize,
) -> Result<(u16, Vec<u8>), String> {
    let patience = Duration::from_secs(15);
    let p = place(url)?;
    let mut q = Request::builder().method(method).uri(&p.path).header("host", p.host);
    q = q.header("user-agent", "kermanich").header("content-length", body.len());
    for (k, v) in headers {
        q = q.header(*k, *v);
    }
    let q = q.body(Full::new(Bytes::from(body))).map_err(|_| "the address has odd characters in it")?;
    let connect = async {
        let s = TcpStream::connect((p.name, p.port)).await.map_err(|e| format!("cannot be reached: {e}"))?;
        Ok::<Line, String>(if p.tls { Box::new(over_tls(p.name, s).await?) } else { Box::new(s) })
    };
    let s = timeout(patience, connect).await.map_err(|_| LATE)??;
    match exchange(s, q, patience, most).await {
        Ok(a) => Ok((a.status, a.body.to_vec())),
        Err(Broken::NotSent(_) | Broken::Unclear(_)) => Err("the connection broke".into()),
    }
}
/// Reads something small that everybody may read. Nothing secret goes there.
pub async fn read_public(url: &str) -> Result<Vec<u8>, String> {
    if !url.starts_with("https://") {
        return Err("the address does not begin with https://".into());
    }
    match call("GET", url, &[], vec![], 64 << 10).await? {
        (200, body) => Ok(body),
        (n, _) => Err(format!("answers {n}")),
    }
}
/// Closes the connection also when nobody waits for the answer any more.
struct Stop<T>(tokio::task::JoinHandle<T>);
impl<T> Drop for Stop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn where_a_call_goes() {
        let p = |u: &str| place(u).map(|p| (p.tls, p.name.to_owned(), p.port, p.path));
        assert_eq!(p("https://a.example/x?y=1#z"), Ok((true, "a.example".into(), 443, "/x?y=1".into())));
        assert_eq!(p("https://a.example:8443"), Ok((true, "a.example".into(), 8443, "/".into())));
        assert_eq!(p("https://a.example?y"), Ok((true, "a.example".into(), 443, "/?y".into())));
        assert_eq!(p("http://10.0.0.5:80/x"), Ok((false, "10.0.0.5".into(), 80, "/x".into())));
        assert_eq!(p("https://[2001:db8::1]:444/"), Ok((true, "2001:db8::1".into(), 444, "/".into())));
        for bad in
            ["http://a.example/x", "http://8.8.8.8/", "ftp://x", "https://", "https://a@b/", "https://a:b/"]
        {
            assert!(p(bad).is_err(), "{bad}");
        }
    }
}
