//! GitHub, when `state.yaml` has a section `github`:
//!
//! ```yaml
//! github:
//!   app: "12345"
//!   key: /etc/kermanich/github.pem         # the private key of the App, as GitHub gave it
//!   repositories:
//!     - {name: acme/shop, repository: "https://github.com/acme/shop.git", branch: main, showNames: false}
//!   webhook: {listen: "127.0.0.1:7610", secret: /etc/kermanich/github.secret}   # only makes it faster
//! ```
use kermanich_control::{
    builtin::Context,
    db::Db,
    promote::Promoter,
    pulls::{KeptRow, Pulls, Repository},
    sync::Syncer,
};
use kermanich_github::{
    Client, Kept, Options, RealClock, Signer, jwt,
    webhook::{Door, Knock, MAX_BODY},
};
use kermanich_gitsync::state::{PullRequests, read_config};
use kermanich_model::Value;
use kermanich_proto::{BoxFuture, Fault};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

/// The key is read for each token and not kept.
struct KeyFile(PathBuf);
impl Signer for KeyFile {
    fn token<'a>(&'a self, app: &'a str, now_seconds: u64) -> BoxFuture<'a, Result<String, Fault>> {
        Box::pin(async move {
            let name = self.0.display();
            let pem = fs::read_to_string(&self.0)
                .map_err(|e| Fault::new("Unreadable", format!("cannot read {name}: {e}")))?;
            jwt(app, now_seconds, &pem)
        })
    }
}

struct Settings {
    app: u64,
    key: PathBuf,
    /// Only for tests.
    base: Option<String>,
    repositories: Vec<Repository>,
    webhook: Option<(String, PathBuf)>,
}
/// Address to listen on, and what checks the notices.
type Hook = (String, Door);
fn settings(name: &str, text: &[u8]) -> Result<Option<Settings>, String> {
    let docs = kermanich_file::parse(name, text).map_err(|e| e.to_string())?;
    let Some(g) = docs.first().and_then(|d| d.value.get("github")) else { return Ok(None) };
    let bad = |w: &str| format!("{name}: github: {w}");
    let known = ["app", "key", "repositories", "webhook", "testAddress"];
    let m = g.as_map().ok_or_else(|| bad("must be a map"))?;
    if let Some(k) = m.keys().find(|k| !known.contains(&k.as_str())) {
        return Err(bad(&format!("`{k}` is not known here")));
    }
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_text).map(str::to_owned);
    let need = |v: &Value, k: &str| text(v, k).ok_or_else(|| bad(&format!("`{k}` is missing or not text")));
    let mut repositories = vec![];
    for r in g.get("repositories").and_then(Value::as_list).unwrap_or_default() {
        repositories.push(Repository {
            name: need(r, "name")?.parse().map_err(|f: Fault| bad(&f.text))?,
            address: need(r, "repository")?,
            branch: text(r, "branch").unwrap_or_else(|| "main".into()),
            names: r.get("showNames").and_then(Value::as_bool).unwrap_or(false),
        });
    }
    let webhook = match g.get("webhook") {
        None => None,
        Some(w) => Some((need(w, "listen")?, need(w, "secret")?.into())),
    };
    Ok(Some(Settings {
        app: need(g, "app")?.parse().map_err(|_| bad("`app` is the number of the App, as text"))?,
        key: need(g, "key")?.into(),
        base: text(g, "testAddress"),
        repositories,
        webhook,
    }))
}

/// Opens pull requests for pins that a person has to merge.
struct Opens(Arc<Client>, Vec<Repository>);
impl PullRequests for Opens {
    fn open<'a>(
        &'a self,
        repository: &'a str,
        from: &'a str,
        to: &'a str,
        title: &'a str,
    ) -> BoxFuture<'a, Result<String, Fault>> {
        Box::pin(async move {
            let Some(r) = self.1.iter().find(|r| r.address == repository) else {
                return Err(Fault::new("NotAllowed", format!("{repository} is not under `github`")));
            };
            let body = "Opened for a promotion. The step goes on once this is merged.";
            let (p, _) = self.0.open_pull(&r.name, from, to, title, body).await?;
            Ok(format!("https://github.com/{}/pull/{}", r.name, p.number))
        })
    }
}

/// What works while this member leads.
pub struct GitHub {
    s: Settings,
    client: Arc<Client>,
    installations: Vec<String>,
    door: Option<Hook>,
}
/// `None`: `state.yaml` does not mention GitHub, or is not there.
pub fn read(etc: &Path, db: &Db, me: &str) -> Result<Option<GitHub>, String> {
    let file = etc.join("state.yaml");
    let name = file.display().to_string();
    let text = match fs::read(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read {name}: {e}")),
    };
    let Some(s) = settings(&name, &text)? else { return Ok(None) };
    let mut installations: Vec<String> = read_config(&name, &text)?.installations.into_keys().collect();
    if installations.is_empty() {
        installations.push(me.into());
    }
    let door = match &s.webhook {
        None => None,
        Some((listen, file)) => {
            let name = file.display().to_string();
            let secret = fs::read(file).map_err(|e| format!("cannot read {name}: {e}"))?;
            let door = Door::new(secret.trim_ascii()).map_err(|f| format!("{name}: {}", f.text))?;
            Some((listen.clone(), door))
        }
    };
    let kept = kept(db);
    let options = Options {
        base: s.base.clone(),
        // All installations share the App and what it may write.
        writes_per_hour: (400 / installations.len()).max(1),
        kept,
        ..Options::default()
    };
    let signer = Arc::new(KeyFile(s.key.clone()));
    let client = Client::new(s.app, signer, Arc::new(RealClock), options).map_err(|f| f.text)?;
    Ok(Some(GitHub { s, client: Arc::new(client), installations, door }))
}
impl GitHub {
    pub fn opens(&self) -> Arc<dyn PullRequests> {
        Arc::new(Opens(self.client.clone(), self.s.repositories.clone()))
    }
    /// From here on no commit is applied before GitHub was asked about it.
    pub fn join(self, c: &Context, syncer: &Arc<Syncer>, promoter: &Arc<Promoter>) -> Work {
        let all = self.s.repositories;
        let p = Pulls::new(c.clone(), syncer.clone(), promoter.clone(), self.client, all, self.installations);
        let pulls = Arc::new(p);
        syncer.ask(pulls.clone());
        Work { pulls, door: self.door }
    }
}
pub struct Work {
    pulls: Arc<Pulls>,
    door: Option<Hook>,
}
impl Work {
    /// Ends when it is dropped, with everything in it.
    pub async fn run(self) {
        let pulls = self.pulls.clone();
        let hear = async {
            match self.door {
                Some((listen, door)) => serve(listen, door, self.pulls).await,
                None => std::future::pending().await,
            }
        };
        tokio::join!(pulls.run(), hear);
    }
}
fn kept(db: &Db) -> Kept {
    let k = db.view().row::<KeptRow>("github").unwrap_or_default();
    Kept { writes: k.writes, quiet_until: k.quiet_until }
}

const PATIENCE: Duration = Duration::from_secs(10);
/// One notice after the other: somebody who sends many gains nothing.
async fn serve(listen: String, mut door: Door, pulls: Arc<Pulls>) {
    let l = loop {
        match TcpListener::bind(&listen).await {
            Ok(l) => break l,
            Err(e) => {
                eprintln!("core: webhooks cannot listen on {listen}: {e}. Reading goes on without them")
            }
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    };
    loop {
        let Ok((s, _)) = l.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        if let Ok(Some(true)) = tokio::time::timeout(PATIENCE, notice(s, &mut door)).await {
            pulls.wake.notify_one();
        }
    }
}
/// `true`: something may have changed. Understands just enough HTTP for a proxy in front of it.
async fn notice(s: TcpStream, door: &mut Door) -> Option<bool> {
    let mut s = BufReader::new(s);
    let mut head = vec![];
    while !head.ends_with(b"\r\n\r\n") {
        let n = (&mut s).take(16_384 - head.len() as u64).read_until(b'\n', &mut head).await.ok()?;
        if n == 0 {
            return None;
        }
    }
    let text = String::from_utf8(head).ok()?;
    let headers: Vec<(String, &str)> = text
        .lines()
        .skip(1)
        .filter_map(|l| l.split_once(':').map(|(k, v)| (k.to_ascii_lowercase(), v.trim())))
        .collect();
    let header = |name: &str| headers.iter().find(|h| h.0 == name).map(|h| h.1);
    let size: Option<usize> =
        header("content-length").and_then(|n| n.parse().ok()).filter(|n| *n <= MAX_BODY);
    let (code, look) = match size {
        Some(size) if text.starts_with("POST ") => {
            let mut body = vec![0; size];
            s.read_exact(&mut body).await.ok()?;
            match door.knock(header, &body) {
                Ok(k) => (202, matches!(k, Knock::Look { .. })),
                Err(_) => (401, false),
            }
        }
        _ => (400, false),
    };
    let answer = format!("HTTP/1.1 {code} X\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
    let _ = s.get_mut().write_all(answer.as_bytes()).await;
    Some(look)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::hmac;

    const SECRET: &[u8] = b"sixteen letters!";
    /// What is answered, and whether we look.
    async fn send(door: &mut Door, raw: Vec<u8>) -> (String, Option<bool>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        let client = tokio::spawn(async move {
            let mut c = TcpStream::connect(at).await.unwrap();
            // A refusal may come before everything was sent.
            let _ = c.write_all(&raw).await;
            let _ = c.shutdown().await;
            let mut got = vec![];
            let _ = c.read_to_end(&mut got).await;
            String::from_utf8_lossy(&got).lines().next().unwrap_or_default().to_owned()
        });
        let (s, _) = l.accept().await.unwrap();
        let look = notice(s, door).await;
        (client.await.unwrap(), look)
    }
    fn post(body: &str, secret: &[u8], delivery: &str) -> Vec<u8> {
        let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, secret), body.as_bytes());
        let hex: String = tag.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        format!(
            "POST /hook HTTP/1.1\r\nHost: x\r\nX-GitHub-Event: pull_request\r\nX-GitHub-Delivery: {delivery}\r\n\
             X-Hub-Signature-256: sha256={hex}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    #[tokio::test]
    async fn only_signed_notices_wake_us() {
        let mut door = Door::new(SECRET).unwrap();
        let body = r#"{"repository": {"full_name": "acme/shop"}, "pull_request": {"number": 1}}"#;
        let (a, look) = send(&mut door, post(body, SECRET, "one")).await;
        assert!(a.contains("202") && look == Some(true), "{a}");
        // The same once more, and one from somebody who does not know the secret.
        assert_eq!(send(&mut door, post(body, SECRET, "one")).await.1, Some(false));
        let (a, look) = send(&mut door, post(body, b"another secret !", "two")).await;
        assert!(a.contains("401") && look == Some(false), "{a}");

        let refused = [
            b"GET / HTTP/1.1\r\n\r\n".to_vec(),
            b"POST / HTTP/1.1\r\n\r\n".to_vec(),
            b"POST / HTTP/1.1\r\nContent-Length: 99999999999\r\n\r\n".to_vec(),
            b"POST / HTTP/1.1\r\nContent-Length: -1\r\n\r\n".to_vec(),
        ];
        for raw in refused {
            let (a, look) = send(&mut door, raw).await;
            assert!(a.contains("400") && look == Some(false), "{a}");
        }
        // Headers without an end, text that is none, and a body that breaks off.
        let mut cut = post(body, SECRET, "three");
        cut.truncate(cut.len() - 5);
        for raw in [vec![b'a'; 40_000], vec![0xff; 100], vec![], cut] {
            assert_eq!(send(&mut door, raw).await.1, None);
        }
    }
    #[test]
    fn settings_are_read_whole_or_not_at_all() {
        let good = "github:\n  app: \"12\"\n  key: /k\n  repositories: [{name: acme/shop, repository: \"https://x/y.git\"}]\n";
        let s = settings("state.yaml", good.as_bytes()).unwrap().unwrap();
        assert_eq!((s.app, s.repositories[0].branch.as_str(), s.repositories[0].names), (12, "main", false));
        assert!(settings("state.yaml", b"repository: x\n").unwrap().is_none());
        for (from, to) in
            [("app: \"12\"", "app: \"x\""), ("  key: /k\n", ""), ("acme/shop", "shop"), ("key:", "kee:")]
        {
            assert!(settings("state.yaml", good.replace(from, to).as_bytes()).is_err(), "{to}");
        }
    }
}
