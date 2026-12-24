//! One HTTPS request over one connection. They are rare.
use crate::{Answer, Ask, Wire};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, body::Bytes, client::conn::http1, header::HeaderValue};
use hyper_util::rt::TokioIo;
use kermanich_proto::BoxFuture;
use rustls::{
    ClientConfig, RootCertStore,
    pki_types::{CertificateDer, ServerName, pem::PemObject},
};
use std::{sync::Arc, time::Duration};
use tokio::{net::TcpStream, time::timeout};
use tokio_rustls::TlsConnector;
use zeroize::Zeroizing;

const PATIENCE: Duration = Duration::from_secs(20);
/// A chain has a few KiB.
const MAX_ANSWER: usize = 1 << 20;

/// The real way out. Trusts the list of the system, or only this root (PEM).
#[derive(Default)]
pub struct Https(pub Option<String>);

/// Host, port and path. Nothing but HTTPS: the answers decide what we sign next.
pub(crate) fn parts(url: &str) -> Option<(&str, u16, &str)> {
    let rest = url.strip_prefix("https://")?;
    let (at, path) = rest.find('/').map_or((rest, "/"), |i| rest.split_at(i));
    let (host, port) = match at.split_once(':') {
        Some((h, p)) => (h, p.parse().ok()?),
        None => (at, 443),
    };
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-');
    let good = !host.is_empty() && host.chars().all(plain) && path.bytes().all(|b| b.is_ascii_graphic());
    good.then_some((host, port, path))
}
fn connector(only: Option<&str>) -> Result<TlsConnector, String> {
    let mut roots = RootCertStore::empty();
    match only {
        Some(pem) => {
            for c in CertificateDer::pem_slice_iter(pem.as_bytes()) {
                let c = c.map_err(|e| format!("the root for this authority cannot be read: {e}"))?;
                roots.add(c).map_err(|e| format!("the root for this authority is no authority: {e}"))?;
            }
            if roots.is_empty() {
                return Err("the root for this authority holds no certificate".into());
            }
        }
        None => drop(roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs)),
    }
    if roots.is_empty() {
        return Err("this machine has no list of trusted authorities: apt install ca-certificates".into());
    }
    // The other provider needs a C build with parts under the OpenSSL licence.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(tls)))
}
async fn send(q: Ask, only: Option<&str>) -> Result<Answer, String> {
    let text = |e: &dyn std::fmt::Display| e.to_string();
    let (host, port, path) = parts(&q.url).ok_or_else(|| format!("{} is no address with HTTPS", q.url))?;
    let s = TcpStream::connect((host, port)).await.map_err(|e| text(&e))?;
    let name = ServerName::try_from(host.to_owned()).map_err(|e| text(&e))?;
    let s = connector(only)?.connect(name, s).await.map_err(|e| text(&e))?;
    let mut r = Request::builder();
    if let Some(t) = &q.token {
        let t = Zeroizing::new([b"Bearer ", t.reveal()].concat());
        let mut t =
            HeaderValue::from_bytes(&t).map_err(|_| "the token has signs that none has".to_owned())?;
        t.set_sensitive(true);
        r = r.header("authorization", t);
    }
    let r = r
        .method(q.method)
        .uri(path)
        .header("host", if port == 443 { host.to_owned() } else { format!("{host}:{port}") })
        // RFC 8555, section 6.1, wants one.
        .header("user-agent", "kermanich")
        .header("content-type", if q.token.is_some() { "application/json" } else { "application/jose+json" })
        .body(Full::new(Bytes::from(q.body)))
        .map_err(|e| text(&e))?;
    let (mut send, connection) = http1::handshake(TokioIo::new(s)).await.map_err(|e| text(&e))?;
    // Ends with this function, also when nobody waits any more.
    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn(connection);
    let (head, body) = send.send_request(r).await.map_err(|e| text(&e))?.into_parts();
    let body = Limited::new(body, MAX_ANSWER).collect().await.map_err(|e| text(&e))?.to_bytes();
    let header = |k: &str| head.headers.get(k).and_then(|v| v.to_str().ok()).map(str::to_owned);
    Ok(Answer {
        status: head.status.as_u16(),
        nonce: header("replay-nonce"),
        location: header("location"),
        // Seconds. The other form, a date, counts as "some time".
        retry_after: header("retry-after").map(|t| t.trim().parse().unwrap_or(3600)),
        body: body.to_vec(),
    })
}
impl Wire for Https {
    fn send(&self, q: Ask) -> BoxFuture<'_, Result<Answer, String>> {
        Box::pin(async {
            timeout(PATIENCE, send(q, self.0.as_deref()))
                .await
                .unwrap_or_else(|_| Err("no answer in time".into()))
        })
    }
    fn trusting(&self, root: &str) -> Option<Box<dyn Wire>> {
        Some(Box::new(Https(Some(root.to_owned()))))
    }
}

#[cfg(test)]
mod tests {
    use super::parts;
    #[test]
    fn only_https() {
        assert_eq!(parts("https://acme.example/dir?x=1"), Some(("acme.example", 443, "/dir?x=1")));
        assert_eq!(parts("https://acme.example:14000"), Some(("acme.example", 14000, "/")));
        for bad in ["http://a.example/", "https:///x", "https://u@h/", "https://h/a b", "https://h:x/", "x"] {
            assert_eq!(parts(bad), None, "{bad}");
        }
    }
}
