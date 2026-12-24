//! The simulated authority as a program, for tests on virtual machines. It answers with HTTPS and goes to port 80 of
//! a name as a real one would, so the way of a proof through the proxies is a real one.
//!   acme-sim <host:port> <file for its root>
//! Its certificates are worth nothing: whoever starts it has the key.
use kermanich_acme::{Ask, Wire, sim::Authority};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use std::{
    io::{Read, Write},
    net::{TcpStream, ToSocketAddrs},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};
use tokio_rustls::TlsAcceptor;

type Any = Box<dyn std::error::Error + Send + Sync>;
const LIMIT: Duration = Duration::from_secs(5);

fn port80(host: &str, path: &str) -> Result<String, String> {
    let ask = || -> std::io::Result<String> {
        let at = (host, 80).to_socket_addrs()?.next().ok_or(std::io::ErrorKind::NotFound)?;
        let mut s = TcpStream::connect_timeout(&at, LIMIT)?;
        s.set_read_timeout(Some(LIMIT))?;
        write!(s, "GET {path} HTTP/1.1\r\nhost: {host}\r\nconnection: close\r\n\r\n")?;
        let mut all = vec![];
        s.take(1 << 16).read_to_end(&mut all)?;
        Ok(String::from_utf8_lossy(&all).into_owned())
    };
    let all = ask().map_err(|e| e.to_string())?;
    let (head, body) = all.split_once("\r\n\r\n").ok_or("no answer in HTTP")?;
    eprintln!("{host}{path}: {}", head.lines().next().unwrap_or_default());
    match head.split(' ').nth(1) {
        Some("200") => Ok(body.to_owned()),
        other => Err(format!("status {}", other.unwrap_or("?"))),
    }
}
async fn serve(
    s: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    base: &str,
    a: &Authority,
) -> Result<(), Any> {
    let mut s = BufReader::new(s);
    let (mut first, mut length) = (String::new(), 0);
    s.read_line(&mut first).await?;
    loop {
        let mut l = String::new();
        if s.read_line(&mut l).await? == 0 || l.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            length = v.trim().parse()?;
        }
    }
    if length > 1 << 20 {
        return Err("too long".into());
    }
    let mut body = vec![0; length];
    s.read_exact(&mut body).await?;
    let mut words = first.split_whitespace();
    let method = match words.next() {
        Some("GET") => "GET",
        Some("HEAD") => "HEAD",
        Some("POST") => "POST",
        _ => return Err("an unknown method".into()),
    };
    let url = format!("{base}{}", words.next().unwrap_or("/"));
    let r = a.send(Ask { method, url: url.clone(), body, token: None }).await?;
    eprintln!("{method} {url}: {}", r.status);
    let mut head =
        format!("HTTP/1.1 {} .\r\ncontent-length: {}\r\nconnection: close\r\n", r.status, r.body.len());
    for (k, v) in [
        ("replay-nonce", r.nonce),
        ("location", r.location),
        ("retry-after", r.retry_after.map(|n| n.to_string())),
    ] {
        if let Some(v) = v {
            head += &format!("{k}: {v}\r\n");
        }
    }
    s.write_all((head + "\r\n").as_bytes()).await?;
    if method != "HEAD" {
        s.write_all(&r.body).await?;
    }
    s.shutdown().await?;
    Ok(())
}
/// Answers at this address until it is dropped. The second value is its root.
fn start(l: TcpListener, at: String) -> Result<(impl Future<Output = Result<(), Any>>, String), Any> {
    let (host, _) = at.split_once(':').ok_or("the first word is <host:port>")?;
    let key = rcgen::KeyPair::generate()?;
    let own = rcgen::CertificateParams::new(vec![host.to_owned()])?.self_signed(&key)?;
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![own.der().clone()],
            PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der())),
        )?;
    let tls = TlsAcceptor::from(Arc::new(tls));
    let now = || SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let a = Authority::new(now, Arc::new(|_| vec![])).other(&at).with_port80(Arc::new(port80));
    eprintln!("{}", a.directory());
    let run = async move {
        loop {
            let (s, _) = l.accept().await?;
            let (tls, a, base) = (tls.clone(), a.clone(), format!("https://{at}"));
            tokio::spawn(async move {
                let r = async { serve(tls.accept(s).await?, &base, &a).await };
                if let Err(e) = r.await {
                    eprintln!("{e}");
                }
            });
        }
    };
    Ok((run, own.pem()))
}
#[tokio::main]
async fn main() -> Result<(), Any> {
    let mut args = std::env::args().skip(1);
    let (Some(at), Some(file)) = (args.next(), args.next()) else {
        return Err("acme-sim <host:port> <file for its root>".into());
    };
    let port: u16 = at.rsplit(':').next().unwrap_or_default().parse()?;
    let (run, root) = start(TcpListener::bind(("0.0.0.0", port)).await?, at)?;
    std::fs::write(file, root)?;
    run.await
}

#[cfg(test)]
mod tests {
    use super::*;
    use kermanich_acme::Https;
    /// The way that the core takes to it: HTTPS, and only its root is trusted.
    #[tokio::test]
    async fn our_own_client_reaches_it() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = format!("localhost:{}", l.local_addr().unwrap().port());
        let (run, root) = start(l, at.clone()).unwrap();
        tokio::spawn(run);
        let ask = |path: &str| {
            let url = format!("https://{at}/{path}");
            Ask { method: if path == "nonce" { "HEAD" } else { "GET" }, url, body: vec![], token: None }
        };
        let https = Https(Some(root));
        let d: serde_json::Value =
            serde_json::from_slice(&https.send(ask("directory")).await.unwrap().body).unwrap();
        assert_eq!(d["newOrder"], format!("https://{at}/order"));
        let nonce = d["newNonce"].as_str().unwrap().rsplit('/').next().unwrap();
        assert!(https.send(ask(nonce)).await.unwrap().nonce.is_some());
        assert!(Https(None).send(ask("directory")).await.is_err(), "nobody else trusts it");
    }
}
