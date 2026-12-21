//! The program in copies. At the end it is as strict as a Go server with `Shutdown`: it takes no new
//! connection from that moment, closes idle ones at once, and finishes what runs.
use bytes::Bytes;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::{
    HeaderMap, Request, Response,
    body::{Frame, Incoming},
    service::service_fn,
};
use hyper_util::{
    rt::{TokioExecutor, TokioIo},
    server::{conn::auto, graceful::GracefulShutdown},
};
use std::{
    convert::Infallible,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::watch,
    time::sleep,
};

type Body = http_body_util::combinators::BoxBody<Bytes, Infallible>;
fn variable(k: &str) -> String {
    std::env::var(k).unwrap_or_default()
}

#[derive(Default)]
struct Shop {
    /// What a test ordered this copy to do wrong.
    broken: Mutex<String>,
    /// Numbers of the requests with an effect, to find one that ran twice.
    done: Mutex<Vec<String>>,
    /// Header of the last request with a trace.
    trace: Mutex<String>,
    /// All requests that arrived, also those that were broken on purpose.
    count: AtomicU64,
    /// Everything that came as OTLP, unread.
    spans: Mutex<Vec<u8>>,
}
fn plain(code: u16, text: String) -> Response<Body> {
    Response::builder().status(code).body(Full::new(text.into()).boxed()).unwrap()
}
async fn answer(q: Request<Incoming>, shop: Arc<Shop>) -> Result<Response<Body>, std::io::Error> {
    let (head, body) = q.into_parts();
    let b = body.collect().await.map(|b| b.to_bytes()).unwrap_or_default();
    if let Some(t) = head.headers.get("traceparent") {
        *shop.trace.lock().unwrap() = t.to_str().unwrap_or_default().into();
    }
    match head.uri.path() {
        "/break" => {
            *shop.broken.lock().unwrap() = String::from_utf8_lossy(&b).trim().into();
            return Ok(plain(200, "ok\n".into()));
        }
        "/count" => return Ok(plain(200, shop.count.load(Relaxed).to_string())),
        // How often the bytes in this header occur in the spans, and how many bytes there are.
        "/spans" => {
            let hex = head.headers.get("x-find").map_or(&b""[..], |h| h.as_bytes());
            let digits = |p: &[u8]| u8::from_str_radix(std::str::from_utf8(p).ok()?, 16).ok();
            let find: Vec<u8> = hex.chunks(2).filter_map(digits).collect();
            let all = shop.spans.lock().unwrap();
            let n = all.windows(find.len().max(1)).filter(|w| *w == find).count();
            return Ok(plain(200, format!("{n} {}", all.len())));
        }
        "/opentelemetry.proto.collector.trace.v1.TraceService/Export" | "/v1/traces" => {
            shop.spans.lock().unwrap().extend_from_slice(&b);
        }
        "/ready" => return Ok(plain(200, "ok\n".into())),
        "/done" => return Ok(plain(200, shop.done.lock().unwrap().join("\n"))),
        "/trace" => return Ok(plain(200, shop.trace.lock().unwrap().clone())),
        _ => {}
    }
    shop.count.fetch_add(1, Relaxed);
    if let Some(n) = head.headers.get("x-number") {
        shop.done.lock().unwrap().push(n.to_str().unwrap_or_default().into());
    }
    let broken = shop.broken.lock().unwrap().clone();
    let grpc =
        head.headers.get("content-type").is_some_and(|t| t.as_bytes().starts_with(b"application/grpc"));
    match broken.as_str() {
        "reset" => return Err(std::io::Error::other("broken on purpose")),
        "error" if !grpc => return Ok(plain(500, "broken on purpose\n".into())),
        "unavailable" if !grpc => return Ok(plain(503, "broken on purpose\n".into())),
        "hang" => sleep(Duration::from_secs(60)).await,
        _ => {}
    }
    sleep(Duration::from_millis(variable("WORK_MS").parse().unwrap_or(5))).await;
    let who = format!("{} {} {}\n", variable("VERSION"), variable("NODE"), variable("COPY"));
    if !grpc {
        return Ok(plain(200, who));
    }
    if !broken.is_empty() {
        // Servers send an error without a message in the head of the answer ("Trailers-Only").
        let answer =
            Response::builder().header("content-type", "application/grpc").header("grpc-status", "14");
        return Ok(answer.body(StreamBody::new(futures::<Result<Frame<Bytes>, _>, 0>([])).boxed()).unwrap());
    }
    let mut end = HeaderMap::new();
    end.insert("grpc-status", "0".parse().unwrap());
    let mut data = vec![0];
    data.extend((who.len() as u32).to_be_bytes());
    data.extend(who.bytes());
    let parts = [Ok(Frame::data(Bytes::from(data))), Ok(Frame::trailers(end))];
    let body = StreamBody::new(futures(parts)).boxed();
    Ok(Response::builder().header("content-type", "application/grpc").body(body).unwrap())
}
/// A stream of things that are there already.
fn futures<T: Send + Sync + 'static, const N: usize>(all: [T; N]) -> Ready<T> {
    Ready(all.into_iter().collect())
}
struct Ready<T>(std::collections::VecDeque<T>);
impl<T> Unpin for Ready<T> {}
impl<T> futures_core::Stream for Ready<T> {
    type Item = T;
    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<T>> {
        std::task::Poll::Ready(self.0.pop_front())
    }
}

/// One answer for each line. Plain TCP has no word for "this was the last answer", so a program that
/// has to stop closes right after an answer: the caller sees the end before it sends the next line.
/// Closing while nothing happens would lose a line that is on its way.
async fn lines(s: TcpStream, mut end: watch::Receiver<bool>) {
    let (r, mut w) = s.into_split();
    let mut r = BufReader::new(r).lines();
    loop {
        tokio::select! {
            l = r.next_line() => {
                let Ok(Some(l)) = l else { return };
                sleep(Duration::from_millis(2)).await;
                if w.write_all(format!("{l} {}\n", variable("VERSION")).as_bytes()).await.is_err() {
                    return;
                }
                if *end.borrow() {
                    return;
                }
            }
            // Nobody says anything: then nobody is hurt.
            () = async {
                let _ = end.wait_for(|e| *e).await;
                sleep(Duration::from_secs(5)).await;
            } => return,
        }
    }
}
pub async fn serve() {
    let shop = Arc::new(Shop::default());
    let http = TcpListener::bind("0.0.0.0:8080").await.unwrap();
    let tcp = TcpListener::bind("0.0.0.0:9000").await.unwrap();
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
    let (graceful, (ending, end)) = (GracefulShutdown::new(), watch::channel(false));
    let builder = auto::Builder::new(TokioExecutor::new());
    println!("listening");
    loop {
        tokio::select! {
            Ok((s, _)) = http.accept() => {
                let shop = shop.clone();
                let _ = s.set_nodelay(true);
                let c = builder.serve_connection(TokioIo::new(s), service_fn(move |q| answer(q, shop.clone())));
                let c = graceful.watch(c.into_owned());
                tokio::spawn(async move { let _ = c.await; });
            }
            Ok((s, _)) = tcp.accept() => drop(tokio::spawn(lines(s, end.clone()))),
            _ = term.recv() => break,
        }
    }
    println!("leaving");
    drop((http, tcp, end));
    let _ = ending.send(true);
    graceful.shutdown().await;
    ending.closed().await;
    println!("left");
}
