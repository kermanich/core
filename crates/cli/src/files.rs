//! Finds the repository, targets and packages behind a folder that somebody types.
use kermanich_file::Files;
use kermanich_proto::Fault;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub fn fault(t: impl Into<String>) -> Fault {
    Fault::new("Files", t)
}
pub fn at(p: &Path) -> impl Fn(std::io::Error) -> Fault + '_ {
    move |e| fault(format!("{}: {e}", p.display()))
}
pub fn is_yaml(p: &Path) -> bool {
    p.extension().is_some_and(|e| e == "yaml" || e == "yml")
}
/// Every file below a folder, sorted. Links are refused, as they are in Git sync.
pub fn walk(p: &Path, out: &mut Vec<PathBuf>) -> Result<(), Fault> {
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
/// YAML files of a whole repository. What is no target of ours may hold links, and folders that nobody may read.
pub fn search(p: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    search_in(p, &mut out);
    out
}
fn search_in(p: &Path, out: &mut Vec<PathBuf>) {
    let mut l: Vec<_> = fs::read_dir(p).into_iter().flatten().flatten().collect();
    l.sort_by_key(|e| e.file_name());
    for e in l {
        let hidden = e.file_name().to_string_lossy().starts_with('.');
        match e.file_type() {
            Ok(t) if t.is_dir() && !hidden && e.file_name() != "node_modules" => search_in(&e.path(), out),
            Ok(t) if t.is_file() && is_yaml(&e.path()) => out.push(e.path()),
            _ => {}
        }
    }
}
/// The folder that all names in files begin at. `None`: neither Git nor a folder `targets` says it.
pub fn root(full: &Path) -> Option<&Path> {
    let by_git = full.ancestors().find(|a| a.join(".git").exists());
    by_git.or_else(|| full.ancestors().find(|a| a.file_name().is_some_and(|n| n == "targets"))?.parent())
}
/// Name of a file as Git shows it.
pub fn name(root: &Path, p: &Path) -> Result<String, Fault> {
    let n = p.strip_prefix(root).ok().and_then(Path::to_str);
    n.map(str::to_owned).ok_or_else(|| fault(format!("{}: the name is not valid text", p.display())))
}
/// A file or folder of a repository as it is called from where the person stands, so that it can be copied.
pub fn seen(root: &Path, name: &str) -> String {
    let here = std::env::current_dir().and_then(|d| d.canonicalize());
    here.map_or_else(|_| name.to_owned(), |h| relative(&h, &root.join(name)))
}
fn relative(here: &Path, full: &Path) -> String {
    let same = here.components().zip(full.components()).take_while(|(a, b)| a == b).count();
    let up = here.components().count() - same;
    // Nobody counts more dots than that.
    if up > 3 || same < 2 && up > 0 {
        return full.display().to_string();
    }
    let rest = full.components().skip(same).map(|c| c.as_os_str().to_owned());
    let all: PathBuf = std::iter::repeat_n("..".into(), up).chain(rest).collect();
    if all.as_os_str().is_empty() { ".".into() } else { all.display().to_string() }
}
/// The same for every `file.yaml:3` of a text that names files as Git does.
pub fn seen_in(root: &Path, text: &str) -> String {
    let (mut out, mut rest) = (String::new(), text);
    let next = |t: &str| {
        let ends = [".yaml:", ".yml:"].iter().filter_map(|e| t.find(e).map(|n| n + e.len()));
        ends.min()
    };
    while let Some(end) = next(rest) {
        let (head, tail) = rest.split_at(end);
        let path = &head[..end - 1];
        let start = path.rfind(|c: char| c.is_whitespace() || "`'\"(,".contains(c));
        let start = start.map_or(0, |n| n + path[n..].chars().next().map_or(1, char::len_utf8));
        let name = &path[start..];
        out += &path[..start];
        match tail.starts_with(|c: char| c.is_ascii_digit()) && root.join(name).is_file() {
            true => out += &seen(root, name),
            false => out += name,
        }
        out.push(':');
        rest = tail;
    }
    out + rest
}
/// Adds a folder with its content. Other files than YAML are named and not read, as Git sync does it.
pub fn add(root: &Path, dir: &Path, out: &mut Files) -> Result<(), Fault> {
    let mut l = vec![];
    walk(dir, &mut l)?;
    for p in l {
        let content = if is_yaml(&p) { fs::read(&p).map_err(at(&p))? } else { vec![] };
        out.insert(name(root, &p)?, content);
    }
    Ok(())
}

/// What somebody means with a folder or file.
#[derive(Debug, Default, PartialEq)]
pub struct Meant {
    pub root: PathBuf,
    /// Names from the root.
    pub targets: Vec<String>,
    /// Packages that none of these targets takes.
    pub packages: Vec<String>,
    /// Only this file is asked for.
    pub only: Option<String>,
}
pub fn meant(place: &Path) -> Result<Meant, Fault> {
    let full = place.canonicalize().map_err(at(place))?;
    let dir = if full.is_file() { full.parent().unwrap_or(&full).to_owned() } else { full.clone() };
    let around = dir.ancestors().find(|a| a.join("target.yaml").is_file());
    // Without Git and without `targets`, the folder itself, or the one around a single target.
    let guess = || match around {
        Some(t) => t.parent().unwrap_or(t).to_owned(),
        None => dir.clone(),
    };
    let mut m = Meant { root: root(&dir).map_or_else(guess, Path::to_owned), ..Meant::default() };
    if full.is_file() {
        m.only = Some(name(&m.root, &full)?);
    }
    if let Some(t) = around {
        m.targets.push(name(&m.root, t)?);
        return Ok(m);
    }
    let all = search(&dir);
    for f in all.iter().filter(|f| f.file_name().is_some_and(|n| n == "target.yaml")) {
        m.targets.push(name(&m.root, f.parent().unwrap_or(&dir))?);
    }
    let mut taken = vec![];
    for t in &m.targets {
        let file = m.root.join(t).join("target.yaml");
        let text = fs::read(&file).map_err(at(&file))?;
        taken.extend(kermanich_gitsync::packages(t, &text).into_iter().map(|p| p.from));
    }
    // A package has no mark that everybody has to write. It lies in `packages`, or is what was named.
    for d in all.iter().filter_map(|f| f.parent()) {
        let n = name(&m.root, d)?;
        let named = d == dir && m.targets.is_empty() && holds_objects(d);
        let usual = d.parent().and_then(Path::file_name).is_some_and(|p| p == "packages");
        if (named || usual || d.join("package.yaml").is_file())
            && !taken.contains(&n)
            && !m.packages.contains(&n)
        {
            m.packages.push(n);
        }
    }
    if m.targets.is_empty() && m.packages.is_empty() {
        let text = format!("{} has no target: there is no target.yaml in it or below it", place.display());
        return Err(fault(text).fix("`kermanich init <folder>` makes a repository to begin with"));
    }
    Ok(m)
}
/// Whether some file has a `kind` at its top, so that a folder of other YAML is not taken for a package.
fn holds_objects(d: &Path) -> bool {
    let files = fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| is_yaml(p));
    files.filter_map(|p| fs::read_to_string(p).ok()).any(|t| t.lines().any(|l| l.starts_with("kind:")))
}
impl Meant {
    /// The files that a target needs, as `kermanich_file::load` asks for them.
    pub fn files(&self, target: &str, commit: Option<&str>) -> Result<Files, String> {
        let mut out = Files::new();
        let text = |f: Fault| f.text;
        let file = self.root.join(target).join("target.yaml");
        let packages = kermanich_gitsync::packages(target, &fs::read(&file).unwrap_or_default());
        match commit {
            None => {
                add(&self.root, &self.root.join(target), &mut out).map_err(text)?;
                for p in packages.iter().filter(|p| p.commit.is_none()) {
                    let dir = self.root.join(&p.from);
                    if dir.is_dir() {
                        add(&self.root, &dir, &mut out).map_err(text)?;
                    }
                }
            }
            Some(c) => {
                for p in packages.iter().filter(|p| p.commit.as_deref() == Some(c)) {
                    pinned(&self.root, c, &p.from, &mut out)?;
                }
            }
        }
        Ok(out)
    }
}
/// A folder as it was at a commit, from the copy of the repository around it. Asks nobody else.
fn pinned(root: &Path, commit: &str, folder: &str, out: &mut Files) -> Result<(), String> {
    let git = |args: &[&str]| {
        let r = Command::new("git").arg("-C").arg(root).args(args).env("GIT_NO_LAZY_FETCH", "1").output();
        r.map_err(|e| format!("git cannot be started: {e}"))
    };
    // The caller has made sure that it is a full hash, so it cannot be an option.
    if !git(&["cat-file", "-e", &format!("{commit}^{{commit}}")])?.status.success() {
        return Err(format!(
            "the commit {commit} is not in this copy of the repository. Fetch it: `git fetch --unshallow`, or `fetch-depth: 0` in CI"
        ));
    }
    let list = git(&["ls-tree", "-r", "-z", "--name-only", commit, "--", &format!("{folder}/")])?;
    for n in list.stdout.split(|b| *b == 0).filter(|n| !n.is_empty()) {
        let n = std::str::from_utf8(n).map_err(|_| format!("{folder}: a name is not valid text"))?;
        let content = match is_yaml(Path::new(n)) {
            true => git(&["cat-file", "blob", &format!("{commit}:{n}")])?.stdout,
            false => vec![],
        };
        out.insert(n.into(), content);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_are_those_from_where_one_stands() {
        for (here, full, want) in [
            ("/w", "/w/shop/a.yaml", "shop/a.yaml"),
            ("/w/shop", "/w/shop", "."),
            ("/w/shop/targets", "/w/shop/packages/a", "../packages/a"),
            ("/w/a/b/c/d", "/w/x", "/w/x"),
            ("/home/kim", "/srv/x", "/srv/x"),
        ] {
            assert_eq!(relative(Path::new(here), Path::new(full)), want, "from {here}");
        }
        let root =
            std::env::temp_dir().canonicalize().unwrap().join(format!("kerm-seen-{}", std::process::id()));
        fs::create_dir_all(root.join("p")).unwrap();
        fs::write(root.join("p/a.yaml"), "").unwrap();
        let a = seen(&root, "p/a.yaml");
        assert_ne!(a, "p/a.yaml");
        // Only real files with a line, and nothing else of the text.
        let t = seen_in(&root, "p/a.yaml:3: bad (p/a.yaml:4), p/b.yaml:1 and p/a.yaml: ü\n");
        assert_eq!(t, format!("{a}:3: bad ({a}:4), p/b.yaml:1 and p/a.yaml: ü\n"));
        fs::remove_dir_all(root).unwrap();
    }
}
