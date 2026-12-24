//! The two files, read strictly: a line that is not known, or stands there twice, makes the whole file bad. A new
//! kind of line needs a new number in the first one.
use crate::fault;
use kermanich_proto::Fault;
use std::{collections::BTreeMap, fmt, str::FromStr};

/// `0.<release>.<repair>`
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub release: u32,
    pub repair: u32,
}
impl FromStr for Version {
    type Err = Fault;
    fn from_str(s: &str) -> Result<Version, Fault> {
        let number = |n: &str| {
            let plain = !n.is_empty() && n.len() <= 6 && n.bytes().all(|b| b.is_ascii_digit());
            (plain && (n == "0" || !n.starts_with('0'))).then(|| n.parse().ok()).flatten()
        };
        let mut w = s.split('.');
        match (w.next(), w.next().and_then(number), w.next().and_then(number), w.next()) {
            (Some("0"), Some(release), Some(repair), None) => Ok(Version { release, repair }),
            _ => Err(fault(format!("`{s}` is no version, such as 0.3.0"))),
        }
    }
}
impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "0.{}.{}", self.release, self.repair)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    pub sum: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// Day of the commit, not of the build, so that two builds give the same file.
    pub made: String,
    pub compiler: String,
    /// The commit of each repository.
    pub commits: BTreeMap<String, String>,
    pub files: Vec<Entry>,
    /// The image of the proxy that these programs use, by digest. It is not one of the files: its makers give it out.
    pub proxy: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Withdrawn {
    pub version: Version,
    pub instead: Version,
    pub why: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Index {
    /// Rises with every change.
    pub number: u64,
    pub made: String,
    /// The last day on which it holds.
    pub until: String,
    pub newest: Version,
    pub versions: Vec<Version>,
    pub withdrawn: Vec<Withdrawn>,
    /// Fingerprints of keys that no longer count.
    pub ended: Vec<String>,
}

struct Lines<'a> {
    name: &'a str,
    all: Vec<(&'a str, &'a str)>,
}
impl<'a> Lines<'a> {
    fn read(name: &'a str, first: &str, b: &'a [u8]) -> Result<Lines<'a>, Fault> {
        let bad = |w: &str| fault(format!("{name} is damaged: {w}"));
        let text = std::str::from_utf8(b).map_err(|_| bad("it is no text"))?;
        if text.chars().any(|c| c.is_control() && c != '\n') {
            return Err(bad("odd characters"));
        }
        let body = text.strip_suffix('\n').ok_or_else(|| bad("it ends in the middle"))?;
        let mut lines = body.split('\n');
        let head = lines.next().unwrap_or_default();
        if head != format!("kermanich {first} 1") {
            return Err(fault(format!("{name} begins with `{head}`, which this program does not know"))
                .fix("get a newer `kermanich`: https://kermanich.github.io/get/"));
        }
        let all: Option<Vec<_>> = lines.map(|l| l.split_once(' ').filter(|(_, r)| !r.is_empty())).collect();
        Ok(Lines { name, all: all.ok_or_else(|| bad("a line without a value"))? })
    }
    fn bad(&self, w: impl fmt::Display) -> Fault {
        fault(format!("{} is damaged: {w}", self.name))
    }
    fn many(&mut self, word: &str) -> Vec<&'a str> {
        self.all.extract_if(.., |l| l.0 == word).map(|l| l.1).collect()
    }
    fn one(&mut self, word: &str) -> Result<&'a str, Fault> {
        match self.many(word)[..] {
            [x] => Ok(x),
            ref l => Err(self.bad(format!("{} lines `{word}`, not one", l.len()))),
        }
    }
    fn day(&mut self, word: &str) -> Result<String, Fault> {
        let d = self.one(word)?;
        let good = d.len() == 10 && d.parse::<jiff::civil::Date>().is_ok();
        if good { Ok(d.into()) } else { Err(self.bad(format!("`{word} {d}` is no day"))) }
    }
    fn end(&self) -> Result<(), Fault> {
        self.all.first().map_or(Ok(()), |l| Err(self.bad(format!("a line `{}`", l.0))))
    }
}
fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
/// A name that is only ever a file in the folder where we want it.
fn is_plain(n: &str) -> bool {
    !n.starts_with(['.', '-']) && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

impl Release {
    pub fn read(b: &[u8]) -> Result<Release, Fault> {
        let mut l = Lines::read(crate::RELEASE, "release", b)?;
        let version = l.one("version")?.parse()?;
        let (made, compiler) = (l.day("made")?, l.one("compiler")?.to_owned());
        let mut commits = BTreeMap::new();
        for c in l.many("commit") {
            let (r, id) =
                c.split_once(' ').filter(|c| is_plain(c.0) && is_hex(c.1, 40)).ok_or_else(|| l.bad(c))?;
            if commits.insert(r.to_owned(), id.to_owned()).is_some() {
                return Err(l.bad(format!("two commits of {r}")));
            }
        }
        let mut files: Vec<Entry> = vec![];
        for f in l.many("file") {
            let w: Vec<&str> = f.split(' ').collect();
            let entry = match w[..] {
                [sum, size, name] if is_hex(sum, 64) && !name.is_empty() && is_plain(name) => {
                    size.parse().ok().map(|size| Entry { name: name.into(), size, sum: sum.into() })
                }
                _ => None,
            };
            let entry = entry.ok_or_else(|| l.bad(format!("`file {f}`")))?;
            if files.iter().any(|x| x.name == entry.name) {
                return Err(l.bad(format!("{} is there twice", entry.name)));
            }
            files.push(entry);
        }
        let proxy = match l.many("proxy")[..] {
            [] => None,
            [i] if crate::image::parts(i).is_some() => Some(i.to_owned()),
            ref all => return Err(l.bad(format!("`proxy {}`", all.join(", ")))),
        };
        l.end()?;
        if files.is_empty() || commits.is_empty() {
            return Err(l.bad("no files, or no commits"));
        }
        Ok(Release { version, made, compiler, commits, files, proxy })
    }
    pub fn text(&self) -> String {
        let mut t = format!(
            "kermanich release 1\nversion {}\nmade {}\ncompiler {}\n",
            self.version, self.made, self.compiler
        );
        self.commits.iter().for_each(|(r, c)| t += &format!("commit {r} {c}\n"));
        self.proxy.iter().for_each(|p| t += &format!("proxy {p}\n"));
        self.files.iter().for_each(|f| t += &format!("file {} {} {}\n", f.sum, f.size, f.name));
        t
    }
    pub fn file(&self, name: &str) -> Result<&Entry, Fault> {
        self.files
            .iter()
            .find(|f| f.name == name)
            .ok_or_else(|| fault(format!("release {} has no file {name}", self.version)))
    }
}
impl Entry {
    /// Size and checksum. The size first, because it says what went wrong.
    pub fn check(&self, b: &[u8]) -> Result<(), Fault> {
        let again = |t: String| fault(t).fix("get it again. If it happens twice, do not use it, and tell us");
        if b.len() as u64 != self.size {
            return Err(again(format!(
                "{} has {} bytes instead of {}: it was cut off, or is another file",
                self.name,
                b.len(),
                self.size
            )));
        }
        match crate::sum(b) == self.sum {
            true => Ok(()),
            false => Err(again(format!("{} is not the file that was signed", self.name))),
        }
    }
}

impl Index {
    pub fn read(b: &[u8]) -> Result<Index, Fault> {
        let mut l = Lines::read(crate::INDEX, "index", b)?;
        let number = l.one("number")?.parse().map_err(|_| l.bad("`number`"))?;
        let (made, until) = (l.day("made")?, l.day("until")?);
        let newest = l.one("newest")?.parse()?;
        let versions = l.many("version").iter().map(|v| v.parse()).collect::<Result<Vec<_>, _>>()?;
        let mut withdrawn = vec![];
        for w in l.many("withdrawn") {
            let p: Vec<&str> = w.splitn(5, ' ').collect();
            let [v, "use", instead, "why", why] = p[..] else {
                return Err(l.bad(format!("`withdrawn {w}`")));
            };
            withdrawn.push(Withdrawn { version: v.parse()?, instead: instead.parse()?, why: why.into() });
        }
        let ended = l.many("ended").iter().map(|&e| e.to_owned()).collect();
        l.end()?;
        let i = Index { number, made, until, newest, versions, withdrawn, ended };
        if !i.versions.contains(&newest) || i.is_withdrawn(newest).is_some() {
            return Err(l.bad(format!("{newest} is the newest, and not on the list or taken back")));
        }
        Ok(i)
    }
    pub fn text(&self) -> String {
        let mut t = format!(
            "kermanich index 1\nnumber {}\nmade {}\nuntil {}\nnewest {}\n",
            self.number, self.made, self.until, self.newest
        );
        self.versions.iter().for_each(|v| t += &format!("version {v}\n"));
        for w in &self.withdrawn {
            t += &format!("withdrawn {} use {} why {}\n", w.version, w.instead, w.why);
        }
        self.ended.iter().for_each(|e| t += &format!("ended {e}\n"));
        t
    }
    pub fn is_withdrawn(&self, v: Version) -> Option<&Withdrawn> {
        self.withdrawn.iter().find(|w| w.version == v)
    }
    pub fn allows(&self, v: Version) -> Result<(), Fault> {
        match self.is_withdrawn(v) {
            Some(w) => Err(Fault::new("Withdrawn", format!("release {v} was taken back: {}", w.why))
                .fix(format!("use {} instead", w.instead))),
            None => Ok(()),
        }
    }
    /// What an installation with `now` takes next: the last repair of the release after it, because only
    /// neighbours were tested together, or of its own. `None`: there is nothing newer.
    pub fn after(&self, now: Version) -> Option<Version> {
        let good = |v: &&Version| self.is_withdrawn(**v).is_none() && **v <= self.newest;
        let last = |r| self.versions.iter().filter(good).filter(|v| v.release == r).max().copied();
        last(now.release + 1).or_else(|| last(now.release).filter(|v| *v > now))
    }
}
