//! The parts that run on the machines and in copies.
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::Write as _,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

// ---- HTTP, as little as possible ----

async fn question(s: &mut TcpStream) -> Option<(String, String, Vec<u8>)> {
    let mut b = Vec::new();
    let end = loop {
        if let Some(i) = b.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if b.len() > 1 << 16 || s.read_buf(&mut b).await.ok()? == 0 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&b[..end]).into_owned();
    let length = head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok())?
    });
    let mut body = b.split_off(end);
    while body.len() < length.unwrap_or(0) {
        if s.read_buf(&mut body).await.ok()? == 0 {
            return None;
        }
    }
    let mut w = head.split_whitespace();
    Some((w.next()?.into(), w.next()?.into(), body))
}
async fn answer(s: &mut TcpStream, code: u16, kind: &str, body: &[u8]) {
    let n = body.len();
    let h = format!(
        "HTTP/1.1 {code} X\r\nContent-Type: {kind}\r\nContent-Length: {n}\r\nConnection: close\r\n\r\n"
    );
    let _ = s.write_all(h.as_bytes()).await;
    let _ = s.write_all(body).await;
}
/// The body of a good answer.
pub async fn get(to: &str, path: &str) -> Result<String, String> {
    ask(to, "shop.test", path, None).await
}
pub async fn ask(to: &str, host: &str, path: &str, put: Option<&str>) -> Result<String, String> {
    let work = async {
        let mut s = TcpStream::connect(to).await.map_err(|e| format!("connect: {e}"))?;
        let (method, body) = put.map_or(("GET", ""), |b| ("PUT", b));
        let q = format!(
            "{method} {path} HTTP/1.1\r\nHost: {host}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        s.write_all(q.as_bytes()).await.map_err(|e| format!("send: {e}"))?;
        let mut b = Vec::new();
        s.read_to_end(&mut b).await.map_err(|e| format!("answer: {e}"))?;
        let t = String::from_utf8_lossy(&b).into_owned();
        let (head, body) = t.split_once("\r\n\r\n").ok_or("no answer")?;
        if head.contains(" 200 ") {
            Ok(body.to_owned())
        } else {
            Err(head.lines().next().unwrap_or("").into())
        }
    };
    timeout(Duration::from_secs(2), work).await.unwrap_or_else(|_| Err("2 s without an answer".into()))
}

// ---- the program in copies ----

async fn act(method: &str, path: &str, body: &[u8]) -> Result<String, String> {
    let text = |e: std::io::Error| e.to_string();
    if let Some(to) = path.strip_prefix("/try/") {
        return get(to, "/ready").await.map(|_| "reached\n".into());
    }
    Ok(match (method, path) {
        ("GET", "/ready" | "/") => "ok\n".into(),
        ("GET", "/who") => {
            let v = |k: &str| std::env::var(k).unwrap_or_default();
            format!("{} {}\n", v("COPY"), v("NODE"))
        }
        ("GET", "/secret") => format!("{}\n", std::env::var("SESSION_KEY").is_ok_and(|s| s.len() >= 16)),
        ("GET", "/certificate") => std::fs::read_to_string("/run/identity/tls.crt").map_err(text)?,
        ("GET", "/value") => std::fs::read_to_string("/data/value").map_err(text)?,
        ("PUT", "/value") => {
            let mut f = std::fs::File::create("/data/new").map_err(text)?;
            f.write_all(body).and_then(|()| f.sync_all()).map_err(text)?;
            std::fs::rename("/data/new", "/data/value").map_err(text)?;
            std::fs::File::open("/data").and_then(|d| d.sync_all()).map_err(text)?;
            "written\n".into()
        }
        _ => return Err("not found".into()),
    })
}
pub async fn serve() {
    let l = TcpListener::bind("0.0.0.0:8080").await.unwrap();
    println!("listening");
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
    loop {
        tokio::select! {
            r = l.accept() => {
                let Ok((mut s, _)) = r else { continue };
                tokio::spawn(async move {
                    let Some((m, p, b)) = question(&mut s).await else { return };
                    match act(&m, &p, &b).await {
                        Ok(t) => answer(&mut s, 200, "text/plain", t.as_bytes()).await,
                        Err(e) => answer(&mut s, 503, "text/plain", e.as_bytes()).await,
                    }
                });
            }
            _ = term.recv() => break,
        }
    }
    drop(l);
    sleep(Duration::from_secs(1)).await;
}

// ---- its image ----

/// This program alone in an image. The same file always gives the same digest, so every machine can
/// serve the image to itself.
pub struct Image {
    blobs: BTreeMap<String, Vec<u8>>,
    name: String,
}
impl Image {
    pub fn own() -> Image {
        Image::of(&std::env::current_exe().unwrap())
    }
    pub fn of(program: &std::path::Path) -> Image {
        let me = std::fs::read(program).unwrap();
        let mut t = tar::Builder::new(Vec::new());
        let mut h = tar::Header::new_gnu();
        h.set_size(me.len() as u64);
        h.set_mode(0o755);
        h.set_mtime(0);
        h.set_uid(0);
        h.set_gid(0);
        t.append_data(&mut h, "shop", &me[..]).unwrap();
        let mut i = Image { blobs: BTreeMap::new(), name: String::new() };
        let layer = i.put(t.into_inner().unwrap());
        let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "amd64" };
        let config = i.put(
            serde_json::to_vec(&serde_json::json!({"architecture": arch, "os": "linux",
                "config": {"User": "10001:10001", "Entrypoint": ["/shop"]},
                "rootfs": {"type": "layers", "diff_ids": [layer.0]}}))
            .unwrap(),
        );
        let d =
            |t: &str, b: &(String, usize)| serde_json::json!({"mediaType": t, "digest": b.0, "size": b.1});
        let manifest = serde_json::json!({"schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "config": d("application/vnd.oci.image.config.v1+json", &config),
            "layers": [d("application/vnd.oci.image.layer.v1.tar", &layer)]});
        i.name = i.put(serde_json::to_vec(&manifest).unwrap()).0;
        i
    }
    fn put(&mut self, b: Vec<u8>) -> (String, usize) {
        let hex: String = Sha256::digest(&b).iter().map(|b| format!("{b:02x}")).collect();
        let (name, n) = (format!("sha256:{hex}"), b.len());
        self.blobs.insert(name.clone(), b);
        (name, n)
    }
    pub fn reference(&self) -> String {
        format!("127.0.0.1:5555/shop@{}", self.name)
    }
}
/// With a password it is a private one on the next port, for the user `robot`.
pub async fn registry(image: Image, password: Option<String>) {
    let image = Arc::new(image);
    let l = TcpListener::bind(if password.is_some() { "127.0.0.1:5556" } else { "127.0.0.1:5555" }).await.unwrap();
    let login = password.map(|p| Arc::new(format!("Basic {}", base64(format!("robot:{}", p.trim()).as_bytes()))));
    while let Ok((mut s, _)) = l.accept().await {
        let (image, login) = (image.clone(), login.clone());
        tokio::spawn(async move {
            let mut head = vec![0; 16384];
            let Ok(n) = s.peek(&mut head).await else { return };
            let head = String::from_utf8_lossy(&head[..n]).into_owned();
            let Some((_, path, _)) = question(&mut s).await else { return };
            if login.is_some_and(|l| !head.contains(l.as_str())) {
                let no = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\n\
                    Content-Length: 2\r\nConnection: close\r\n\r\n{}";
                let _ = s.write_all(no.as_bytes()).await;
                return;
            }
            let kind = match path.contains("/manifests/") {
                true => "application/vnd.oci.image.manifest.v1+json",
                false => "application/octet-stream",
            };
            match image.blobs.get(path.rsplit('/').next().unwrap_or("")) {
                Some(b) => answer(&mut s, 200, kind, b).await,
                None if path == "/v2/" => answer(&mut s, 200, "application/json", b"{}").await,
                None => answer(&mut s, 404, "application/json", b"{}").await,
            }
        });
    }
}

fn base64(b: &[u8]) -> String {
    const ALL: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in b.chunks(3) {
        let n = c.iter().fold(0u32, |n, x| n << 8 | u32::from(*x)) << (8 * (3 - c.len()));
        for i in 0..4 {
            out.push(if i <= c.len() { ALL[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

// ---- load ----

/// Ten requests a second, each on a connection of its own. One line for each: when, and how it went.
pub async fn load(to: &str) {
    let mut n = tokio::time::interval(Duration::from_millis(100));
    loop {
        n.tick().await;
        let to = to.to_owned();
        tokio::spawn(async move {
            let at = now();
            let r = get(&to, "/who").await;
            println!("{at} {}", r.map_or_else(|e| format!("FAILED {e}"), |t| format!("ok {}", t.trim())));
        });
    }
}
