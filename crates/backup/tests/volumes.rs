//! restic's requests through the gate into a bucket. The bucket is made of code: it checks signatures by itself, gives
//! short pages, loses answers and is busy.
use http_body_util::{BodyExt, Full};
use hyper::{
    Request, Response,
    body::{Bytes, Incoming},
    http::request::Parts,
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use kermanich_backup::{Config, Credentials, Note, Repository, file::RecoveryKey};
use kermanich_gate::{Bucket, Gate, Sender as _};
use kermanich_model::Id;
use kermanich_proto::backup::{Ask, File, Kind, Rights};
use ring::{digest, hmac};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex, atomic::*},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, UnixListener, UnixStream},
};

const SECRET: &str = "made-up-secret";
const PAGE: usize = 3;

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}
fn sha(b: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, b).as_ref())
}
fn plain(s: &str) -> String {
    let (mut out, mut b) = (vec![], s.bytes());
    while let Some(c) = b.next() {
        let mut half = || char::from(b.next().unwrap()).to_digit(16).unwrap() as u8;
        out.push(if c == b'%' { half() * 16 + half() } else { c });
    }
    String::from_utf8(out).unwrap()
}

#[derive(Default)]
struct S3 {
    files: Mutex<BTreeMap<String, Bytes>>,
    count: AtomicU32,
    /// Every so many requests: do it and say nothing, and be busy. 0: never.
    loses: AtomicU32,
    busy: AtomicU32,
}
impl S3 {
    /// As AWS describes it. Written anew here, so that a mistake is not made twice.
    fn is_signed(q: &Parts, body: &[u8]) -> Result<(), &'static str> {
        let h = |k: &str| q.headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
        let auth = h("authorization");
        let part = |k: &str| auth.split([' ', ',']).find_map(|p| p.strip_prefix(k)).unwrap_or("").to_owned();
        let (names, scope) = (part("SignedHeaders="), part("Credential="));
        if !["host", "x-amz-content-sha256", "x-amz-date"].iter().all(|n| names.split(';').any(|m| m == *n)) {
            return Err("a header is not signed");
        }
        if h("x-amz-content-sha256") != sha(body) {
            return Err("other content than was signed");
        }
        let lines: String = names.split(';').map(|n| format!("{n}:{}\n", h(n))).collect();
        let (path, query) = (q.uri.path(), q.uri.query().unwrap_or(""));
        let whole = format!("{}\n{path}\n{query}\n{lines}\n{names}\n{}", q.method, sha(body));
        let scope = scope.split_once('/').ok_or("no credential")?.1;
        let text = format!("AWS4-HMAC-SHA256\n{}\n{scope}\n{}", h("x-amz-date"), sha(whole.as_bytes()));
        let sign = |k: &[u8], t: &str| {
            hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, k), t.as_bytes()).as_ref().to_vec()
        };
        let key = scope.split('/').fold(format!("AWS4{SECRET}").into_bytes(), |k, part| sign(&k, part));
        if hex(&sign(&key, &text)) == part("Signature=") { Ok(()) } else { Err("the signature is wrong") }
    }
    /// `None`: the line breaks after the work is done.
    async fn answer(&self, q: Request<Incoming>) -> Option<Response<Full<Bytes>>> {
        let (head, body) = q.into_parts();
        let body = body.collect().await.ok()?.to_bytes();
        let n = self.count.fetch_add(1, Ordering::Relaxed) + 1;
        let each = |k: &AtomicU32| n.checked_rem(k.load(Ordering::Relaxed)) == Some(0);
        let say = |status: u16, body: Bytes| {
            let mut r = Response::new(Full::new(body));
            *r.status_mut() = hyper::StatusCode::from_u16(status).unwrap();
            r
        };
        let error = |status, code: &str| say(status, format!("<Error><Code>{code}</Code></Error>").into());
        if let Err(why) = S3::is_signed(&head, &body) {
            return Some(error(403, &why.replace(' ', "")));
        }
        if each(&self.busy) {
            return Some(error(503, "SlowDown"));
        }
        let get = |k: &str| head.headers.get(k).and_then(|v| v.to_str().ok());
        let mut files = self.files.lock().unwrap();
        let path = plain(head.uri.path());
        let key = path.strip_prefix("/example-backup").unwrap().trim_start_matches('/').to_owned();
        let r = match head.method.as_str() {
            "GET" if key.is_empty() => {
                let query = head.uri.query().unwrap();
                let arg = |k: &str| {
                    query
                        .split('&')
                        .find_map(|p| p.strip_prefix(k)?.strip_prefix('='))
                        .map(plain)
                        .unwrap_or_default()
                };
                let (prefix, after) = (arg("prefix"), arg("start-after"));
                let all: Vec<_> =
                    files.iter().filter(|(k, _)| k.starts_with(&prefix) && **k > after).collect();
                let one = |(k, b): &(&String, &Bytes)| {
                    format!("<Contents><Key>{k}</Key><Size>{}</Size></Contents>", b.len())
                };
                let page: String = all.iter().take(PAGE).map(one).collect();
                let more = all.len() > PAGE;
                say(
                    200,
                    format!("<ListBucketResult><IsTruncated>{more}</IsTruncated>{page}</ListBucketResult>")
                        .into(),
                )
            }
            "PUT" if get("if-none-match").is_some() && files.contains_key(&key) => {
                error(412, "PreconditionFailed")
            }
            "PUT" => {
                files.insert(key, body);
                say(200, Bytes::new())
            }
            "DELETE" => {
                files.remove(&key);
                say(204, Bytes::new())
            }
            m => match (files.get(&key), get("range")) {
                (None, _) if m == "HEAD" => say(404, Bytes::new()),
                (None, _) => error(404, "NoSuchKey"),
                (Some(b), Some(r)) => {
                    let (from, to) = r.strip_prefix("bytes=").unwrap().split_once('-').unwrap();
                    let to = to.parse().map_or(b.len(), |t: usize| (t + 1).min(b.len()));
                    say(206, b.slice(from.parse().unwrap()..to))
                }
                (Some(b), None) => say(200, b.clone()),
            },
        };
        (!each(&self.loses)).then_some(r)
    }
}
async fn serve(s3: Arc<S3>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (s, _) = l.accept().await.unwrap();
            let s3 = s3.clone();
            let answer = service_fn(move |q| {
                let s3 = s3.clone();
                async move { s3.answer(q).await.ok_or("the line breaks") }
            });
            tokio::spawn(http1::Builder::new().serve_connection(TokioIo::new(s), answer));
        }
    });
    at
}

static NUMBER: AtomicU32 = AtomicU32::new(0);
fn temp(what: &str) -> PathBuf {
    let n = NUMBER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("kb-{}-{n}-{what}", std::process::id()))
}
fn volume() -> Id {
    Id::from_parts(1, 7)
}
fn repository(endpoint: &str, secret: &str) -> Repository {
    let login = temp("login");
    std::fs::write(&login, format!("aws_access_key_id = made-up\naws_secret_access_key = {secret}\n"))
        .unwrap();
    let c = Config {
        to: "s3://example-backup/some/place".into(),
        region: "eu-central-1".into(),
        endpoint: Some(endpoint.into()),
        ca: None,
        reader: None,
        credentials: Credentials::File(login),
        key: RecoveryKey::fresh().unwrap().writer(),
        mark: None,
    };
    c.volume("home", &volume(), 1).unwrap()
}
fn prefix() -> String {
    format!("some/place/home/volumes/{}/1/", volume())
}

struct Restic(Arc<Gate<Bucket<Repository>>>, PathBuf, tokio::task::JoinHandle<()>);
impl Drop for Restic {
    fn drop(&mut self) {
        self.2.abort();
        let _ = std::fs::remove_file(&self.1);
    }
}
impl Restic {
    fn start(r: Repository, rights: Rights) -> Restic {
        let socket = temp("s");
        let l = UnixListener::bind(&socket).unwrap();
        let gate = Arc::new(Gate::new(Bucket(r), rights));
        let serving = gate.clone();
        Restic(gate, socket, tokio::spawn(async move { drop(serving.serve(l).await) }))
    }
    async fn once(&self, method: &str, path: &str, body: &[u8]) -> (u16, Vec<u8>) {
        let mut s = UnixStream::connect(&self.1).await.unwrap();
        let n = body.len();
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: {n}\r\n\r\n"
        );
        s.write_all(head.as_bytes()).await.unwrap();
        let _ = s.write_all(body).await;
        let mut all = vec![];
        s.read_to_end(&mut all).await.unwrap();
        let end = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        (std::str::from_utf8(&all[9..12]).unwrap().parse().unwrap(), all[end + 4..].to_vec())
    }
    /// As restic does: again after "not now", and not after "no".
    async fn ask(&self, method: &str, path: &str, body: &[u8]) -> (u16, Vec<u8>) {
        for _ in 0..50 {
            let r = self.once(method, path, body).await;
            if r.0 != 503 {
                return r;
            }
        }
        panic!("{method} {path}: {:?}", self.0.seen());
    }
    async fn put(&self, folder: &str, b: &[u8]) -> u16 {
        self.ask("POST", &format!("/{folder}/{}", sha(b)), b).await.0
    }
    async fn list(&self, folder: &str) -> Vec<String> {
        let (status, b) = self.ask("GET", &format!("/{folder}/"), b"").await;
        assert_eq!(status, 200);
        let l: Vec<serde_json::Value> = serde_json::from_slice(&b).unwrap();
        l.iter().map(|f| f["name"].as_str().unwrap().to_owned()).collect()
    }
}
fn names(all: &[Vec<u8>]) -> Vec<String> {
    let mut n: Vec<String> = all.iter().map(|b| sha(b)).collect();
    n.sort();
    n
}

/// Whatever the line does, nothing is missing at the end and nothing is there that should not be.
#[tokio::test]
async fn a_backup_over_a_bad_line() {
    let s3 = Arc::new(S3::default());
    let at = serve(s3.clone()).await;
    let open = |rights| Restic::start(repository(&at, SECRET), rights);
    s3.loses.store(5, Ordering::Relaxed);
    s3.busy.store(3, Ordering::Relaxed);

    let r = open(Rights::Begin);
    assert_eq!(r.ask("HEAD", "/config", b"").await.0, 404);
    assert_eq!(r.put("keys", b"key").await, 200);
    let r = open(Rights::Backup);
    let packs: Vec<Vec<u8>> = (0..20u8).map(|n| vec![n; 1000]).collect();
    for p in &packs {
        assert_eq!(r.put("data", p).await, 200);
    }
    assert_eq!(r.put("index", b"index").await, 200);
    assert_eq!(r.put("snapshots", b"backup").await, 200);
    assert_eq!(r.0.seen().snapshots, [sha(b"backup")]);

    // Seven pages.
    let r = open(Rights::Read);
    assert_eq!(r.list("data").await, names(&packs));
    let one = format!("/data/{}", sha(&packs[4]));
    assert_eq!(r.ask("GET", &one, b"").await, (200, packs[4].clone()));

    // Everything lies where the ordinary restic looks for it.
    let there: Vec<String> = s3.files.lock().unwrap().keys().cloned().collect();
    assert_eq!(there.len(), 23);
    let p = prefix();
    let n = sha(&packs[4]);
    assert!(there.contains(&format!("{p}data/{}/{n}", &n[..2])) && there.iter().all(|k| k.starts_with(&p)));

    let r = open(Rights::Tidy { snapshots: [sha(b"backup")].into() });
    for (folder, b) in [("snapshots", &b"backup"[..]), ("index", b"index"), ("data", &packs[0])] {
        assert_eq!(r.ask("DELETE", &format!("/{folder}/{}", sha(b)), b"").await.0, 200);
    }
    assert!(r.list("snapshots").await.is_empty());
    assert_eq!(r.list("data").await, names(&packs[1..]));
}

/// The signature is what counts. The gate on a stolen machine lets everything through.
#[tokio::test]
async fn a_signature_is_good_for_one_thing() {
    let s3 = Arc::new(S3::default());
    let r = repository(&serve(s3.clone()).await, SECRET);
    let file = |b: &[u8]| File { kind: Kind::Data, name: sha(b) };
    let write = |b: &[u8]| Ask::Write { file: file(b), sha256: sha(b) };
    let code = |a: Result<kermanich_gate::Answer, _>| a.unwrap().status;

    let q = r.sign(write(b"good")).await.unwrap();
    assert_eq!(code(r.send(q.clone(), "other".into()).await), 403, "other content");
    let mut elsewhere = q.clone();
    elsewhere.target = elsewhere.target.replace(&sha(b"good"), &sha(b"old"));
    assert_eq!(code(r.send(elsewhere, "good".into()).await), 403, "another file");
    let mut delete = q.clone();
    delete.method = "DELETE".into();
    assert_eq!(code(r.send(delete, "good".into()).await), 403, "another request");
    assert!(s3.files.lock().unwrap().is_empty());
    assert_eq!(code(r.send(q, "good".into()).await), 200);

    let list = r.sign(Ask::List { kind: Kind::Data, after: None }).await.unwrap();
    let mut wider = list.clone();
    wider.target = wider.target.replace(&volume().to_string(), &Id::from_parts(1, 8).to_string());
    assert_ne!(wider.target, list.target);
    assert_eq!(code(r.send(wider, Bytes::new()).await), 403, "another volume");
}

#[tokio::test]
async fn a_repository_is_begun_once() {
    let s3 = Arc::new(S3::default());
    let at = serve(s3.clone()).await;
    let r = Restic::start(repository(&at, SECRET), Rights::Begin);
    assert_eq!(r.ask("POST", "/config", b"first").await.0, 200);
    assert_eq!(r.ask("POST", "/config", b"second").await.0, 403);
    assert_eq!(s3.files.lock().unwrap()[&format!("{}config", prefix())], "first");
}

#[tokio::test]
async fn a_wrong_login_or_no_line_is_no_empty_repository() {
    let s3 = Arc::new(S3::default());
    let at = serve(s3.clone()).await;
    let r = Restic::start(repository(&at, "wrong"), Rights::Backup);
    for (method, path) in
        [("GET", "/snapshots/"), ("GET", "/config"), ("GET", "/index/"), ("POST", "/config")]
    {
        assert_eq!(r.once(method, path, b"").await.0, 403, "{method} {path}");
    }
    let nobody = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
    let r = Restic::start(repository(&format!("http://{nobody}"), SECRET), Rights::Backup);
    for (method, path) in [("GET", "/snapshots/"), ("HEAD", "/config")] {
        assert_eq!(r.once(method, path, b"").await.0, 503, "{method} {path}");
    }
    assert!(r.0.seen().away.is_some());
}

#[test]
fn a_folder_is_not_enough() {
    let c = Config {
        to: "/mnt/backup".into(),
        region: "x".into(),
        endpoint: None,
        ca: None,
        reader: None,
        credentials: Credentials::Machine,
        key: RecoveryKey::fresh().unwrap().writer(),
        mark: Some("x".into()),
    };
    assert!(c.volume("home", &volume(), 1).is_err());
}
/// The note about a good check goes with a login of its own, and never with the one that writes backups.
#[tokio::test]
async fn only_the_second_login_writes_the_note() {
    let s3 = Arc::new(S3::default());
    let login = |secret: &str| {
        let p = temp("login");
        let t = format!("aws_access_key_id = made-up\naws_secret_access_key = {secret}\n");
        std::fs::write(&p, t).unwrap();
        p
    };
    let c = Config {
        to: "s3://example-backup/some/place".into(),
        region: "eu-central-1".into(),
        endpoint: Some(serve(s3.clone()).await),
        ca: None,
        credentials: Credentials::File(login("not the one that this server knows")),
        reader: Some(login(SECRET)),
        key: RecoveryKey::fresh().unwrap().writer(),
        mark: None,
    };
    let note = async |c: &Config, found| c.note("home", (&volume(), 1), 70, found, "a test").await;
    let whole = Note::Whole { since: 20 };
    assert!(note(&c, whole).await.unwrap());
    let there = s3.files.lock().unwrap().clone();
    let (key, value) = there.first_key_value().unwrap();
    assert_eq!((there.len(), key.as_str()), (1, format!("good/{}", prefix().trim_end_matches('/')).as_str()));
    let v: serde_json::Value = serde_json::from_slice(value).unwrap();
    assert_eq!((v["at"].as_u64(), v["since"].as_u64()), (Some(70), Some(20)));
    assert_eq!(v.get("gone"), None);
    // The last word about it takes the same place.
    assert!(note(&c, Note::Gone).await.unwrap());
    let v: serde_json::Value = serde_json::from_slice(&s3.files.lock().unwrap()[key]).unwrap();
    assert_eq!((v["at"].as_u64(), v["gone"].as_bool(), v.get("since")), (Some(70), Some(true), None));
    // It stays in the file, and without it nothing is written.
    assert_eq!(Config::read("backup.yaml", c.text().as_bytes()).unwrap(), c);
    assert!(
        !note(&Config { reader: None, ..c }, whole).await.unwrap() && s3.files.lock().unwrap().len() == 1
    );
}
