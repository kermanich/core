//! Load of several kinds at a steady rate. Nothing is tried again here: what fails is written down with
//! its time. Only a kept connection that the other side had closed before we sent is opened anew, as
//! every client does.
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{
    Request,
    client::conn::{http1, http2},
};
use hyper_util::rt::{TokioExecutor, TokioIo};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::{interval, timeout},
};

const LIMIT: Duration = Duration::from_secs(5);
static NUMBER: AtomicU64 = AtomicU64::new(0);

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}
#[derive(Default)]
struct Seen {
    good: BTreeMap<String, u64>,
    bad: BTreeMap<String, u64>,
    /// Slowest good answer of each kind, in milliseconds.
    slowest: BTreeMap<String, u64>,
    failures: Vec<String>,
    who: BTreeMap<String, u64>,
}
#[derive(Clone)]
struct Job {
    kind: String,
    to: String,
    host: String,
    per_second: u64,
    tls: bool,
    seen: Arc<Mutex<Seen>>,
}
impl Job {
    fn note(&self, at: Instant, r: Result<String, String>) {
        let mut s = self.seen.lock().unwrap();
        let name = format!("{}={}", self.kind, self.to);
        match r {
            Ok(who) => {
                *s.good.entry(name.clone()).or_default() += 1;
                let slow = s.slowest.entry(name).or_default();
                *slow = (*slow).max(at.elapsed().as_millis() as u64);
                *s.who.entry(who.trim().into()).or_default() += 1;
            }
            Err(e) => {
                *s.bad.entry(name.clone()).or_default() += 1;
                let l = format!("{} {name} after {} ms: {e}", now(), at.elapsed().as_millis());
                println!("FAILED {l}");
                if s.failures.len() < 2000 {
                    s.failures.push(l);
                }
            }
        }
    }
    async fn dial(&self) -> Result<Box<dyn Both>, String> {
        let s = TcpStream::connect(&self.to).await.map_err(|e| format!("connect: {e}"))?;
        let _ = s.set_nodelay(true);
        if !self.tls {
            return Ok(Box::new(s));
        }
        let mut roots = rustls::RootCertStore::empty();
        let ca = std::fs::read_to_string(std::env::var("CA").unwrap_or_default())
            .map_err(|e| format!("CA: {e}"))?;
        use rustls::pki_types::{CertificateDer, pem::PemObject};
        for c in CertificateDer::pem_slice_iter(ca.as_bytes()).flatten() {
            roots.add(c).map_err(|e| e.to_string())?;
        }
        #[allow(deprecated)] // "no support for post-quantum algorithms": enough for a load test
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let c = rustls::ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions();
        let mut c = c.unwrap().with_root_certificates(roots).with_no_client_auth();
        c.alpn_protocols = vec![if self.kind == "grpc" { b"h2".to_vec() } else { b"http/1.1".to_vec() }];
        let name = self.host.clone().try_into().map_err(|_| "no host name")?;
        let s = tokio_rustls::TlsConnector::from(Arc::new(c)).connect(name, s).await;
        Ok(Box::new(s.map_err(|e| format!("tls: {e}"))?))
    }
    fn request(&self) -> Request<Full<Bytes>> {
        let n = format!(
            "{}-{}",
            std::process::id() as u64 + now() / 1000 * 100_000,
            NUMBER.fetch_add(1, Relaxed)
        );
        let q = Request::builder();
        let q = match self.kind.as_str() {
            "grpc" => {
                let scheme = if self.tls { "https" } else { "http" };
                let q = q.method("POST").uri(format!("{scheme}://{}/flow.Flow/Call", self.host));
                return q
                    .header("content-type", "application/grpc")
                    .header("te", "trailers")
                    .body(Full::new(Bytes::from_static(&[0, 0, 0, 0, 2, b'h', b'i'])))
                    .unwrap();
            }
            "post" => q.method("POST").uri("/add").header("x-number", n),
            _ => q.method("GET").uri("/who"),
        };
        let q = q.header("host", &self.host);
        let q = if self.kind == "new" { q.header("connection", "close") } else { q };
        q.body(Full::new(if self.kind == "post" { "some text".into() } else { Bytes::new() })).unwrap()
    }
    async fn once(&self) -> Result<String, String> {
        let s = self.dial().await?;
        let (mut send, c) = http1::handshake(TokioIo::new(s)).await.map_err(|e| format!("begin: {e}"))?;
        tokio::spawn(c);
        read(send.send_request(self.request()).await).await
    }
    /// One connection for many requests.
    async fn kept(&self) {
        let mut tick = interval(Duration::from_millis(1000 * WORKERS / self.per_second.max(1)));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut send = None;
        loop {
            tick.tick().await;
            let at = Instant::now();
            let r = timeout(LIMIT, async {
                loop {
                    let mut fresh = false;
                    if send.as_ref().is_none_or(Send::closed) {
                        (send, fresh) = (Some(self.begin().await?), true);
                    }
                    match send.as_mut().unwrap().ask(self.request()).await {
                        // It was closed before we had sent anything.
                        Err(e) if e.is_canceled() && !fresh => send = None,
                        r => return read(r).await,
                    }
                }
            });
            let r = r.await.unwrap_or_else(|_| Err("no answer".into()));
            if r.is_err() {
                send = None;
            }
            self.note(at, r);
        }
    }
    async fn begin(&self) -> Result<Send, String> {
        let s = TokioIo::new(self.dial().await?);
        if self.kind == "grpc" {
            let (send, c) =
                http2::handshake(TokioExecutor::new(), s).await.map_err(|e| format!("begin: {e}"))?;
            tokio::spawn(c);
            return Ok(Send::Two(send));
        }
        let (send, c) = http1::handshake(s).await.map_err(|e| format!("begin: {e}"))?;
        tokio::spawn(c);
        Ok(Send::One(send))
    }
    async fn line(&self, s: &mut Option<BufReader<TcpStream>>) -> Result<String, String> {
        if let Some(c) = s {
            // Has the other side said goodbye since the last line?
            let mut b = [0; 1];
            let closed =
                matches!(timeout(Duration::ZERO, c.get_ref().peek(&mut b)).await, Ok(Ok(0) | Err(_)));
            if closed {
                *s = None;
            }
        }
        if s.is_none() {
            let c = TcpStream::connect(&self.to).await.map_err(|e| format!("connect: {e}"))?;
            *s = Some(BufReader::new(c));
        }
        let c = s.as_mut().unwrap();
        c.get_mut().write_all(b"hello\n").await.map_err(|e| format!("send: {e}"))?;
        let mut t = String::new();
        match c.read_line(&mut t).await {
            Ok(0) => Err("closed without an answer".into()),
            Ok(_) => Ok(t),
            Err(e) => Err(format!("answer: {e}")),
        }
    }
    async fn run(self) {
        let mut tick = interval(Duration::from_micros(1_000_000 / self.per_second.max(1)));
        match self.kind.as_str() {
            "new" | "tcp" => loop {
                tick.tick().await;
                let me = self.clone();
                tokio::spawn(async move {
                    let at = Instant::now();
                    let r = if me.kind == "tcp" {
                        timeout(LIMIT, me.line(&mut None)).await
                    } else {
                        timeout(LIMIT, me.once()).await
                    };
                    me.note(at, r.unwrap_or_else(|_| Err("no answer".into())));
                });
            },
            "line" => {
                let mut s = None;
                loop {
                    tick.tick().await;
                    let at = Instant::now();
                    let r = timeout(LIMIT, self.line(&mut s)).await;
                    let r = r.unwrap_or_else(|_| Err("no answer".into()));
                    if r.is_err() {
                        s = None;
                    }
                    self.note(at, r);
                }
            }
            _ => {
                for _ in 1..WORKERS {
                    let me = self.clone();
                    tokio::spawn(async move { me.kept().await });
                }
                self.kept().await;
            }
        }
    }
}
/// Connections of each kind that keeps them.
const WORKERS: u64 = 8;
trait Both: AsyncRead + AsyncWrite + std::marker::Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + std::marker::Send + Unpin> Both for T {}
enum Send {
    One(http1::SendRequest<Full<Bytes>>),
    Two(http2::SendRequest<Full<Bytes>>),
}
type Answer = Result<hyper::Response<hyper::body::Incoming>, hyper::Error>;
impl Send {
    fn closed(&self) -> bool {
        match self {
            Send::One(s) => s.is_closed(),
            Send::Two(s) => s.is_closed(),
        }
    }
    async fn ask(&mut self, q: Request<Full<Bytes>>) -> Answer {
        match self {
            Send::One(s) => {
                s.ready().await?;
                s.send_request(q).await
            }
            Send::Two(s) => {
                s.ready().await?;
                s.send_request(q).await
            }
        }
    }
}
async fn read(r: Answer) -> Result<String, String> {
    use std::error::Error;
    let words = |e: hyper::Error| format!("{e}{}", e.source().map(|s| format!(": {s}")).unwrap_or_default());
    let (head, body) = r.map_err(|e| format!("send: {}", words(e)))?.into_parts();
    let b = body.collect().await.map_err(|e| format!("body: {}", words(e)))?;
    let status = b.trailers().or(Some(&head.headers)).and_then(|t| t.get("grpc-status")).cloned();
    let text = String::from_utf8_lossy(&b.to_bytes()).into_owned();
    if head.status != 200 {
        return Err(format!("{}: {}", head.status, text.trim()));
    }
    match (head.headers.get("content-type").is_some_and(|t| t == "application/grpc"), status) {
        (false, _) => Ok(text),
        (true, Some(s)) if s == "0" => Ok(text.get(5..).unwrap_or_default().into()),
        (true, s) => Err(format!("grpc status {s:?} {:?}", head.headers.get("grpc-message"))),
    }
}

pub async fn load(numbers: &str, what: &[&str]) {
    let seen: Arc<Mutex<Seen>> = Arc::default();
    for w in what {
        let (kind, rest) = w.split_once('=').expect("kind=to@rate");
        let (to, rate) = rest.split_once('@').expect("to@rate");
        let (to, host) = to.split_once('/').unwrap_or((to, to));
        let j = Job {
            kind: kind.into(),
            to: to.into(),
            host: host.into(),
            per_second: rate.parse().expect("a number"),
            tls: to.ends_with(":443"),
            seen: seen.clone(),
        };
        tokio::spawn(j.run());
    }
    let l = TcpListener::bind(numbers).await.unwrap();
    loop {
        let Ok((mut s, _)) = l.accept().await else { continue };
        let mut b = [0; 1024];
        let n = s.read(&mut b).await.unwrap_or(0);
        let q = String::from_utf8_lossy(&b[..n]).into_owned();
        let t = {
            let mut s = seen.lock().unwrap();
            if q.starts_with("GET /new ") {
                // A new measurement.
                *s = Seen::default();
            }
            let count = |m: &BTreeMap<String, u64>, w: &str| {
                m.iter().map(|(k, n)| format!("{w} {n} {k}\n")).collect::<String>()
            };
            let failures: String = s.failures.iter().map(|f| format!("failed {f}\n")).collect();
            count(&s.good, "good")
                + &count(&s.bad, "bad")
                + &count(&s.slowest, "slowest")
                + &count(&s.who, "who")
                + &failures
        };
        let h = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{t}", t.len());
        let _ = s.write_all(h.as_bytes()).await;
    }
}
