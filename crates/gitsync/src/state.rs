//! What installations say to each other, as signed commits in a repository of its own, and the pins
//! of packages in repositories that this installation may write to.
//!
//! `/etc/kermanich/state.yaml`:
//! ```yaml
//! repository: ssh://git@git.example.com/state.git   # without it, the notes stay in the own store
//! key: /etc/kermanich/git/state.key                 # or `credentials`, as in sources.yaml
//! installations:                                    # who may speak: the public keys
//!   dev: ssh-ed25519 AAAA…
//!   eu: ssh-ed25519 AAAA…
//! commits:                                          # where pins may be raised
//!   - {repository: https://git.example.com/shop.git, branch: main, credentials: /etc/kermanich/git/shop.credentials}
//! ```
//! Nothing here trusts the server: a commit counts for the installation whose key has signed it, and
//! every write names the commit that it replaces.
use crate::{
    git::{Failed, HEAD, Mirror, is_commit},
    packages,
    trust::{Source, branch_name, protocol_of},
};
use ed25519_dalek::SigningKey;
use kermanich_control::exchange::{Pin, Pins, Raise, Raised};
use kermanich_file::edit::set_pin;
use kermanich_model::Value;
use kermanich_proto::{
    BoxFuture, Fault,
    exchange::{Branch, Exchange, Files, Written},
};
use kermanich_sign::Public;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::sync::Mutex;

const LOCAL: Duration = Duration::from_secs(60);
const PUSH: Duration = Duration::from_secs(60);
const MAX: u64 = 1 << 30;
/// In one branch of another installation.
const MAX_FILES: usize = 1_000;
const MAX_SIZE: u64 = 32 << 20;
const HEADS: &str = "refs/kermanich/state/";
/// As `git commit -S` with SSH keys does it.
const NAMESPACE: &str = "git";
const TRIES: usize = 5;

#[derive(Clone, Debug, Default)]
pub struct Config {
    pub state: Option<Source>,
    pub installations: BTreeMap<String, Public>,
    pub commits: Vec<Source>,
    /// Repositories in which this installation raises a pin only by a pull request, whatever the
    /// installation says that asks for it.
    pub reviewed: Vec<String>,
}
pub fn read_config(name: &str, text: &[u8]) -> Result<Config, String> {
    let docs = kermanich_file::parse(name, text).map_err(|e| e.to_string())?;
    let [doc] = &docs[..] else { return Err(format!("{name}: needs exactly one document")) };
    let known = ["repository", "credentials", "key", "installations", "commits", "github"];
    let Some(m) = doc.value.as_map() else { return Err(format!("{name}: must be a map")) };
    if let Some(k) = m.keys().find(|k| !known.contains(&k.as_str())) {
        return Err(format!("{name}: `{k}` is not known here"));
    }
    let source = |v: &Value| -> Result<Source, String> {
        let text = |k: &str| v.get(k).and_then(Value::as_text).map(str::to_owned);
        let repository = text("repository").ok_or_else(|| format!("{name}: `repository` is missing"))?;
        let file = |k: &str| match text(k) {
            Some(f)
                if !f.starts_with('/')
                    || f.contains(|c: char| c.is_whitespace() || "'\"\\$`".contains(c)) =>
            {
                Err(format!("{name}: `{k}` needs a full path without blanks and quotes"))
            }
            f => Ok(f),
        };
        let branch = text("branch").unwrap_or_else(|| "main".into());
        if !branch_name(&branch) {
            return Err(format!("{name}: `{branch}` is no name of a branch"));
        }
        let protocol = protocol_of(&repository).map_err(|e| format!("{name}: {e}"))?;
        let (credentials, key) = (file("credentials")?, file("key")?);
        Ok(Source { repository, protocol, branch, folders: vec![], credentials, key })
    };
    let mut c = Config::default();
    if m.contains_key("repository") {
        c.state = Some(source(&doc.value)?);
    }
    for (k, v) in m.get("installations").and_then(Value::as_map).into_iter().flatten() {
        let line = v.as_text().unwrap_or_default();
        let key = Public::parse(line).map_err(|e| format!("{name}: the key of {k}: {e}"))?;
        if c.installations.values().any(|o| *o == key) {
            return Err(format!("{name}: {k} has the key of another installation"));
        }
        c.installations.insert(k.clone(), key);
    }
    if m.get("commits").is_some_and(|c| c.as_list().is_none()) {
        return Err(format!("{name}: `commits` is a list"));
    }
    for s in m.get("commits").and_then(Value::as_list).unwrap_or_default() {
        let known = ["repository", "branch", "credentials", "key", "pullRequest"];
        let keys = s.as_map().ok_or_else(|| format!("{name}: `commits` is a list of {{repository: …}}"))?;
        if let Some(k) = keys.keys().find(|k| !known.contains(&k.as_str())) {
            return Err(format!("{name}: `{k}` is not known under `commits`"));
        }
        let one = source(s)?;
        match s.get("pullRequest").map(Value::as_bool) {
            None | Some(Some(false)) => {}
            Some(Some(true)) => c.reviewed.push(one.repository.clone()),
            Some(None) => return Err(format!("{name}: `pullRequest` is true or false")),
        }
        c.commits.push(one);
    }
    Ok(c)
}

/// The key of this installation. It is made at the first start, and the line in `<file>.pub` has to
/// go into `state.yaml` of the others.
pub fn own_key(file: &Path) -> Result<SigningKey, String> {
    let bad = |e: String| format!("{}: {e}", file.display());
    let seed = match std::fs::read(file) {
        Ok(b) => <[u8; 32]>::try_from(b.as_slice()).map_err(|_| bad("is no key of 32 bytes".into()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut seed = [0; 32];
            getrandom::fill(&mut seed).map_err(|e| bad(e.to_string()))?;
            let new = file.with_extension("new");
            let _ = std::fs::remove_file(&new);
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&new)
                .map_err(|e| bad(e.to_string()))?;
            f.write_all(&seed).and_then(|()| f.sync_all()).map_err(|e| bad(e.to_string()))?;
            std::fs::rename(&new, file).map_err(|e| bad(e.to_string()))?;
            seed
        }
        Err(e) => return Err(bad(e.to_string())),
    };
    let key = SigningKey::from_bytes(&seed);
    let line = Public::from_key(&key).line() + "\n";
    let public = file.with_extension("key.pub");
    if std::fs::read_to_string(&public).ok().as_ref() != Some(&line) {
        std::fs::write(&public, line).map_err(|e| bad(e.to_string()))?;
    }
    Ok(key)
}

fn unreachable(e: &Failed) -> Fault {
    Fault::new("Unreachable", format!("the repository cannot be reached: {}", e.text))
        .fix("check the address, the rights and the network")
}
/// The other side said no because the branch was not as we thought.
fn late(e: &Failed) -> bool {
    let said = [
        "[rejected]",
        "non-fast-forward",
        "fetch first",
        "stale info",
        "cannot lock ref",
        "reference already exists",
    ];
    said.iter().any(|l| e.said.contains(l)) && !e.said.contains("hook declined")
}

/// A commit made by hand, because it has to be signed with our own key and without any settings.
struct Maker<'a> {
    m: &'a Mirror,
    me: &'a str,
    key: &'a SigningKey,
}
impl Maker<'_> {
    async fn object(&self, kind: &str, text: String) -> Result<String, Failed> {
        let o = self.m.run(&["hash-object", "-w", "-t", kind, "--stdin"], Some(text), LOCAL).await?;
        Ok(String::from_utf8_lossy(&o).trim().to_owned())
    }
    /// `base`: files that stay. Without it the commit holds only `files`.
    async fn commit(
        &self,
        parent: Option<&str>,
        base: Option<&str>,
        files: &BTreeMap<String, Vec<u8>>,
        message: &str,
    ) -> Result<String, Failed> {
        let mut b = [0; 8];
        getrandom::fill(&mut b).expect("the kernel has random numbers");
        let index = self.m.dir.join(format!("index-{:016x}", u64::from_ne_bytes(b)));
        let path = index.to_string_lossy().into_owned();
        let tree = self.tree(&path, base, files).await;
        let _ = std::fs::remove_file(&index);
        let tree = tree?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let who = format!("kermanich {0} <core@{0}.invalid> {1} +0000", self.me, now.as_secs());
        let parent = parent.map(|p| format!("parent {p}\n")).unwrap_or_default();
        let head = format!("tree {tree}\n{parent}author {who}\ncommitter {who}\n");
        let message: String = message.chars().filter(|c| !c.is_control()).take(200).collect();
        let body = format!("\n{message}\n");
        let signature = kermanich_sign::sign(format!("{head}{body}").as_bytes(), NAMESPACE, self.key);
        let signature = signature.trim().replace('\n', "\n ");
        self.object("commit", format!("{head}gpgsig {signature}\n{body}")).await
    }
    async fn tree(
        &self,
        index: &str,
        base: Option<&str>,
        files: &BTreeMap<String, Vec<u8>>,
    ) -> Result<String, Failed> {
        let env = [("GIT_INDEX_FILE", index)];
        let base = base.unwrap_or("--empty");
        self.m.run_with(&["read-tree", base], None, LOCAL, &env).await?;
        let mut list = String::new();
        for (name, text) in files {
            let blob = self.object("blob", String::from_utf8_lossy(text).into_owned()).await?;
            list += &format!("100644 {blob} 0\t{name}\n");
        }
        self.m.run_with(&["update-index", "--add", "--index-info"], Some(list), LOCAL, &env).await?;
        let o = self.m.run_with(&["write-tree"], None, LOCAL, &env).await?;
        Ok(String::from_utf8_lossy(&o).trim().to_owned())
    }
}
/// Who has signed a commit, and when it was made by its own account.
fn signer(raw: &str, who: &BTreeMap<String, Public>) -> (Option<String>, u64) {
    let (head, body) = raw.split_once("\n\n").unwrap_or((raw, ""));
    let (mut kept, mut signature, mut inside) = (String::new(), String::new(), false);
    let mut time = 0;
    for line in head.split('\n') {
        if let Some(first) = line.strip_prefix("gpgsig ") {
            (inside, signature) = (true, format!("{first}\n"));
        } else if let Some(more) = line.strip_prefix(' ').filter(|_| inside) {
            signature += &format!("{more}\n");
        } else {
            inside = false;
            kept += &format!("{line}\n");
            if let Some(c) = line.strip_prefix("committer ") {
                time = c.rsplit(' ').nth(1).and_then(|t| t.parse::<u64>().ok()).unwrap_or(0) * 1000;
            }
        }
    }
    let key = kermanich_sign::verify(format!("{kept}\n{body}").as_bytes(), NAMESPACE, &signature).ok();
    (key.and_then(|k| who.iter().find(|(_, p)| **p == k).map(|(n, _)| n.clone())), time)
}

/// The state repository: one branch per run and per installation, and nothing else.
pub struct GitExchange {
    m: Mirror,
    repository: String,
    me: String,
    key: SigningKey,
    who: BTreeMap<String, Public>,
    one: Mutex<()>,
}
fn ours(branch: &str) -> bool {
    let known = ["run/", "installation/", "plan/"].iter().any(|p| branch.starts_with(p));
    known && branch_name(branch)
}
impl GitExchange {
    pub fn new(
        mirrors: &Path,
        s: &Source,
        me: &str,
        key: SigningKey,
        who: BTreeMap<String, Public>,
    ) -> GitExchange {
        GitExchange {
            m: Mirror::new(mirrors, s, MAX),
            repository: s.repository.clone(),
            me: me.into(),
            key,
            who,
            one: Mutex::default(),
        }
    }
    async fn heads(&self, args: &[&str]) -> Result<BTreeMap<String, String>, Failed> {
        let text = self.m.text(args).await?;
        let mut all = BTreeMap::new();
        for l in text.lines() {
            let mut w = l.split_whitespace();
            let (Some(id), Some(name)) = (w.next(), w.next()) else { continue };
            let short = name.strip_prefix("refs/heads/").or_else(|| name.strip_prefix(HEADS));
            if let Some(b) = short.filter(|b| ours(b) && is_commit(id)) {
                all.insert(b.to_owned(), id.to_owned());
            }
        }
        Ok(all)
    }
    /// Brings the mirror to what is there, and reads it.
    async fn all(&self) -> Result<BTreeMap<String, String>, Failed> {
        self.m.prepare().await?;
        let there = self.heads(&["ls-remote", "--heads", "--", &self.repository]).await?;
        let here = self.heads(&["for-each-ref", "--format=%(objectname) %(refname)", HEADS]).await?;
        if there == here {
            return Ok(there);
        }
        let want = format!("+refs/heads/*:{HEADS}*");
        let args =
            ["fetch", "-q", "--prune", "--no-tags", "--no-write-fetch-head", "--", &self.repository, &want];
        tokio::select! {
            r = self.m.run(&args, None, PUSH) => r.map(drop)?,
            size = self.m.too_large() => {
                // The mirror is only a copy.
                let _ = std::fs::remove_dir_all(&self.m.dir);
                return Err(crate::git::failed(format!("the state repository is larger than {} MiB", size >> 20)));
            }
        }
        // What was fetched, and not what was announced before: somebody may have been faster.
        self.heads(&["for-each-ref", "--format=%(objectname) %(refname)", HEADS]).await
    }
    async fn branch(&self, branch: &str) -> Result<Option<Branch>, Failed> {
        let name = format!("{HEADS}{branch}");
        let list = self.m.text(&["for-each-ref", "--format=%(objectname)", &name]).await?;
        let Some(at) = list.lines().next().filter(|c| is_commit(c)).map(str::to_owned) else {
            return Ok(None);
        };
        let raw = self.m.run(&["cat-file", "commit", &at], None, LOCAL).await?;
        let (by, time) = signer(&String::from_utf8_lossy(&raw), &self.who);
        // Whoever may push but has no key must not choose how much we read.
        let nothing = Ok(Some(Branch { at: at.clone(), files: Files::new(), by: None, time }));
        let Some(who) = &by else { return nothing };
        let list = self.m.list_all(&at).await?;
        let list: Vec<_> = list.into_iter().filter(|e| e.mode == "100644" && e.size < 4 << 20).collect();
        let size: u64 = list.iter().map(|e| e.size).sum();
        if (list.len() > MAX_FILES || size > MAX_SIZE) && *who != self.me {
            return nothing;
        }
        let texts = self.m.read(&list.iter().collect::<Vec<_>>()).await?;
        let files = list.into_iter().map(|e| e.path).zip(texts).collect();
        Ok(Some(Branch { at, files, by, time }))
    }
    async fn write(
        &self,
        branch: &str,
        old: Option<&str>,
        files: &Files,
        message: &str,
    ) -> Result<String, Failed> {
        self.m.prepare().await?;
        let maker = Maker { m: &self.m, me: &self.me, key: &self.key };
        let at = maker.commit(old, None, files, message).await?;
        let lease = format!("--force-with-lease=refs/heads/{branch}:{}", old.unwrap_or_default());
        let to = format!("{at}:refs/heads/{branch}");
        self.m.run(&["push", "--porcelain", &lease, "--", &self.repository, &to], None, PUSH).await?;
        // Only our copy. The next look brings it anyway.
        let _ = self.m.text(&["update-ref", &format!("{HEADS}{branch}"), &at]).await;
        Ok(at)
    }
}
impl Exchange for GitExchange {
    /// As of the last `changes`.
    fn read<'a>(&'a self, branch: &'a str) -> BoxFuture<'a, Result<Option<Branch>, Fault>> {
        Box::pin(async move {
            let _one = self.one.lock().await;
            self.branch(branch).await.map_err(|e| unreachable(&e))
        })
    }
    fn write_if_unchanged<'a>(
        &'a self,
        branch: &'a str,
        old: Option<&'a str>,
        files: &'a Files,
        message: &'a str,
    ) -> BoxFuture<'a, Written> {
        Box::pin(async move {
            let _one = self.one.lock().await;
            if !ours(branch) {
                return Written::Refused;
            }
            match self.write(branch, old, files, message).await {
                Ok(at) => Written::Yes { at },
                Err(e) if late(&e) => Written::Refused,
                Err(e) => Written::Unclear(e.text),
            }
        })
    }
    fn changes<'a>(&'a self, prefix: &'a str) -> BoxFuture<'a, Result<BTreeMap<String, String>, Fault>> {
        Box::pin(async move {
            let _one = self.one.lock().await;
            let all = self.all().await.map_err(|e| unreachable(&e))?;
            Ok(all.into_iter().filter(|(k, _)| k.starts_with(prefix)).collect())
        })
    }
}

/// Where a pin may only be raised by a person who merges.
pub trait PullRequests: Send + Sync {
    /// Opens one for the branch, or finds the one that is open. Returns its address.
    fn open<'a>(
        &'a self,
        repository: &'a str,
        from: &'a str,
        to: &'a str,
        title: &'a str,
    ) -> BoxFuture<'a, Result<String, Fault>>;
}

struct Place {
    m: Mirror,
    source: Source,
    one: Mutex<()>,
}
pub struct GitPins {
    places: Vec<Place>,
    me: String,
    key: SigningKey,
    requests: Option<Arc<dyn PullRequests>>,
    reviewed: Vec<String>,
}
impl GitPins {
    pub fn new(
        mirrors: &Path,
        sources: &[Source],
        me: &str,
        key: SigningKey,
        requests: Option<Arc<dyn PullRequests>>,
    ) -> GitPins {
        let place = |s: &Source| Place {
            m: Mirror::new(mirrors, s, 2 * MAX).with_hooks(),
            source: s.clone(),
            one: Mutex::default(),
        };
        GitPins {
            places: sources.iter().map(place).collect(),
            me: me.into(),
            key,
            requests,
            reviewed: vec![],
        }
    }
    /// See `Config::reviewed`.
    pub fn reviewed(self, reviewed: Vec<String>) -> GitPins {
        GitPins { reviewed, ..self }
    }
    fn place(&self, repository: &str) -> Result<&Place, Fault> {
        self.places.iter().find(|p| p.source.repository == repository).ok_or_else(|| {
            Fault::new("NotAllowed", format!("pins in {repository} may not be raised from here"))
                .fix("name it under `commits` in /etc/kermanich/state.yaml, with the same address as in sources.yaml")
        })
    }
}
fn odd(file: &str, what: &str) -> Fault {
    Fault::new("Broken", format!("{file} {what}"))
}
impl Place {
    /// The text of one `target.yaml`, its installation, and its pin.
    async fn target(&self, at: &str, folder: &str, package: &str) -> Result<(String, Pin), Fault> {
        let file = format!("{folder}/target.yaml");
        let list = self.m.list(at, &file, false).await.map_err(|e| unreachable(&e))?;
        let Some(e) = list.iter().find(|e| e.path == file && e.mode.starts_with("100") && e.size < 1 << 20)
        else {
            return Err(odd(&file, "does not exist"));
        };
        let text = self.m.read(&[e]).await.map_err(|e| unreachable(&e))?.remove(0);
        let doc = kermanich_file::parse(&file, &text).map_err(|e| odd(&file, &e.to_string()))?;
        let installation = doc.first().and_then(|d| d.value.get("installation")).and_then(Value::as_text);
        let installation = installation.ok_or_else(|| odd(&file, "names no installation"))?.to_owned();
        let pins = packages(&file, &text).into_iter().filter(|p| p.from == package);
        let [pin] = &pins.collect::<Vec<_>>()[..] else {
            return Err(odd(&file, &format!("does not name `{package}` exactly once")));
        };
        let text = String::from_utf8(text).map_err(|_| odd(&file, "is no text"))?;
        Ok((text, Pin { installation, commit: pin.commit.clone() }))
    }
    async fn raise(&self, g: &GitPins, r: &Raise<'_>) -> Result<Raised, Fault> {
        let unclear = |e: Failed| unreachable(&e);
        for _ in 0..TRIES {
            let head = self.m.fetch().await.map_err(unclear)?;
            if !self.m.has(r.commit).await.map_err(unclear)?
                || !self.m.follows(r.commit, &head).await.map_err(unclear)?
            {
                return Ok(Raised::Never(format!("{} is not part of the branch", r.commit)));
            }
            let mut files = BTreeMap::new();
            for f in r.folders {
                let (text, pin) = self.target(&head, f, r.package).await?;
                match &pin.commit {
                    Some(c) if c == r.commit => continue,
                    Some(c)
                        if self.m.has(c).await.map_err(unclear)?
                            && self.m.follows(r.commit, c).await.map_err(unclear)? =>
                    {
                        return Ok(Raised::Never(format!("{f} has the newer version {c} already")));
                    }
                    _ => {}
                }
                let file = format!("{f}/target.yaml");
                let new = set_pin(&file, &text, r.package, r.commit);
                let new = match new {
                    Ok(Some(t)) => t,
                    Ok(None) => return Ok(Raised::Never(format!("{file} does not name the package once"))),
                    Err(e) => return Ok(Raised::Never(e.to_string())),
                };
                files.insert(file, new.into_bytes());
            }
            if files.is_empty() {
                return Ok(Raised::Yes);
            }
            let short = &r.commit[..8];
            let title = format!("{}: {} to {short} (run {})", g.me, r.package, r.run);
            let maker = Maker { m: &self.m, me: &g.me, key: &g.key };
            if r.pull_request || g.reviewed.iter().any(|x| x == r.repository) {
                let branch = format!("kermanich/{}-{}", r.run, g.me);
                return self.request(g, &maker, r, &head, &branch, files, &title).await;
            }
            let at = maker.commit(Some(&head), Some(&head), &files, &title).await.map_err(unclear)?;
            let to = format!("{at}:refs/heads/{}", self.source.branch);
            let args = ["push", "--porcelain", "--", &self.source.repository, &to];
            match self.m.run(&args, None, PUSH).await {
                Ok(_) => return Ok(Raised::Yes),
                // Somebody was faster. Their commit is read, and ours is made again on top of it.
                Err(e) if late(&e) => {}
                Err(e) if e.said.contains("hook declined") || e.said.contains("protected branch") => {
                    return Ok(Raised::Never(format!("the repository refuses our commit: {}", e.text)));
                }
                Err(e) => return Err(unclear(e)),
            }
        }
        Err(Fault::new("Busy", "the branch moves too fast"))
    }
    /// A branch for a person to merge. If it is there already, nothing is pushed.
    #[allow(clippy::too_many_arguments)]
    async fn request(
        &self,
        g: &GitPins,
        maker: &Maker<'_>,
        r: &Raise<'_>,
        head: &str,
        branch: &str,
        files: BTreeMap<String, Vec<u8>>,
        title: &str,
    ) -> Result<Raised, Fault> {
        let there =
            self.m.text(&["ls-remote", "--heads", "--", r.repository, &format!("refs/heads/{branch}")]).await;
        if there.map_err(|e| unreachable(&e))?.is_empty() {
            let at =
                maker.commit(Some(head), Some(head), &files, title).await.map_err(|e| unreachable(&e))?;
            let lease = format!("--force-with-lease=refs/heads/{branch}:");
            let to = format!("{at}:refs/heads/{branch}");
            let args = ["push", "--porcelain", &lease, "--", r.repository, &to];
            self.m.run(&args, None, PUSH).await.map_err(|e| unreachable(&e))?;
        }
        match &g.requests {
            Some(q) => Ok(Raised::Waits(q.open(r.repository, branch, &self.source.branch, title).await?)),
            None => Ok(Raised::Waits(format!("the branch {branch}"))),
        }
    }
}
impl Pins for GitPins {
    fn newest<'a>(&'a self, repository: &'a str, package: &'a str) -> BoxFuture<'a, Result<String, Fault>> {
        Box::pin(async move {
            let p = self.place(repository)?;
            let _one = p.one.lock().await;
            let bad = |e: Failed| unreachable(&e);
            let head = p.m.fetch().await.map_err(bad)?;
            let Some(tree) = p.m.tree(&head, package).await.map_err(bad)? else {
                return Err(Fault::new("NotFound", format!("there is no folder {package} on the branch")));
            };
            let at = p.m.text(&["log", "-1", "--format=%H", &head, "--", package]).await.map_err(bad)?;
            // After a merge the last commit that touched it need not be what is there now.
            let same = is_commit(&at) && p.m.tree(&at, package).await.map_err(bad)? == Some(tree);
            Ok(if same { at } else { head })
        })
    }
    fn read<'a>(
        &'a self,
        repository: &'a str,
        package: &'a str,
        folders: &'a [String],
        at: Option<&'a str>,
    ) -> BoxFuture<'a, Result<BTreeMap<String, Pin>, Fault>> {
        Box::pin(async move {
            let p = self.place(repository)?;
            let _one = p.one.lock().await;
            let known = match at {
                Some(c) => p.m.prepare().await.is_ok() && p.m.has(c).await.unwrap_or(false),
                None => false,
            };
            if !known {
                p.m.fetch().await.map_err(|e| unreachable(&e))?;
            }
            let head = match at {
                Some(c) if known || p.m.has(c).await.unwrap_or(false) => c.to_owned(),
                Some(_) => return Err(Fault::new("NotFound", "this commit is not on the branch")),
                None => p.m.newest(HEAD).await.map_err(|e| unreachable(&e))?,
            };
            let mut out = BTreeMap::new();
            for f in folders.iter().collect::<BTreeSet<_>>() {
                out.insert(f.clone(), p.target(&head, f, package).await?.1);
            }
            Ok(out)
        })
    }
    fn raise<'a>(&'a self, r: Raise<'a>) -> BoxFuture<'a, Result<Raised, Fault>> {
        Box::pin(async move {
            let p = self.place(r.repository)?;
            let _one = p.one.lock().await;
            p.raise(self, &r).await
        })
    }
}
