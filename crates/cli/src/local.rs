//! Files of the person who types: what `plan` and `apply` send, and `fmt`.
use kermanich_file::{Files, format, parse};
use kermanich_gitsync::packages;
use kermanich_proto::Fault;
use std::fs;
use std::path::{Path, PathBuf};

use crate::files::{add, at, fault, is_yaml, name, root, walk};

/// Name and content of files, as they are sent.
type Sent = Vec<(String, Vec<u8>)>;

/// The target's folder as seen from its repository, its files and those of its packages.
pub fn target(folder: &Path) -> Result<(String, Sent), Fault> {
    let full = folder.canonicalize().map_err(at(folder))?;
    if !full.join("target.yaml").is_file() {
        let (text, fix) = match full.ancestors().skip(1).find(|a| a.join("target.yaml").is_file()) {
            Some(t) => ("is only a part of a target", format!("name the whole target: {}", t.display())),
            None if full.join("targets").is_dir() => (
                "holds several targets, and this command takes one",
                format!("name one below {}/targets", folder.display()),
            ),
            None => (
                "is no target: it has no target.yaml",
                "`kermanich init <folder>` makes a repository to begin with".into(),
            ),
        };
        return Err(fault(format!("{} {text}", folder.display())).fix(fix));
    }
    // Any commit is fine as long as nothing is pinned, so files work before there is a repository.
    let root = around(&full);
    let mut out = Files::new();
    add(&root, &full, &mut out)?;
    let file = full.join("target.yaml");
    let text = fs::read(&file).map_err(at(&file))?;
    for p in packages(&file.display().to_string(), &text) {
        // The core takes a pinned package from its own copy of the repository.
        let dir = root.join(&p.from);
        if p.commit.is_none() && dir.is_dir() {
            add(&root, &dir, &mut out)?;
        }
    }
    Ok((name(&root, &full)?, out.into_iter().collect()))
}
/// The namespace that its target.yaml names.
pub fn namespace(folder: &Path) -> Option<String> {
    let text = fs::read(folder.join("target.yaml")).ok()?;
    Some(parse("target.yaml", &text).ok()?.first()?.value.get("namespace")?.as_text()?.to_owned())
}

/// An answer about the files of a target, with their names as seen from here.
pub fn seen(folder: &Path, text: &str) -> String {
    match folder.canonicalize() {
        Ok(full) => crate::files::seen_in(&around(&full), text),
        Err(_) => text.to_owned(),
    }
}
/// Where the names begin.
fn around(full: &Path) -> PathBuf {
    root(full).filter(|r| *r != full).or_else(|| full.parent()).unwrap_or(full).to_owned()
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
