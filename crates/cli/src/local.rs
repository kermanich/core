//! Files of the person who types: what `plan` and `apply` send, and `fmt`.
use kermanich_file::{Files, format};
use kermanich_gitsync::packages;
use kermanich_proto::Fault;
use std::fs;
use std::path::{Path, PathBuf};

fn fault(t: impl Into<String>) -> Fault {
    Fault::new("Files", t)
}
fn at(p: &Path) -> impl Fn(std::io::Error) -> Fault + '_ {
    move |e| fault(format!("{}: {e}", p.display()))
}
fn is_yaml(p: &Path) -> bool {
    p.extension().is_some_and(|e| e == "yaml" || e == "yml")
}
/// Every file below a folder, sorted. Links are refused, as they are in Git sync.
fn walk(p: &Path, out: &mut Vec<PathBuf>) -> Result<(), Fault> {
    let mut l = fs::read_dir(p).map_err(at(p))?.collect::<Result<Vec<_>, _>>().map_err(at(p))?;
    l.sort_by_key(|e| e.file_name());
    for e in l {
        let (p, t) = (e.path(), e.file_type().map_err(at(p))?);
        if t.is_symlink() {
            return Err(fault(format!("{}: symbolic links are not allowed", p.display())));
        }
        if t.is_dir() {
            if e.file_name() != ".git" {
                walk(&p, out)?;
            }
        } else {
            out.push(p);
        }
    }
    Ok(())
}

/// Name and content of files, as they are sent.
type Sent = Vec<(String, Vec<u8>)>;

/// The target's folder as seen from its repository, its files and those of its packages.
pub fn target(folder: &Path) -> Result<(String, Sent), Fault> {
    let full = folder.canonicalize().map_err(at(folder))?;
    let by_git = full.ancestors().skip(1).find(|a| a.join(".git").exists());
    let by_name =
        || full.ancestors().find(|a| a.file_name().is_some_and(|n| n == "targets")).and_then(Path::parent);
    let root = by_git.or_else(by_name).ok_or_else(|| {
        fault(format!("{} is not inside a Git repository", full.display()))
            .fix("use a folder such as targets/dev")
    })?;
    let name = |p: &Path| {
        let n = p.strip_prefix(root).ok().and_then(Path::to_str);
        n.map(str::to_owned).ok_or_else(|| fault(format!("{}: the name is not valid text", p.display())))
    };
    let mut out = Files::new();
    let mut add = |dir: &Path| {
        let mut l = vec![];
        walk(dir, &mut l)?;
        for p in l {
            // Other files are named and not sent, as Git sync does it.
            let content = if is_yaml(&p) { fs::read(&p).map_err(at(&p))? } else { vec![] };
            out.insert(name(&p)?, content);
        }
        Ok::<_, Fault>(())
    };
    add(&full)?;
    let file = full.join("target.yaml");
    let text = fs::read(&file).map_err(at(&file))?;
    for p in packages(&file.display().to_string(), &text) {
        // The core takes a pinned package from its own copy of the repository.
        let dir = root.join(&p.from);
        if p.commit.is_none() && dir.is_dir() {
            add(&dir)?;
        }
    }
    Ok((name(&full)?, out.into_iter().collect()))
}

/// Brings files into the canonical form. Returns the names of those that differ.
pub fn fmt(folder: &Path, only_check: bool) -> Result<Vec<String>, Fault> {
    let mut l = vec![];
    if folder.is_file() {
        l.push(folder.to_owned())
    } else {
        walk(folder, &mut l)?
    }
    let mut new = vec![];
    for p in l.into_iter().filter(|p| is_yaml(p)) {
        let old = fs::read(&p).map_err(at(&p))?;
        let find = |k: &str| kermanich_types::get(k).cloned();
        let text = format(&p.display().to_string(), &old, &find).map_err(|e| fault(e.to_string()))?;
        if text.as_bytes() != old {
            new.push((p, text));
        }
    }
    // Only when every file could be read.
    for (p, text) in new.iter().filter(|_| !only_check) {
        let tmp = p.with_extension("yaml.new");
        fs::write(&tmp, text).and_then(|()| fs::rename(&tmp, p)).map_err(at(p))?;
    }
    Ok(new.into_iter().map(|(p, _)| p.display().to_string()).collect())
}
