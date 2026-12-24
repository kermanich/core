//! From an address or a folder to checked files. `curl` does the talking, because it knows the proxies and the
//! authorities of this machine, and goes on where a download stopped.
//!
//! What is used is always what was checked: files are read once, and unpacked from memory.
use crate::{Entry, INDEX, Index, RELEASE, Release, Trust, Version, fault, server_file};
use kermanich_proto::Fault;
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

const HOME: &str = "https://kermanich.github.io/get";
const FILES: &str = "https://github.com/kermanich/core/releases/download";
/// The text files are small. Somebody who sends without an end does not fill the disk.
const SMALL: u64 = 1 << 20;

pub(crate) fn at(p: &Path) -> impl Fn(io::Error) -> Fault + '_ {
    move |e| fault(format!("{}: {e}", p.display()))
}
fn signature_of(name: &str) -> String {
    format!("{name}.sig")
}
fn write(p: &Path, b: &[u8]) -> Result<(), Fault> {
    let tmp = p.with_extension("new");
    fs::write(&tmp, b).and_then(|()| fs::rename(&tmp, p)).map_err(at(p))
}

/// Where releases come from.
#[derive(Clone, Debug, PartialEq)]
pub struct Where {
    index: String,
    files: String,
}
impl Where {
    /// `mirror`: `index.txt` and a folder `v<version>` lie there. It need not be trusted, because everything is
    /// signed, so it may also be plain http.
    pub fn new(mirror: Option<&str>) -> Result<Where, Fault> {
        let Some(m) = mirror.map(|m| m.trim_end_matches('/')) else {
            return Ok(Where { index: HOME.into(), files: FILES.into() });
        };
        let good = ["https://", "http://"].iter().any(|s| m.strip_prefix(s).is_some_and(|r| !r.is_empty()));
        if !good || m.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(fault(format!("`{m}` is no address that begins with https:// or http://")));
        }
        Ok(Where { index: m.into(), files: m.into() })
    }
    pub(crate) fn file(&self, v: Version, name: &str) -> String {
        format!("{}/v{v}/{name}", self.files)
    }
    pub fn index(&self, trust: &Trust, seen: &Seen, today: &str) -> Result<Index, Fault> {
        let get = |n: &str| small(&format!("{}/{n}", self.index));
        let (b, s) = (get(INDEX)?, get(&signature_of(INDEX))?);
        seen.newer(trust, &b, &s, today)
    }
    /// The signed list of a release, and its signature.
    fn release(&self, trust: &Trust, v: Version) -> Result<(Release, Vec<u8>, Vec<u8>), Fault> {
        let get = |n: &str| small(&self.file(v, n));
        let (b, s) = (get(RELEASE)?, get(&signature_of(RELEASE))?);
        Ok((trust.release(&b, &s, Some(v))?, b, s))
    }
}
pub(crate) fn curl(url: &str) -> Command {
    let mut c = Command::new("curl");
    // First, or it reads the settings of the user.
    c.arg("-q");
    // Never from https to something plain.
    let ways = if url.starts_with("https://") { "=https" } else { "=http,https" };
    c.args(["-fsSL", "--proto", ways, "--proto-redir", ways, "--retry", "3", "--connect-timeout", "20"]);
    // Whoever limits us may name a moment that is hours away. Nobody waits for that without a word.
    c.args(["--retry-max-time", "600"]);
    // A line that stands still ends. How long a large file takes nobody knows.
    c.args(["--speed-limit", "1000", "--speed-time", "60"]);
    c.args(["-w", "%{stderr}\\n%{http_code}"]); // For `ended`.
    c.stdin(Stdio::null());
    c
}
pub(crate) fn output(c: &mut Command) -> Result<Output, Fault> {
    c.output().map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => fault("the program `curl` is missing").fix("apt install curl"),
        _ => fault(format!("curl: {e}")),
    })
}
/// What the server answered at last, and if it did not go well, why. How `curl` ends is not enough: the one of Debian 13
/// (8.14.1) ends well when it gives up because the server wants it to wait for longer than `--retry-max-time`.
pub(crate) fn ended(o: &Output) -> (u16, Option<String>) {
    let said = String::from_utf8_lossy(&o.stderr);
    let (said, code) = said.trim_end().rsplit_once('\n').unwrap_or(("", said.trim_end()));
    let code = code.parse().unwrap_or(0);
    let why = said.lines().rfind(|l| !l.trim().is_empty()).map(str::to_owned);
    let why = why.unwrap_or_else(|| format!("the server answered with {code}"));
    (code, (!o.status.success() || code >= 400).then_some(why))
}
pub(crate) fn run(c: &mut Command, url: &str) -> Result<Vec<u8>, Fault> {
    let o = output(c)?;
    let Some(why) = ended(&o).1 else { return Ok(o.stdout) };
    Err(Fault::new("Download", format!("{url}: {why}")).fix(
        "is there a way to the internet? `kermanich release get` on another computer, and then `--from <folder>`",
    ))
}
fn small(url: &str) -> Result<Vec<u8>, Fault> {
    let b = run(curl(url).args(["--max-filesize", &SMALL.to_string()]).arg(url), url)?;
    if b.len() as u64 > SMALL { Err(fault(format!("{url} is much too large"))) } else { Ok(b) }
}

/// What this machine knows from before, so that nobody can lead it back: the number of the last index, and the
/// keys that were ended.
pub struct Seen(PathBuf);
impl Seen {
    pub fn new(folder: &Path) -> Seen {
        Seen(folder.join("releases-seen"))
    }
    fn read(&self) -> Result<(u64, Vec<String>), Fault> {
        let text = match fs::read_to_string(&self.0) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((0, vec![])),
            r => r.map_err(at(&self.0))?,
        };
        let mut lines = text.lines();
        let number = lines.next().and_then(|n| n.parse().ok());
        // Not read as "nothing seen": that is what somebody who leads us back would like.
        let number = number.ok_or_else(|| fault(format!("{} is damaged", self.0.display())))?;
        Ok((number, lines.map(str::to_owned).collect()))
    }
    pub fn ended(&self) -> Result<Vec<String>, Fault> {
        Ok(self.read()?.1)
    }
    /// Takes an index only if it is signed, not older than the last one here, and still holds.
    pub fn newer(&self, trust: &Trust, b: &[u8], signature: &[u8], today: &str) -> Result<Index, Fault> {
        let (number, mut ended) = self.read()?;
        let i = trust.clone().without(&ended).index(b, signature)?;
        let name_it = "name the version yourself, if you know which one: --version <version>";
        // A thief of the main key could have used up the numbers. The spare key begins anew, and only from that one an
        // index can end keys.
        let anew = i.ended.iter().any(|e| !ended.contains(e));
        if i.number < number && !anew {
            return Err(Fault::new(
                "OldIndex",
                format!("the list of releases there has number {}, and this machine has seen {number}: somebody shows an old one", i.number),
            )
            .fix(name_it));
        }
        if *today > *i.until {
            return Err(Fault::new(
                "OldIndex",
                format!("the list of releases was good until {}. There should be a newer one", i.until),
            )
            .fix(name_it));
        }
        if i.number != number || anew {
            ended.extend(i.ended.iter().filter(|e| !ended.contains(e)).cloned().collect::<Vec<_>>());
            let text: Vec<String> = std::iter::once(i.number.to_string()).chain(ended).collect();
            if let Some(dir) = self.0.parent() {
                fs::create_dir_all(dir).map_err(at(dir))?;
            }
            write(&self.0, (text.join("\n") + "\n").as_bytes())?;
        }
        Ok(i)
    }
}

/// Where downloads wait. A second try goes on with what is there.
pub struct Store(PathBuf);
impl Store {
    /// Only for this user, because root unpacks programs from here.
    pub fn new(folder: PathBuf) -> Result<Store, Fault> {
        private(&folder)?;
        Ok(Store(folder))
    }
    /// One release with these files, as a folder that `--from` takes.
    pub fn get(
        &self,
        from: &Where,
        trust: &Trust,
        v: Version,
        names: &[String],
        say: &mut dyn FnMut(String),
    ) -> Result<Folder, Fault> {
        let (release, text, signature) = from.release(trust, v)?;
        let to = self.0.join(format!("v{v}"));
        private(&to)?;
        for n in names {
            download(&from.file(v, n), release.file(n)?, &to.join(n), say)?;
        }
        // Last, so that a folder with these files is complete.
        write(&to.join(RELEASE), &text)?;
        write(&to.join(signature_of(RELEASE)), &signature)?;
        Folder::open(&to, trust)?.ok_or_else(|| fault(format!("{} has gone", to.display())))
    }
}
pub(crate) fn private(p: &Path) -> Result<(), Fault> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(p).map_err(at(p))?;
    let m = fs::symlink_metadata(p).map_err(at(p))?;
    if !m.is_dir() || m.uid() != me() || m.mode() & 0o022 != 0 {
        return Err(fault(format!("{} belongs to somebody else, or others may write there", p.display()))
            .fix("remove it, or name another folder"));
    }
    Ok(())
}
fn me() -> u32 {
    rustix::process::geteuid().as_raw()
}
fn download(url: &str, e: &Entry, to: &Path, say: &mut dyn FnMut(String)) -> Result<(), Fault> {
    if fs::read(to).is_ok_and(|b| e.check(&b).is_ok()) {
        return Ok(());
    }
    say(format!("Downloading {} ({} MB)", e.name, e.size.div_ceil(1_000_000)));
    let part = to.with_file_name(format!("{}.part", e.name));
    for again in [false, true] {
        let has = fs::metadata(&part).map_or(0, |m| m.len());
        if again || has >= e.size {
            // What was there before does not belong to it.
            let _ = fs::remove_file(&part);
        }
        let begun = fs::metadata(&part).is_ok();
        let mut c = curl(url);
        c.args(["--max-filesize", &e.size.to_string(), "-C", "-", "-o"]).arg(&part).arg(url);
        match run(&mut c, url) {
            Err(_) if begun => continue,
            r => r?,
        };
        let b = fs::read(&part).map_err(at(&part))?;
        match e.check(&b) {
            Ok(()) => return fs::rename(&part, to).map_err(at(to)),
            Err(_) if begun && !again => continue,
            Err(f) => {
                let _ = fs::remove_file(&part);
                return Err(f);
            }
        }
    }
    Err(fault(format!("{url} could not be downloaded")))
}

/// A folder with a signed release in it, and some of its files.
#[derive(Debug)]
pub struct Folder {
    pub at: PathBuf,
    pub release: Release,
}
impl Folder {
    /// `None`: nobody says that this is a release. Half of one, or a bad signature, is an error.
    pub fn open(at_: &Path, trust: &Trust) -> Result<Option<Folder>, Fault> {
        let read = |n: &str| match fs::read(at_.join(n)) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(at(&at_.join(n))(e)),
        };
        match (read(RELEASE)?, read(&signature_of(RELEASE))?) {
            (None, None) => Ok(None),
            (Some(b), Some(s)) => Ok(Some(Folder { at: at_.into(), release: trust.release(&b, &s, None)? })),
            _ => Err(fault(format!("{} has only one of {RELEASE} and its signature", at_.display()))
                .fix("copy the whole folder again")),
        }
    }
    /// The bytes of a file, checked.
    pub fn read(&self, name: &str) -> Result<Vec<u8>, Fault> {
        let (e, p) = (self.release.file(name)?, self.at.join(name));
        let b = fs::read(&p).map_err(at(&p))?;
        e.check(&b)?;
        Ok(b)
    }
    /// Names of the files of this release that lie here.
    pub fn there(&self) -> Vec<&str> {
        self.release.files.iter().map(|f| f.name.as_str()).filter(|n| self.at.join(n).is_file()).collect()
    }
    /// Kinds of servers that this folder has programs for, such as `linux-arm64`.
    pub fn servers(&self) -> Vec<&'static str> {
        let has = |p: &&str| self.at.join(server_file(self.release.version, p)).is_file();
        ["linux-amd64", "linux-arm64"].into_iter().filter(|p| has(p)).collect()
    }
    /// Unpacks a checked archive into a new folder that only this user can write.
    pub fn unpack(&self, name: &str, to: &Path) -> Result<(), Fault> {
        let b = self.read(name)?;
        let _ = fs::remove_dir_all(to);
        private(to)?;
        let mut tar = Command::new("tar")
            .args(["-xzf", "-", "--no-same-owner", "-C"])
            .arg(to)
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| fault(format!("tar: {e}")))?;
        let mut into = tar.stdin.take().expect("piped");
        let sent = std::thread::spawn(move || into.write_all(&b));
        let o = tar.wait_with_output().map_err(|e| fault(format!("tar: {e}")))?;
        let sent = sent.join().is_ok_and(|r| r.is_ok());
        if !o.status.success() || !sent {
            let _ = fs::remove_dir_all(to);
            return Err(fault(format!(
                "{name} cannot be unpacked: {}",
                String::from_utf8_lossy(&o.stderr).trim()
            )));
        }
        Ok(())
    }
}
