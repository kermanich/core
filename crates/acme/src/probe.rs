//! Asks port 80 of a name as a stranger would, before the authority does it.
use http_body_util::{BodyExt, Empty, Limited};
use hyper::{Request, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use kermanich_proto::BoxFuture;
use std::{net::IpAddr, time::Duration};
use tokio::{net::TcpStream, task::JoinSet, time::timeout};

const PATIENCE: Duration = Duration::from_secs(5);
/// More than any proof has.
const MAX_ANSWER: usize = 4096;

/// What each address of a name says. Empty: the name has no address.
pub type Said = Vec<(IpAddr, Result<String, String>)>;
pub trait Probe: Send + Sync {
    /// `http://<host><path>`. `Err`: nobody answers there, or not with a text.
    fn ask<'a>(&'a self, host: &'a str, path: &'a str) -> BoxFuture<'a, Said>;
}
/// The real one.
pub struct Port80;
pub(crate) async fn one(at: IpAddr, port: u16, host: &str, path: &str) -> Result<String, String> {
    let text = |e: &dyn std::fmt::Display| e.to_string();
    let s = TcpStream::connect((at, port)).await.map_err(|e| text(&e))?;
    let r = Request::builder().uri(path).header("host", host).header("user-agent", "kermanich");
    let r = r.body(Empty::<Bytes>::new()).map_err(|e| text(&e))?;
    let (mut send, connection) = http1::handshake(TokioIo::new(s)).await.map_err(|e| text(&e))?;
    let mut tasks = JoinSet::new();
    tasks.spawn(connection);
    let (head, body) = send.send_request(r).await.map_err(|e| text(&e))?.into_parts();
    // The authority follows it, we do not. So it is no wrong answer, only none.
    if head.status.is_redirection() {
        return Err(format!("it sends callers elsewhere ({})", head.status.as_u16()));
    }
    let body = Limited::new(body, MAX_ANSWER).collect().await;
    // Too long to be a proof is another answer than the right one.
    Ok(body.map(|b| String::from_utf8_lossy(&b.to_bytes()).into_owned()).unwrap_or_default())
}
impl Probe for Port80 {
    fn ask<'a>(&'a self, host: &'a str, path: &'a str) -> BoxFuture<'a, Said> {
        Box::pin(async move {
            let all = timeout(PATIENCE, tokio::net::lookup_host((host, 80))).await;
            let mut all: Vec<IpAddr> = all.into_iter().flatten().flatten().map(|a| a.ip()).collect();
            all.sort();
            all.dedup();
            let mut out = vec![];
            for at in all.into_iter().take(8) {
                let said = timeout(PATIENCE, one(at, 80, host, path)).await;
                out.push((at, said.unwrap_or_else(|_| Err("no answer in time".into()))));
            }
            out
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    #[tokio::test]
    async fn what_a_name_answers() {
        for (answer, want) in [
            ("HTTP/1.1 200 OK\r\ncontent-length: 3\r\n\r\na.b", Ok("a.b")),
            ("HTTP/1.1 404 Not Found\r\ncontent-length: 2\r\n\r\nno", Ok("no")),
            (
                "HTTP/1.1 301 Moved\r\nlocation: https://x/\r\ncontent-length: 0\r\n\r\n",
                Err("elsewhere (301)"),
            ),
        ] {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = l.local_addr().unwrap().port();
            let asked = tokio::spawn(async move {
                let (mut s, _) = l.accept().await.unwrap();
                let mut got = vec![0; 1000];
                let n = s.read(&mut got).await.unwrap();
                s.write_all(answer.as_bytes()).await.unwrap();
                String::from_utf8_lossy(&got[..n]).to_ascii_lowercase()
            });
            let said = one([127, 0, 0, 1].into(), port, "shop.example.com", "/.well-known/x").await;
            match (want, said) {
                (Ok(w), Ok(s)) => assert_eq!(s, w),
                (Err(w), Err(s)) => assert!(s.contains(w), "{s}"),
                x => panic!("{x:?}"),
            }
            let asked = asked.await.unwrap();
            assert!(
                asked.starts_with("get /.well-known/x http/1.1") && asked.contains("host: shop.example.com")
            );
        }
        assert!(one([127, 0, 0, 1].into(), 1, "a.example", "/").await.is_err());
    }
}
