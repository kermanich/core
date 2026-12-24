//! Where backups of an installation lie, which of them stay, and what one looks like.
pub mod file;
mod s3;
pub mod versions;
use kermanich_model::{Id, Value};
use kermanich_proto::Fault;
pub use s3::Direct as Repository;
use s3::{Direct, S3};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::FileExt,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

pub(crate) fn bad(what: impl Into<String>) -> Fault {
    Fault::new("Backup", what)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Credentials {
    /// `aws_access_key_id = …` and `aws_secret_access_key = …`, as AWS writes them.
    File(PathBuf),
    /// The role of a machine in AWS. Nothing is stored.
    Machine,
    Given(Keys),
}
/// What signs requests to a bucket.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keys {
    pub id: String,
    pub secret: Zeroizing<String>,
    /// Only with keys that run out by themselves.
    pub session: String,
}
impl std::fmt::Debug for Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Keys({}, hidden)", self.id)
    }
}
/// The place and its login, and nothing else of `backup.yaml`: whoever signs requests for machines needs no more.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Login {
    pub to: String,
    pub region: String,
    pub endpoint: Option<String>,
    /// PEM.
    #[serde(default)]
    pub ca: Option<String>,
    pub keys: Keys,
}
impl Login {
    /// `None`: the place is a folder, and nobody signs anything for that.
    pub async fn of(c: &Config) -> Result<Option<Login>, Fault> {
        if !c.to.starts_with("s3://") {
            return Ok(None);
        }
        let keys = s3::login(&c.credentials).await?;
        let (to, region, endpoint) = (c.to.clone(), c.region.clone(), c.endpoint.clone());
        Ok(Some(Login { to, region, endpoint, ca: c.authority()?, keys }))
    }
    /// The repository of restic number `number` of one volume. The number changes when its history begins anew.
    pub fn volume(&self, installation: &str, volume: &Id, number: u32) -> Result<Direct, Fault> {
        let given = Credentials::Given(self.keys.clone());
        let b =
            bucket(&self.to, &self.region, &self.endpoint, self.ca.clone(), &given)?.ok_or_else(no_bucket)?;
        Ok(b.volume(installation, volume, number))
    }
}
fn no_bucket() -> Fault {
    bad("backups of volumes need a bucket. A folder is not enough").fix("kermanich backup setup --to s3://…")
}
struct Bucket {
    s3: S3,
    /// Empty, or with a slash at the end.
    prefix: String,
}
impl Bucket {
    fn volume(self, installation: &str, volume: &Id, number: u32) -> Direct {
        Direct { s3: self.s3, at: format!("{}{installation}/volumes/{volume}/{number}/", self.prefix) }
    }
}
/// `None`: it is a folder.
fn bucket(
    to: &str,
    region: &str,
    endpoint: &Option<String>,
    ca: Option<String>,
    credentials: &Credentials,
) -> Result<Option<Bucket>, Fault> {
    let Some(rest) = to.strip_prefix("s3://") else { return Ok(None) };
    let (bucket, prefix) = rest.split_once('/').unwrap_or((rest, ""));
    let plain = |s: &str, more: &str| s.chars().all(|c| c.is_ascii_alphanumeric() || more.contains(c));
    if bucket.len() < 3 || !plain(bucket, "-.") || !plain(prefix, "-._/") {
        return Err(bad(format!("`{to}` is no address of a bucket: s3://<bucket>/<prefix>")));
    }
    let prefix = prefix.trim_matches('/');
    let prefix = if prefix.is_empty() { String::new() } else { format!("{prefix}/") };
    let s3 = S3 {
        bucket: bucket.into(),
        region: region.into(),
        endpoint: endpoint.clone(),
        ca,
        credentials: credentials.clone(),
    };
    s3.check()?;
    Ok(Some(Bucket { s3, prefix }))
}
/// `/etc/kermanich/backup.yaml`. The same on every member.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// `s3://<bucket>/<prefix>`, or a folder such as a mounted disk of another machine.
    pub to: String,
    pub region: String,
    pub endpoint: Option<String>,
    /// A file with the only authority (PEM) for the certificate of `endpoint`. `None`: those that this machine trusts.
    pub ca: Option<PathBuf>,
    pub credentials: Credentials,
    /// A file with a second login, for a server that keeps hidden versions until a check was good: it writes there that a check was good, and nothing
    /// else uses it. Without that note the server never lets a hidden version go.
    pub reader: Option<PathBuf>,
    /// Public half of the recovery key and the key of origin, which is secret.
    pub key: file::WriterKey,
    /// For a folder: what is written in its file `.kermanich-backups`. A disk that is not mounted, or
    /// another one, does not have it. `None` only while somebody sets it up or restores.
    pub mark: Option<String>,
}
const MARK: &str = ".kermanich-backups";
/// What a server that hides old versions has to know about a repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Note {
    /// Everything that the backups need. `since`: the oldest one that can be restored.
    Whole { since: u64 },
    /// Nothing, and that is right: its last backup was given up.
    Gone,
}
impl Config {
    pub fn read(name: &str, text: &[u8]) -> Result<Config, Fault> {
        let docs = kermanich_file::parse(name, text).map_err(|e| bad(e.to_string()))?;
        let get = |k: &str| {
            let v = docs.first().and_then(|d| d.value.get(k)).and_then(Value::as_text);
            v.filter(|s| !s.is_empty()).map(str::to_owned)
        };
        let need = |k: &str| get(k).ok_or_else(|| bad(format!("{name} has no `{k}`")));
        let c = Config {
            to: need("to")?,
            region: get("region").unwrap_or_else(|| "us-east-1".into()),
            endpoint: get("endpoint"),
            ca: get("ca").map(PathBuf::from),
            credentials: get("credentials").map_or(Credentials::Machine, |p| Credentials::File(p.into())),
            reader: get("reader").map(PathBuf::from),
            key: file::WriterKey::read(&need("key")?)?,
            mark: get("mark"),
        };
        if c.mark.is_none() && !c.to.starts_with("s3://") {
            return Err(bad(format!("{name} has no `mark`")).fix("kermanich backup setup --to …"));
        }
        c.place("x").map(|_| c)
    }
    /// Holds a secret.
    pub fn text(&self) -> String {
        let q = |s: &str| serde_json::Value::from(s).to_string();
        let (to, region, key) = (q(&self.to), q(&self.region), q(&self.key.text()));
        let mut t = format!(
            "# Written by `kermanich backup setup`. The recovery key itself is not here,\n\
             # but whoever has this file can write backups that look like ours.\n\
             to: {to}\nregion: {region}\nkey: {key}\n"
        );
        if let Some(e) = &self.endpoint {
            t += &format!("endpoint: {}\n", q(e));
        }
        if let Some(p) = &self.ca {
            t += &format!("ca: {}\n", q(&p.display().to_string()));
        }
        if let Some(p) = &self.reader {
            t += &format!("reader: {}\n", q(&p.display().to_string()));
        }
        if let Some(m) = &self.mark {
            t += &format!("mark: {}\n", q(m));
        }
        if let Credentials::File(p) = &self.credentials {
            t += &format!("credentials: {}\n", q(&p.display().to_string()));
        }
        t
    }
    /// Read each time. A file that is missing is an error: without it another authority would be believed.
    fn authority(&self) -> Result<Option<String>, Fault> {
        let Some(p) = &self.ca else { return Ok(None) };
        let t = fs::read_to_string(p).map_err(|e| bad(format!("{}: {e}", p.display())))?;
        s3::authority(&t).map_err(|e| bad(format!("{}: {}", p.display(), e.text)))?;
        Ok(Some(t))
    }
    fn bucket(&self) -> Result<Option<Bucket>, Fault> {
        if !self.to.starts_with("s3://") {
            return Ok(None);
        }
        bucket(&self.to, &self.region, &self.endpoint, self.authority()?, &self.credentials)
    }
    pub fn place(&self, installation: &str) -> Result<Place, Fault> {
        if let Some(b) = self.bucket()? {
            return Ok(Place { to: To::S3(b.s3), mark: None, at: format!("{}{installation}/", b.prefix) });
        }
        let p = Path::new(&self.to);
        if !p.is_absolute() {
            let to = &self.to;
            return Err(bad(format!("`{to}`: write s3://<bucket>/<prefix>, or a folder that begins with /")));
        }
        Ok(Place { to: To::Folder(p.join(installation)), mark: self.mark.clone(), at: String::new() })
    }
    /// As [`Login::volume`], for whoever has the whole file.
    pub fn volume(&self, installation: &str, volume: &Id, number: u32) -> Result<Direct, Fault> {
        let b = self.bucket()?.ok_or_else(no_bucket)?;
        Ok(b.volume(installation, volume, number))
    }
    /// Writes what was found in one repository, for the server that keeps it. `at`: nothing is said about later changes.
    /// `false`: there is no login for that.
    pub async fn note(
        &self,
        installation: &str,
        (volume, number): (&Id, u32),
        at: u64,
        found: Note,
        of: &str,
    ) -> Result<bool, Fault> {
        let Some(login) = &self.reader else { return Ok(false) };
        let with = Config { credentials: Credentials::File(login.clone()), ..self.clone() };
        let d = with.volume(installation, volume, number)?;
        let note = match found {
            Note::Whole { since } => serde_json::json!({"at": at, "since": since, "of": of}),
            Note::Gone => serde_json::json!({"at": at, "gone": true, "of": of}),
        };
        let note = note.to_string().into_bytes();
        let key = format!("good/{}", d.at.trim_end_matches('/'));
        let part = |at: u64, n: usize| Ok(note[at as usize..at as usize + n].to_vec());
        d.s3.put(&key, note.len() as u64, part).await.map(|()| true)
    }
    /// The same place in the words of the ordinary restic.
    pub fn for_restic(&self, installation: &str, volume: &Id, number: u32) -> Result<String, Fault> {
        let at = self.volume(installation, volume, number)?;
        let host = at.s3.endpoint.clone();
        let host = host.unwrap_or_else(|| format!("https://s3.{}.amazonaws.com", at.s3.region));
        Ok(format!("s3:{host}/{}/{}", at.s3.bucket, at.at.trim_end_matches('/')))
    }
    /// Do both mean the same bucket and prefix, or the same folder? However many slashes a person wrote.
    pub fn is_at(&self, to: &str) -> bool {
        let parts = |s: &str| s.split('/').filter(|p| !p.is_empty()).map(str::to_owned).collect::<Vec<_>>();
        parts(&self.to) == parts(to)
    }
    /// The same with the mark that is there, to be written down. Changes nothing in the place. `None`: a folder without
    /// one, so nobody made backups in it by themselves.
    pub fn known(mut self) -> Result<Option<Config>, Fault> {
        if !self.to.starts_with("s3://") {
            let p = Path::new(&self.to).join(MARK);
            match fs::read_to_string(&p) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                t => self.mark = Some(t.map_err(|e| bad(format!("{}: {e}", p.display())))?.trim().to_owned()),
            }
            if self.mark.as_ref().is_some_and(String::is_empty) {
                return Ok(None);
            }
        }
        Ok(Some(self))
    }
    /// Reads the mark of a folder, or makes one. Nothing for a bucket.
    pub fn marked(mut self) -> Result<Config, Fault> {
        if self.to.starts_with("s3://") {
            return Ok(self);
        }
        let p = Path::new(&self.to).join(MARK);
        let no = |e: io::Error| bad(format!("{}: {e}", p.display()));
        if !p.exists() {
            let mut b = [0u8; 16];
            getrandom::fill(&mut b).map_err(|e| bad(format!("no random numbers: {e}")))?;
            let id: String = b.iter().map(|b| format!("{b:02x}")).collect();
            let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&p).map_err(no)?;
            f.write_all(id.as_bytes()).and_then(|()| f.sync_all()).map_err(no)?;
        }
        let m = fs::read_to_string(&p).map_err(no)?.trim().to_owned();
        if m.is_empty() {
            return Err(
                bad(format!("{} is empty", p.display())).fix("remove this file and set the backup up again")
            );
        }
        self.mark = Some(m);
        Ok(self)
    }
}

enum To {
    S3(S3),
    Folder(PathBuf),
}
pub struct Place {
    to: To,
    mark: Option<String>,
    at: String,
}
/// One backup that exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub name: String,
    /// Milliseconds since 1970, from the name.
    pub time: u64,
    pub revision: u64,
    pub size: u64,
}
const END: &str = ".kermbackup";
/// Names sort by time.
pub fn name_of(time: u64, revision: u64) -> String {
    format!("{}-{revision}{END}", clock(time))
}
pub fn clock(time: u64) -> String {
    let t = jiff::Timestamp::from_millisecond(time as i64).unwrap_or(jiff::Timestamp::UNIX_EPOCH);
    t.strftime("%Y%m%dT%H%M%SZ").to_string()
}
/// Milliseconds since 1970, of a time as other programs write it: `2026-12-22T14:20:00+01:00`.
pub fn millis(text: &str) -> Option<u64> {
    u64::try_from(text.parse::<jiff::Timestamp>().ok()?.as_millisecond()).ok()
}
/// `None`: not ours, so nobody touches it.
fn parse(name: &str, size: u64) -> Option<Found> {
    let (time, revision) = name.strip_suffix(END)?.split_once('-')?;
    let t = jiff::civil::DateTime::strptime("%Y%m%dT%H%M%SZ", time).ok()?;
    let t = t.to_zoned(jiff::tz::TimeZone::UTC).ok()?.timestamp();
    let time = u64::try_from(t.as_millisecond()).ok()?;
    let f = Found { name: name.into(), time, revision: revision.parse().ok()?, size };
    (name_of(f.time, f.revision) == name).then_some(f)
}

impl Place {
    /// A folder is the one that was set up, and not the empty place where its disk should be.
    fn here(&self) -> Result<(), Fault> {
        let (To::Folder(d), Some(m)) = (&self.to, &self.mark) else { return Ok(()) };
        let p = d.parent().unwrap_or(d).join(MARK);
        match fs::read_to_string(&p) {
            Ok(t) if t.trim() == m => Ok(()),
            Ok(_) => Err(bad(format!("{} belongs to another place for backups", p.display()))
                .fix("mount the right disk, or set the backup up again")),
            Err(e) => Err(bad(format!("{}: {e}", p.display())).fix("mount the disk of the backups")),
        }
    }
    /// Oldest first. An error is never an empty list.
    pub async fn list(&self) -> Result<Vec<Found>, Fault> {
        self.here()?;
        let mut all: Vec<Found> = match &self.to {
            To::S3(s) => {
                let l = s.list(&self.at).await?;
                l.into_iter().filter_map(|(k, n)| parse(k.strip_prefix(&self.at)?, n)).collect()
            }
            To::Folder(d) => {
                let no = |e: io::Error| bad(format!("{}: {e}", d.display()));
                let read = match fs::read_dir(d) {
                    // The folder above it must be there. A disk that is not mounted has no backups to show.
                    Err(e) if e.kind() == io::ErrorKind::NotFound && d.parent().is_some_and(Path::is_dir) => {
                        return Ok(vec![]);
                    }
                    r => r.map_err(no)?,
                };
                let mut l = vec![];
                for e in read {
                    let e = e.map_err(no)?;
                    l.extend(parse(&e.file_name().to_string_lossy(), e.metadata().map_err(no)?.len()));
                }
                l
            }
        };
        all.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(all)
    }
    pub async fn put(&self, name: &str, from: &fs::File) -> Result<(), Fault> {
        self.here()?;
        if matches!(self.to, To::Folder(_)) && self.mark.is_none() {
            return Err(bad("this folder was not set up for backups").fix("kermanich backup setup --to …"));
        }
        let size = from.metadata().map_err(|e| bad(e.to_string()))?.len();
        let read = |at, n| {
            let mut b = vec![0; n];
            from.read_exact_at(&mut b, at).map(|()| b)
        };
        match &self.to {
            To::S3(s) => s.put(&format!("{}{name}", self.at), size, read).await,
            To::Folder(d) => {
                let no = |e: io::Error| bad(format!("{}: {e}", d.display()));
                // Only one level is made: the folder above is missing when its disk is not mounted.
                match fs::create_dir(d) {
                    Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(no(e)),
                    _ => {}
                }
                // What an interrupted one left behind would fill the disk in the end.
                for e in fs::read_dir(d).map_err(no)?.flatten() {
                    let n = e.file_name();
                    if n.to_str().and_then(|n| n.strip_suffix(".new")).is_some_and(|n| parse(n, 0).is_some())
                    {
                        let _ = fs::remove_file(e.path());
                    }
                }
                let tmp = d.join(format!("{name}.new"));
                let copy = || {
                    let mut to = fs::File::create(&tmp)?;
                    let mut at = 0;
                    while at < size {
                        let b = read(at, (size - at).min(1 << 20) as usize)?;
                        to.write_all(&b)?;
                        at += b.len() as u64;
                    }
                    to.sync_all()?;
                    fs::rename(&tmp, d.join(name))?;
                    fs::File::open(d)?.sync_all()
                };
                copy().map_err(|e| {
                    let _ = fs::remove_file(&tmp);
                    no(e)
                })
            }
        }
    }
    pub async fn get(&self, f: &Found, to: &mut impl Write) -> Result<(), Fault> {
        match &self.to {
            To::S3(s) => s.get(&format!("{}{}", self.at, f.name), f.size, |b| to.write_all(b)).await,
            To::Folder(d) => {
                let no = |e: io::Error| bad(format!("{}: {e}", d.join(&f.name).display()));
                fs::File::open(d.join(&f.name)).and_then(|mut x| io::copy(&mut x, to)).map_err(no).map(|_| ())
            }
        }
    }
    pub async fn remove(&self, f: &Found) -> Result<(), Fault> {
        self.here()?;
        match &self.to {
            To::S3(s) => s.remove(&format!("{}{}", self.at, f.name)).await,
            To::Folder(d) => fs::remove_file(d.join(&f.name)).map_err(|e| bad(format!("{}: {e}", f.name))),
        }
    }
}

/// The newest, when the time and the revision agree about which one it is. A machine whose clock was wrong
/// once leaves a backup that looks newest for ever, and then a person has to choose.
pub fn newest(all: &[Found]) -> Result<Option<&Found>, Fault> {
    let Some(last) = all.last() else { return Ok(None) };
    match all.iter().rfind(|f| f.revision > last.revision) {
        None => Ok(Some(last)),
        Some(f) => Err(bad(format!("{} is the newest by its time, but {} holds more", last.name, f.name))
            .fix("either a clock was wrong once, or two installations write to this place, as after a restore. Choose one by its name")),
    }
}

const DAY: u64 = 24 * 3_600_000;
/// Whatever the clock says, so many of the newest ones stay.
const ALWAYS: usize = 10;
/// What may go: everything stays for two days, then one a day for 35 days, then one for every 30 days
/// for a year. `all` is sorted, oldest first. Of each span the oldest stays, so that what is kept today
/// is also what is kept tomorrow.
pub fn old(all: &[Found], now: u64) -> Vec<&Found> {
    let mut last = None;
    let mut go = vec![];
    for (i, f) in all.iter().enumerate() {
        let age = now.saturating_sub(f.time);
        let span = match age {
            a if a < 2 * DAY || i + ALWAYS >= all.len() => continue,
            a if a < 35 * DAY => (DAY, f.time / DAY),
            a if a < 365 * DAY => (30 * DAY, f.time / (30 * DAY)),
            _ => {
                go.push(f);
                continue;
            }
        };
        if last == Some(span) {
            go.push(f);
        }
        last = Some(span);
    }
    go
}

#[cfg(test)]
mod tests {
    use super::*;
    const START: u64 = 1_797_784_200_000;
    fn made(time: u64, revision: u64) -> Found {
        Found { name: name_of(time, revision), time, revision, size: 1 }
    }
    #[test]
    fn names() {
        let f = parse(&name_of(START + 5_000, 42), 5).unwrap();
        assert_eq!((f.time, f.revision), (START + 5_000, 42));
        let others = ["", "x.kermbackup", "20261220T000000Z-1", "20261220T000000Z-1.kermbackup.new"];
        for other in others.into_iter().chain(["20261220T000000Z-01.kermbackup"]) {
            assert!(parse(other, 1).is_none(), "{other}");
        }
    }
    /// A year and a half of backups every 15 minutes, with a clean-up after each hour.
    #[test]
    fn what_stays() {
        let mut all: Vec<Found> = vec![];
        let mut now = START;
        for i in 0..4 * 24 * 550u64 {
            now = START + i * 15 * 60_000;
            all.push(made(now, i));
            if i % 4 == 0 {
                let go: Vec<String> = old(&all, now).iter().map(|f| f.name.clone()).collect();
                all.retain(|f| !go.contains(&f.name));
            }
        }
        let ages: Vec<u64> = all.iter().map(|f| now - f.time).collect();
        assert!((230..270).contains(&all.len()), "{}", all.len());
        // There is always one close to any moment.
        let gap = |to: u64| {
            let l: Vec<u64> = ages.iter().copied().filter(|a| *a <= to).collect();
            l.windows(2).map(|w| w[0] - w[1]).max().unwrap()
        };
        assert!(gap(2 * DAY) <= 15 * 60_000);
        assert!(gap(34 * DAY) <= DAY + 15 * 60_000);
        assert!(gap(364 * DAY) <= 31 * DAY, "{}", gap(364 * DAY) / DAY);
        assert!(*ages.iter().max().unwrap() > 330 * DAY);
    }
    #[test]
    fn a_wrong_clock_or_a_long_pause_deletes_little() {
        let all: Vec<Found> = (0..5).map(|i| made(i * DAY, i)).collect();
        assert!(old(&all, u64::MAX).is_empty());
        assert!(old(&all, 0).is_empty());
    }
    fn temp() -> PathBuf {
        std::env::temp_dir().join(format!("kerm-backup-{}", fastrand::u64(..)))
    }
    fn config(to: &Path) -> Config {
        Config {
            to: to.display().to_string(),
            region: "x".into(),
            endpoint: None,
            ca: None,
            reader: None,
            credentials: Credentials::Machine,
            key: file::RecoveryKey::fresh().unwrap().writer(),
            mark: None,
        }
    }
    #[tokio::test]
    async fn a_folder() {
        let (d, src) = (temp(), temp());
        let c = config(&d);
        assert!(c.clone().marked().is_err(), "the folder must be there");
        fs::create_dir(&d).unwrap();
        fs::write(&src, b"hello").unwrap();
        let f = fs::File::open(&src).unwrap();
        assert!(c.place("shop").unwrap().put(&name_of(1000, 1), &f).await.is_err(), "not set up");
        assert_eq!(c.clone().known().unwrap(), None);
        assert!(fs::read_dir(&d).unwrap().next().is_none(), "nothing is made there");
        let c = c.marked().unwrap();
        assert_eq!(c.clone().marked().unwrap(), c, "the second member finds the same mark");
        assert_eq!(config(&d).known().unwrap().unwrap().mark, c.mark);
        assert_eq!(Config::read("x", c.text().as_bytes()).unwrap(), c);
        let p = c.place("shop").unwrap();
        assert!(p.list().await.unwrap().is_empty());
        p.put(&name_of(1000, 1), &f).await.unwrap();
        fs::write(d.join("shop/other"), b"").unwrap();
        fs::write(d.join("shop").join(name_of(500, 1) + ".new"), b"half").unwrap();
        let l = p.list().await.unwrap();
        assert_eq!((l.len(), l[0].size), (1, 5));
        let mut got = vec![];
        p.get(&l[0], &mut got).await.unwrap();
        assert_eq!(got, b"hello");
        p.put(&name_of(2000, 2), &f).await.unwrap();
        assert!(!d.join("shop").join(name_of(500, 1) + ".new").exists());
        // The disk is not mounted: the folder is there and empty. No list that looks empty, nothing written.
        let away = temp();
        fs::rename(&d, &away).unwrap();
        fs::create_dir(&d).unwrap();
        assert!(p.list().await.is_err() && p.put(&name_of(3000, 3), &f).await.is_err());
        assert!(fs::read_dir(&d).unwrap().next().is_none());
        // Another disk.
        config(&d).marked().unwrap();
        assert!(p.list().await.is_err() && p.remove(&l[0]).await.is_err());
        fs::remove_dir_all(&d).unwrap();
        fs::rename(&away, &d).unwrap();
        p.remove(&l[0]).await.unwrap();
        assert!(p.list().await.unwrap().len() == 1 && d.join("shop/other").exists());
        let _ = (fs::remove_dir_all(&d), fs::remove_file(&src));
    }
    #[test]
    fn the_newest_by_a_wrong_clock_is_not_taken() {
        let good = [made(START, 5), made(START + DAY, 9)];
        assert_eq!(newest(&good).unwrap(), Some(&good[1]));
        assert_eq!(newest(&[]).unwrap(), None);
        let odd = [made(START, 5), made(START + DAY, 9), made(START * 2, 7)];
        assert!(newest(&odd).unwrap_err().text.contains("holds more"));
    }
    /// Against a server that others wrote: `KERMANICH_TEST_S3=http://127.0.0.1:<port>`, with the bucket
    /// `kerm-test` in it. `keys` is any file with made-up credentials.
    #[tokio::test]
    async fn s3() {
        let (Ok(e), Ok(keys)) = (std::env::var("KERMANICH_TEST_S3"), std::env::var("KERMANICH_TEST_KEYS"))
        else {
            return eprintln!("skipped: no server");
        };
        let src = temp();
        let c = Config {
            to: "s3://kerm-test/a/b".into(),
            region: "eu-central-1".into(),
            endpoint: Some(e),
            ca: None,
            reader: None,
            credentials: Credentials::File(keys.into()),
            key: file::RecoveryKey::fresh().unwrap().writer(),
            mark: None,
        };
        let p = c.place(&format!("shop-{}", fastrand::u32(..))).unwrap();
        assert!(p.list().await.unwrap().is_empty());
        for (i, size) in [0usize, 10, (70 << 20) + 5].into_iter().enumerate() {
            let content: Vec<u8> = (0..size).map(|i| (i / 3) as u8).collect();
            fs::write(&src, &content).unwrap();
            p.put(&name_of(i as u64 * 1000, 1), &fs::File::open(&src).unwrap()).await.unwrap();
            let l = p.list().await.unwrap();
            assert_eq!((l.len(), l[i].size), (i + 1, size as u64));
            let mut got = vec![];
            p.get(&l[i], &mut got).await.unwrap();
            assert!(got == content);
        }
        for f in p.list().await.unwrap() {
            p.remove(&f).await.unwrap();
        }
        assert!(p.list().await.unwrap().is_empty());
        let no = Config { to: "s3://kerm-missing".into(), ..c };
        assert!(no.place("x").unwrap().list().await.unwrap_err().text.contains("404"));
        let _ = fs::remove_file(&src);
    }
}
