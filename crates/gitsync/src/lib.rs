//! Reads targets from Git through a bare mirror of our own. Never writes to the store: it reports
//! what it found, and the core decides.
//!
//! The rule behind every line: *not found out* is never reported as *gone*.
pub mod git;
pub mod state;
pub mod trust;

use git::{Entry, Failed, HEAD, Mirror, PROPOSED, SEEN, is_commit};
use kermanich_control::sources::{Applied, Found, Look, Sources, Wanted};
use kermanich_file::{FileError, Files, Read, parse};
use kermanich_model::Value;
use kermanich_proto::{
    BoxFuture, Fault,
    client::{Commit, Source as Shown, SourceTarget},
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use tokio::sync::Mutex;
use trust::{Source, branch_name, read_sources};

/// Most files that one target may read.
const MAX_FILES: usize = 10_000;

pub struct GitSources {
    /// `/etc/kermanich/sources.yaml`, read again for every look.
    list: PathBuf,
    /// Where the mirrors are.
    mirrors: PathBuf,
    max_repository: u64,
    one_at_a_time: Mutex<()>,
}

impl GitSources {
    pub fn new(list: impl Into<PathBuf>, mirrors: impl Into<PathBuf>) -> GitSources {
        let one_at_a_time = Mutex::new(());
        GitSources { list: list.into(), mirrors: mirrors.into(), max_repository: 2 << 30, one_at_a_time }
    }
    pub fn max_repository(mut self, bytes: u64) -> GitSources {
        self.max_repository = bytes;
        self
    }

    async fn all(&self, applied: &[Applied]) -> Vec<Look> {
        let _guard = self.one_at_a_time.lock().await;
        let name = self.list.display().to_string();
        let lost = |a: &Applied, why: &str| Look {
            repository: a.repository.clone(),
            folder: a.folder.clone(),
            seen: String::new(),
            found: Found::Unreachable(why.into()),
        };
        let sources = std::fs::read(&self.list)
            .map_err(|e| format!("cannot read {name}: {e}"))
            .and_then(|t| read_sources(&name, &t));
        let sources = match sources {
            Ok(s) => s,
            Err(e) => return applied.iter().map(|a| lost(a, &e)).collect(),
        };
        let trusted = |a: &Applied| {
            sources
                .iter()
                .any(|s| s.repository == a.repository && s.folders.iter().any(|f| inside(&a.folder, f)))
        };
        let (mine, other): (Vec<_>, Vec<_>) = applied.iter().partition(|a| trusted(a));
        let mut out: Vec<Look> = other
            .into_iter()
            .map(|a| {
                lost(a, &format!("{name} no longer names this repository and folder. Nothing was deleted"))
            })
            .collect();
        let mut tasks = tokio::task::JoinSet::new();
        for s in sources {
            let m = Mirror::new(&self.mirrors, &s, self.max_repository);
            let known: Vec<Applied> =
                mine.iter().filter(|a| a.repository == s.repository).map(|a| (*a).clone()).collect();
            tasks.spawn(async move { repository(&m, &s, &known).await });
        }
        while let Some(r) = tasks.join_next().await {
            out.extend(r.into_iter().flatten());
        }
        out.sort_by(|a, b| (&a.repository, &a.folder).cmp(&(&b.repository, &b.folder)));
        out
    }
}
impl Sources for GitSources {
    fn look<'a>(&'a self, applied: &'a [Applied]) -> BoxFuture<'a, Vec<Look>> {
        Box::pin(self.all(applied))
    }
    fn source<'a>(&'a self, w: &'a Wanted) -> BoxFuture<'a, Result<Shown, Fault>> {
        Box::pin(self.show(w))
    }
    fn proposed<'a>(
        &'a self,
        repository: &'a str,
        branch: &'a str,
        commit: &'a str,
    ) -> BoxFuture<'a, Result<Vec<Look>, Fault>> {
        Box::pin(self.after_merge(repository, branch, commit))
    }
    fn contains<'a>(
        &'a self,
        repository: &'a str,
        old: &'a str,
        new: &'a str,
    ) -> BoxFuture<'a, Result<bool, Fault>> {
        Box::pin(async move {
            let (_, m) = self.named(repository)?;
            let both = m.has(old).await.map_err(unreadable)? && m.has(new).await.map_err(unreadable)?;
            Ok(both && (old == new || m.follows(old, new).await.map_err(unreadable)?))
        })
    }
    fn commits<'a>(&'a self, w: &'a Wanted, limit: usize) -> BoxFuture<'a, Result<Vec<Commit>, Fault>> {
        Box::pin(async move {
            let (_, m) = self.trusted(w)?;
            let head = m.newest(HEAD).await.map_err(unreadable)?;
            let file = format!("{}/target.yaml", w.folder);
            let here = m.list(&head, &w.folder, true).await.map_err(unreadable)?;
            let mut paths = vec![w.folder.clone()];
            if let Some(e) = here.iter().find(|e| e.path == file && is_file(e)) {
                let text = m.read(&[e]).await.map_err(unreadable)?.remove(0);
                paths.extend(packages(&file, &text).into_iter().map(|p| p.from));
            }
            m.log(&head, &paths, limit).await.map_err(unreadable)
        })
    }
}
fn unreadable(e: Failed) -> Fault {
    Fault::new("Unreachable", format!("the repository cannot be read: {}", e.text))
        .fix("check the address and the network")
}

impl GitSources {
    fn named(&self, repository: &str) -> Result<(Source, Mirror), Fault> {
        let name = self.list.display().to_string();
        let bad = |e: String| Fault::new("Unreadable", e);
        let text = std::fs::read(&self.list).map_err(|e| bad(format!("cannot read {name}: {e}")))?;
        let all = read_sources(&name, &text).map_err(bad)?;
        let s = all.into_iter().find(|s| s.repository == repository);
        let s = s.ok_or_else(|| Fault::new("NotTrusted", format!("{name} does not name {repository}")))?;
        let m = Mirror::new(&self.mirrors, &s, self.max_repository);
        Ok((s, m))
    }
    async fn after_merge(&self, repository: &str, branch: &str, commit: &str) -> Result<Vec<Look>, Fault> {
        let (s, m) = self.named(repository)?;
        if !branch_name(branch) {
            return Err(Fault::new("BadBranch", "this is not the name of a branch"));
        }
        let _guard = self.one_at_a_time.lock().await;
        let main = m.fetch().await.map_err(unreadable)?;
        if m.fetch_branch(branch, PROPOSED).await.map_err(unreadable)? != commit {
            return Err(Fault::new("Moved", "the branch is at another commit by now"));
        }
        let Some(new) = m.merged(&main, commit).await.map_err(unreadable)? else {
            let text = format!("it cannot be merged into `{}` as it is now", s.branch);
            return Err(Fault::new("Conflict", text).fix("bring the branch up to date"));
        };
        // As if everything that is in the branch now had been applied.
        let mut applied = vec![];
        for f in folders(&m, &s, &main).await.map_err(unreadable)? {
            let repository = s.repository.clone();
            applied.push(Applied { repository, folder: f, commit: main.clone(), accept: None, again: false });
        }
        let looks = looks(&m, &s, &new, &applied).await.map_err(unreadable)?;
        Ok(looks.into_iter().filter(|l| !matches!(l.found, Found::Unchanged)).collect())
    }
}

/// For people who look at files and want to change them. Reads the mirror only.
impl GitSources {
    fn trusted(&self, w: &Wanted) -> Result<(Source, Mirror), Fault> {
        let name = self.list.display().to_string();
        let bad = |e: String| Fault::new("Unreadable", e);
        let text = std::fs::read(&self.list).map_err(|e| bad(format!("cannot read {name}: {e}")))?;
        let s = read_sources(&name, &text)
            .map_err(bad)?
            .into_iter()
            .find(|s| s.repository == w.repository && s.folders.iter().any(|f| inside(&w.folder, f)));
        let s = s.ok_or_else(|| Fault::new("NotTrusted", format!("{name} does not name this folder")))?;
        if w.folder.split('/').any(|p| p.is_empty() || p == "." || p == "..") {
            return Err(Fault::new("NotTrusted", "this is not the path of a folder"));
        }
        let m = Mirror::new(&self.mirrors, &s, self.max_repository);
        Ok((s, m))
    }
    async fn show(&self, w: &Wanted) -> Result<Shown, Fault> {
        let (s, m) = self.trusted(w)?;
        let other = w.branch.as_ref().filter(|b| **b != s.branch);
        if let Some(b) = other
            && !branch_name(b)
        {
            return Err(Fault::new("BadBranch", "this is not the name of a branch"));
        }
        let head = match other {
            Some(b) => {
                let _guard = self.one_at_a_time.lock().await;
                m.fetch_branch(b, SEEN).await
            }
            None if w.fresh => {
                let _guard = self.one_at_a_time.lock().await;
                m.fetch().await
            }
            None => m.newest(HEAD).await,
        };
        let head = head.map_err(unreadable)?;
        let mut all = vec![];
        for f in &s.folders {
            let l = m.list(&head, f, true).await.map_err(unreadable)?;
            all.extend(l.into_iter().filter(|e| e.path.ends_with("/target.yaml") && is_file(e)));
        }
        all.retain(|e| e.size <= kermanich_file::load::MAX_TARGET as u64 / 10);
        all.truncate(1000);
        let texts = m.read(&all.iter().collect::<Vec<_>>()).await.map_err(unreadable)?;
        let one = |(e, text): (&Entry, Vec<u8>)| {
            let doc = parse(&e.path, &text).ok().and_then(|d| d.into_iter().next());
            let of = |k: &str| {
                let v = doc.as_ref().and_then(|d| d.value.get(k)).and_then(Value::as_text);
                v.unwrap_or_default().to_owned()
            };
            SourceTarget {
                folder: e.path.trim_end_matches("/target.yaml").into(),
                installation: of("installation"),
                namespace: of("namespace"),
                packages: packages(&e.path, &text).into_iter().map(|p| (p.from, p.commit)).collect(),
            }
        };
        let targets: Vec<SourceTarget> = all.iter().zip(texts).map(one).collect();
        let mut r = Reader { m: &m, errors: vec![], count: 0, size: 0 };
        let mut files = r.files(m.list(&head, &w.folder, true).await.map_err(unreadable)?).await;
        for (from, commit) in targets.iter().filter(|t| t.folder == w.folder).flat_map(|t| &t.packages) {
            // A pinned package has other content than the same folder at the head.
            if commit.is_none()
                && let Ok(files) = &mut files
            {
                let l = m.list(&head, from, true).await.map_err(unreadable)?;
                files.extend(r.files(l).await.map_err(unreadable)?);
            }
        }
        let files = files.map_err(unreadable)?;
        if let Some(e) = r.errors.first() {
            return Err(Fault::new("Broken", e.to_string()));
        }
        Ok(Shown {
            repository: s.repository.clone(),
            folder: w.folder.clone(),
            branch: w.branch.clone().unwrap_or(s.branch),
            commit: head,
            files: files.into_iter().collect(),
            targets,
        })
    }
}

/// True for the folder itself and everything below it.
fn inside(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder).is_some_and(|r| r.is_empty() || r.starts_with('/'))
}

async fn repository(m: &Mirror, s: &Source, applied: &[Applied]) -> Vec<Look> {
    let all = async {
        let head = m.fetch().await?;
        looks(m, s, &head, applied).await
    };
    match all.await {
        Ok(x) => x,
        Err(e) => {
            let gone = |f: &str| Look {
                repository: s.repository.clone(),
                folder: f.into(),
                seen: String::new(),
                found: Found::Unreachable(e.text.clone()),
            };
            // Without any target an empty folder name carries the bad news.
            match applied {
                [] => vec![gone("")],
                _ => applied.iter().map(|a| gone(&a.folder)).collect(),
            }
        }
    }
}
/// Folders with a `target.yaml`.
async fn folders(m: &Mirror, s: &Source, head: &str) -> Result<BTreeSet<String>, Failed> {
    let mut folders = BTreeSet::new();
    for f in &s.folders {
        for e in m.list(head, f, true).await? {
            if let Some(dir) = e.path.strip_suffix("/target.yaml") {
                folders.insert(dir.to_owned());
            }
        }
    }
    Ok(folders)
}
async fn looks(m: &Mirror, s: &Source, head: &str, applied: &[Applied]) -> Result<Vec<Look>, Failed> {
    let mut folders = folders(m, s, head).await?;
    // A `target.yaml` inside another target is a mistake that the outer target reports.
    let outer = folders.clone();
    folders.retain(|f| !outer.iter().any(|o| o != f && inside(f, o)));
    folders.extend(applied.iter().map(|a| a.folder.clone()));
    let mut out = Vec::new();
    for f in &folders {
        let a = applied.iter().find(|a| a.folder == *f);
        let found = target(m, head, f, a).await;
        out.push(Look {
            repository: s.repository.clone(),
            folder: f.clone(),
            seen: head.into(),
            found: found.unwrap_or_else(|e| Found::Unreachable(e.text)),
        });
    }
    Ok(out)
}

async fn target(m: &Mirror, head: &str, folder: &str, applied: Option<&Applied>) -> Result<Found, Failed> {
    let mut before = None;
    if let Some(a) = applied {
        // The fetch was complete, so a commit that is not here does not belong to this history.
        if a.commit == head || (m.has(&a.commit).await? && m.follows(&a.commit, head).await?) {
            before = Some(a.commit.as_str());
        } else {
            let accepted = match &a.accept {
                Some(c) => c == head || (m.has(c).await? && m.follows(c, head).await?),
                None => false,
            };
            if !accepted {
                return Ok(Found::HistoryChanged);
            }
        }
    }
    let Some(tree) = m.tree(head, folder).await? else {
        // Also when the place is a file now: the folder is not there.
        return Ok(Found::Removed);
    };
    let file = format!("{folder}/target.yaml");
    let here = m.list(head, folder, true).await?;
    let packages = match here.iter().find(|e| e.path == file && is_file(e)) {
        Some(e) => packages(&file, &m.read(&[e]).await?[0]),
        None => vec![],
    };
    if let Some(old) = before
        && !applied.is_some_and(|a| a.again)
        && m.tree(old, folder).await? == Some(tree)
    {
        let mut same = true;
        for p in packages.iter().filter(|p| p.commit.is_none()) {
            same &= old == head || m.tree(old, &p.from).await? == m.tree(head, &p.from).await?;
        }
        if same {
            return Ok(Found::Unchanged);
        }
    }

    let mut r = Reader { m, errors: vec![], count: 0, size: 0 };
    let mut sets: BTreeMap<Option<String>, Files> = BTreeMap::new();
    sets.insert(None, r.files(here).await?);
    for p in &packages {
        let at = p.commit.as_deref().unwrap_or(head);
        if at != head && !(m.has(at).await? && m.follows(at, head).await?) {
            let what = format!("the commit {at} is not part of this branch");
            r.errors.push(FileError { file: file.clone(), line: p.line, what });
            continue;
        }
        let list = m.list(at, &p.from, true).await?;
        let files = r.files(list).await?;
        sets.entry(p.commit.clone()).or_default().extend(files);
    }
    if !r.errors.is_empty() {
        r.errors.sort();
        r.errors.dedup();
        return Ok(Found::Broken(r.errors));
    }
    let mut give = |c: Option<&str>| {
        sets.get(&c.map(str::to_owned))
            .cloned()
            .ok_or_else(|| "the commit of this package was not read".to_owned())
    };
    Ok(match kermanich_file::load(folder, &mut give) {
        Read::Complete(l) => Found::Loaded(Box::new(l)),
        Read::Broken(e) => Found::Broken(e),
        Read::Unreadable(e) => Found::Unreachable(e),
    })
}

pub struct Package {
    pub from: String,
    pub commit: Option<String>,
    pub line: u32,
}
/// Where a target takes packages from. Mistakes are skipped here: the loader names them.
pub fn packages(file: &str, text: &[u8]) -> Vec<Package> {
    let Ok(docs) = parse(file, text) else { return vec![] };
    let Some(doc) = docs.first() else { return vec![] };
    let list = doc.value.get("packages").and_then(Value::as_list).unwrap_or(&[]);
    let one = |(i, p): (usize, &Value)| {
        let from = p.get("from")?.as_text()?.trim_matches('/').to_owned();
        let commit = match p.get("commit") {
            None => None,
            Some(c) => Some(c.as_text().filter(|c| is_commit(c))?.to_owned()),
        };
        let line = doc.line_of(&["packages".into(), i.to_string()]);
        let ok = !from.is_empty() && !from.split('/').any(|x| x.is_empty() || x == "." || x == "..");
        ok.then_some(Package { from, commit, line })
    };
    list.iter().enumerate().filter_map(one).collect()
}

fn is_file(e: &Entry) -> bool {
    e.mode == "100644" || e.mode == "100755"
}
struct Reader<'a> {
    m: &'a Mirror,
    errors: Vec<FileError>,
    count: usize,
    size: u64,
}
impl Reader<'_> {
    /// Contents of the YAML files. Other files are named, so that the loader sees them, but not read.
    async fn files(&mut self, list: Vec<Entry>) -> Result<Files, Failed> {
        let mut bad = |e: &Entry, what: &str| {
            self.errors.push(FileError { file: e.path.clone(), line: 0, what: what.into() });
        };
        let (mut out, mut wanted) = (Files::new(), Vec::new());
        for e in &list {
            let yaml = e.path.ends_with(".yaml") || e.path.ends_with(".yml");
            match e.mode.as_str() {
                "120000" => bad(e, "symbolic links are not allowed"),
                "160000" => bad(e, "submodules are not allowed"),
                _ if !is_file(e) => bad(e, "this is no ordinary file"),
                _ if yaml && e.size > kermanich_file::load::MAX_TARGET as u64 => {
                    bad(e, "the file is larger than 10 MiB")
                }
                _ if yaml => wanted.push(e),
                _ => _ = out.insert(e.path.clone(), vec![]),
            }
        }
        self.count += list.len();
        self.size += wanted.iter().map(|e| e.size).sum::<u64>();
        if let Some(e) = list.first()
            && (self.count > MAX_FILES || self.size > 2 * kermanich_file::load::MAX_TARGET as u64)
        {
            bad(e, "this target has too many or too large files");
            return Ok(out);
        }
        let texts = self.m.read(&wanted).await?;
        out.extend(wanted.iter().map(|e| e.path.clone()).zip(texts));
        Ok(out)
    }
}
