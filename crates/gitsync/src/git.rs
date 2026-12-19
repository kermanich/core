//! Careful calls of the `git` program on one bare mirror.
use crate::trust::{Protocol, Source};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const FETCH: Duration = Duration::from_secs(120);
const LOCAL: Duration = Duration::from_secs(60);
pub const HEAD: &str = "refs/kermanich/head";

#[derive(Debug)]
pub struct Failed {
    pub code: Option<i32>,
    pub text: String,
}
fn failed(text: impl Into<String>) -> Failed {
    Failed { code: None, text: text.into() }
}

pub struct Mirror {
    pub dir: PathBuf,
    config: PathBuf,
    source: Source,
    max_bytes: u64,
}

/// One entry of a tree: kind of file, object, size, path.
#[derive(Debug, PartialEq)]
pub struct Entry {
    pub mode: String,
    pub object: String,
    pub size: u64,
    pub path: String,
}

pub fn is_commit(c: &str) -> bool {
    c.len() == 40 && c.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Mirror {
    pub fn new(root: &Path, source: &Source, max_bytes: u64) -> Mirror {
        let h = Sha256::digest(source.repository.as_bytes());
        let name: String = h[..12].iter().map(|b| format!("{b:02x}")).collect();
        let (dir, config) = (root.join(format!("{name}.git")), root.join(format!("{name}.config")));
        Mirror { dir, config, source: source.clone(), max_bytes }
    }

    /// Nothing from the environment, the user or the system has a say. Settings are in a file of
    /// ours, because git does not pass `-c` on to the program that serves a local repository.
    fn command(&self) -> Command {
        let mut c = Command::new("git");
        c.env_clear().current_dir("/").kill_on_drop(true).stdin(Stdio::null());
        for k in ["PATH", "https_proxy", "HTTPS_PROXY", "no_proxy", "NO_PROXY", "SSL_CERT_FILE"] {
            if let Some(v) = std::env::var_os(k) {
                c.env(k, v);
            }
        }
        let known = self.source.key.as_ref().map(|k| Path::new(k).with_file_name("known_hosts"));
        let mut ssh =
            "ssh -F /dev/null -o BatchMode=yes -o StrictHostKeyChecking=yes -o ConnectTimeout=20".to_owned();
        if let (Some(k), Some(h)) = (&self.source.key, known) {
            ssh += &format!(" -i {k} -o IdentitiesOnly=yes -o UserKnownHostsFile={}", h.display());
        }
        c.envs([
            ("HOME", "/nonexistent"),
            ("LC_ALL", "C"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_ASKPASS", "false"),
            ("SSH_ASKPASS", "false"),
            ("GIT_NO_REPLACE_OBJECTS", "1"),
            ("GIT_LITERAL_PATHSPECS", "1"),
            ("GIT_ALLOW_PROTOCOL", self.source.protocol.name()),
            ("GIT_SSH_COMMAND", &ssh),
        ]);
        c.env("GIT_CONFIG_GLOBAL", &self.config).arg("--git-dir").arg(&self.dir);
        c
    }
    fn config(&self) -> String {
        let mut t = String::from(
            "[core]\n\thooksPath = /dev/null\n\tfsmonitor = false\n[http]\n\tfollowRedirects = false\n\tlowSpeedLimit = 1000\n\tlowSpeedTime = 30\n\
             [submodule]\n\trecurse = false\n[fetch]\n\trecurseSubmodules = false\n[gc]\n\tautoDetach = false\n[credential]\n\thelper =\n",
        );
        if let Some(f) = &self.source.credentials {
            t += &format!("\thelper = store --file={f}\n");
        }
        // The administrator named this path, so its owner may be somebody else.
        if let (Protocol::File, Some(p)) =
            (self.source.protocol, self.source.repository.strip_prefix("file://"))
        {
            t += &format!("[safe]\n\tdirectory = {p}\n\tdirectory = {p}/.git\n");
        }
        t
    }

    async fn run(&self, args: &[&str], input: Option<String>, limit: Duration) -> Result<Vec<u8>, Failed> {
        let mut c = self.command();
        c.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
        if input.is_some() {
            c.stdin(Stdio::piped());
        }
        let mut child = c.spawn().map_err(|e| failed(format!("cannot start git: {e}")))?;
        let stdin = child.stdin.take();
        let feed = async move {
            if let (Some(mut s), Some(i)) = (stdin, input) {
                let _ = s.write_all(i.as_bytes()).await;
            }
        };
        let (_, out) = tokio::time::timeout(limit, async { tokio::join!(feed, child.wait_with_output()) })
            .await
            .map_err(|_| failed(format!("git did not finish within {} s", limit.as_secs())))?;
        let out = out.map_err(|e| failed(e.to_string()))?;
        match out.status.success() {
            true => Ok(out.stdout),
            false => Err(Failed { code: out.status.code(), text: first_error(&out.stderr) }),
        }
    }
    async fn text(&self, args: &[&str]) -> Result<String, Failed> {
        let o = self.run(args, None, LOCAL).await?;
        String::from_utf8(o).map(|s| s.trim().to_owned()).map_err(|_| failed("git printed something odd"))
    }

    /// Brings the mirror up to date and returns the newest commit of the branch.
    pub async fn fetch(&self) -> Result<String, Failed> {
        let io = |e: std::io::Error| failed(format!("cannot use {}: {e}", self.dir.display()));
        std::fs::create_dir_all(self.dir.parent().unwrap_or(Path::new("/"))).map_err(io)?;
        std::fs::write(&self.config, self.config()).map_err(io)?;
        if !self.dir.join("HEAD").exists() {
            self.run(&["init", "-q", "--bare", "--template="], None, LOCAL).await?;
        }
        let want = format!("+refs/heads/{}:{HEAD}", self.source.branch);
        let args = [
            "fetch",
            "-q",
            "--no-tags",
            "--no-recurse-submodules",
            "--no-write-fetch-head",
            "--",
            &self.source.repository,
            &want,
        ];
        let fetched = tokio::select! {
            r = self.run(&args, None, FETCH) => r.map(|_| ()),
            size = self.too_large() => Err(failed(format!("the repository is larger than {} MiB", size >> 20))),
        };
        if let Err(e) = fetched {
            // Left over from a killed fetch, or damaged. The mirror is only a copy.
            let ours = [".lock", "corrupt", "bad object", "not a git repository", "larger than"];
            if ours.iter().any(|w| e.text.contains(w)) && self.dir.ends_with(self.dir.file_name().unwrap()) {
                let _ = std::fs::remove_dir_all(&self.dir);
            }
            if e.text.contains("couldn't find remote ref") {
                return Err(failed(format!("it has no branch `{}`", self.source.branch)));
            }
            return Err(e);
        }
        let c = self.text(&["rev-parse", "--verify", "-q", &format!("{HEAD}^{{commit}}")]).await?;
        if is_commit(&c) { Ok(c) } else { Err(failed("only repositories with SHA-1 commits work for now")) }
    }
    /// Returns only when the mirror has grown too large.
    async fn too_large(&self) -> u64 {
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let files = std::fs::read_dir(self.dir.join("objects/pack")).into_iter().flatten().flatten();
            let size: u64 = files.filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum();
            if size > self.max_bytes {
                return self.max_bytes;
            }
        }
    }

    pub async fn has(&self, commit: &str) -> Result<bool, Failed> {
        if !is_commit(commit) {
            return Ok(false);
        }
        // Prints "<object> missing" instead of failing, so a failure stays a failure.
        let o = self.run(&["cat-file", "--batch-check"], Some(format!("{commit}\n")), LOCAL).await?;
        let o = String::from_utf8_lossy(&o);
        match o.split_whitespace().nth(1) {
            Some("commit") => Ok(true),
            Some("missing" | "tree" | "blob" | "tag") => Ok(false),
            _ => Err(failed("git cat-file gave no answer")),
        }
    }
    pub async fn follows(&self, old: &str, new: &str) -> Result<bool, Failed> {
        match self.run(&["merge-base", "--is-ancestor", old, new], None, LOCAL).await {
            Ok(_) => Ok(true),
            Err(e) if e.code == Some(1) => Ok(false),
            Err(e) => Err(e),
        }
    }
    /// Hash of a folder's content, or `None` when the commit has no such folder.
    pub async fn tree(&self, commit: &str, path: &str) -> Result<Option<String>, Failed> {
        let list = self.list(commit, path, false).await?;
        Ok(list.into_iter().find(|e| e.path == path && e.mode == "040000").map(|e| e.object))
    }
    /// The path itself, or with `inside` every file below it.
    pub async fn list(&self, commit: &str, path: &str, inside: bool) -> Result<Vec<Entry>, Failed> {
        let below = format!("{path}/");
        let mut args = vec!["ls-tree", "-z", "-l", "--full-tree"];
        if inside {
            args.push("-r");
        }
        args.extend([commit, "--", if inside { below.as_str() } else { path }]);
        let out = self.run(&args, None, LOCAL).await?;
        entries(&out).ok_or_else(|| failed("a file name in this commit is not valid text"))
    }
    /// Contents of blobs, in the order of `objects`.
    pub async fn read(&self, objects: &[&Entry]) -> Result<Vec<Vec<u8>>, Failed> {
        if objects.is_empty() {
            return Ok(vec![]);
        }
        let ids: String = objects.iter().map(|e| format!("{}\n", e.object)).collect();
        let out = self.run(&["cat-file", "--batch"], Some(ids), LOCAL).await?;
        let mut rest = &out[..];
        let mut one = |e: &&Entry| {
            let end = rest.iter().position(|b| *b == b'\n')?;
            let head = std::str::from_utf8(&rest[..end]).ok()?;
            let size = head.strip_prefix(&e.object)?.strip_prefix(" blob ")?.parse::<usize>().ok()?;
            let body = rest.get(end + 1..end + 1 + size)?.to_vec();
            rest = rest.get(end + 2 + size..)?;
            Some(body)
        };
        objects.iter().map(&mut one).collect::<Option<_>>().ok_or_else(|| failed("git cat-file broke off"))
    }
}

/// `<mode> <type> <object> <size>\t<path>\0`
fn entries(out: &[u8]) -> Option<Vec<Entry>> {
    let lines = out.split(|b| *b == 0).filter(|l| !l.is_empty());
    lines
        .map(|l| {
            let (head, path) = std::str::from_utf8(l).ok()?.split_once('\t')?;
            let w: Vec<&str> = head.split_whitespace().collect();
            let [mode, _, object, size] = w[..] else { return None };
            let size = size.parse().unwrap_or(0);
            Some(Entry { mode: mode.into(), object: object.into(), size, path: path.into() })
        })
        .collect()
}

/// The first useful line of what git said. The other side can write into it, so it is cleaned.
fn first_error(b: &[u8]) -> String {
    let t = String::from_utf8_lossy(b);
    let mut lines = t.lines().filter(|l| !l.starts_with("remote:") && !l.trim().is_empty());
    let first =
        t.lines().find(|l| l.starts_with("fatal:") || l.starts_with("error:")).or_else(|| lines.next());
    let clean: String = first.unwrap_or("git failed").chars().filter(|c| !c.is_control()).take(300).collect();
    clean.trim_start_matches("fatal: ").trim_start_matches("error: ").to_owned()
}
