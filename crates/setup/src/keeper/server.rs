//! What stands on the machine: a user, a certificate of its own authority, the S3 program of Versity
//! (Apache-2.0, unmodified, as a program of its own) and a timer. Nothing of an installation is needed here, and
//! nothing here can do anything to one.
use super::{HIDDEN_DAYS, Note, Runs, may_go};
use crate::{fault, files::*};
use kermanich_backup::versions::{Bucket, DATA, Rights, Upload, Version, moment};
use kermanich_proto::Fault;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    net::IpAddr,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

pub const VERSION: &str = "1.12.0";
/// SHA-256 of the archive of its makers for x86-64, and of the program in it.
pub const ARCHIVE_X86_64: &str = "15b44981a0e50e3c96eaa44c416b396a12122fe3f625e71f2db1c26cf36d508e";
const PROGRAM_X86_64: &str = "17dbefcc8541634e039c0ca48d28d8b7d56ea4fb8cd3a65c6ca452c55ab054cd";
/// The same for ARM. Nobody has run this one on a machine yet.
pub const ARCHIVE_ARM64: &str = "3d7f2cf798db0d50029af945a713cf0377b67a50d314b0ad3f4b0fe47970d7b6";
const PROGRAM_ARM64: &str = "87a699616204354d8b3af9e3df8d2da1bb3b60b76062c099a3bd914d4b3480fe";
/// Processor, its name in the file, and both checksums.
const SUMS: [(&str, &str, &str, &str); 2] = [
    ("x86_64", "x86_64", ARCHIVE_X86_64, PROGRAM_X86_64),
    ("aarch64", "arm64", ARCHIVE_ARM64, PROGRAM_ARM64),
];
const ETC: &str = "/etc/kermanich-backup-server";
const LIB: &str = "/usr/local/lib/kermanich-backup-server";
const USER: &str = "kermanich-backup";
const UNIT: &str = "kermanich-backup-server";
/// Only this machine reaches it: here logins are made.
const ADMIN: &str = "127.0.0.1:7444";
const DAY: u64 = 24 * 3_600_000;
/// The watcher looks at the disk so often, and counts at the latest after an hour.
const LOOK: Duration = Duration::from_secs(20);
/// It counts anew after this time at the latest, and earlier when counting is quick: one part in a hundred of the
/// time goes into it. So whoever has just made the first backup sees it.
const COUNT: Duration = Duration::from_secs(3600);
fn pause(took: Duration) -> Duration {
    (took * 100).clamp(Duration::from_secs(60), COUNT)
}
/// Each file counts for at least so much. ext4 has one entry for a file per 16 KiB of disk, so many tiny files
/// cannot use up the entries before the limit is reached.
const FILE: u64 = 16 << 10;
/// What the notes about good checks may take. They are a few bytes each week.
const NOTES: u64 = 64 << 20;
/// So long somebody can take a removal back, by the clock and by the number of our daily runs.
pub const GRACE_DAYS: u64 = 7;

/// `server.json`. Holds no secret.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Server {
    pub at: PathBuf,
    /// How the machines of the installation reach this one. The first is told to people.
    pub names: Vec<String>,
    pub port: u16,
    #[serde(default)]
    pub folders: Vec<Folder>,
    #[serde(default)]
    pub runs: Runs,
    /// End of the certificate, in milliseconds since 1970.
    #[serde(default)]
    pub until: u64,
}
/// The backups of one database, or of an installation with its volumes. It has a bucket of its own.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    pub name: String,
    /// So far its backups have to reach back.
    pub days: u64,
    /// Bytes that it may take, with all old versions.
    pub limit: u64,
    /// Somebody said that nothing may be written.
    #[serde(default)]
    pub stopped: bool,
    /// Why nothing may be written, as the watcher found it.
    #[serde(default)]
    pub closed: Option<String>,
    /// The notes about good checks take far too much room.
    #[serde(default)]
    pub notes_closed: bool,
    /// What somebody has removed, and what still can be taken back.
    #[serde(default)]
    pub leaving: Vec<Leaving>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Leaving {
    /// Below the folder. `None` is all of it, with both logins.
    pub path: Option<String>,
    pub since: u64,
}
impl Leaving {
    /// Days that are left. A clock that jumps ahead does not make them fewer than our runs say.
    fn days(&self, runs: &Runs, now: u64) -> u64 {
        let clock = (self.since + GRACE_DAYS * DAY).saturating_sub(now).div_ceil(DAY);
        clock.max(GRACE_DAYS.saturating_sub(runs.after(self.since)))
    }
}
impl Folder {
    fn goes(&self) -> bool {
        self.leaving.iter().any(|l| l.path.is_none())
    }
    fn told(&self, runs: &Runs, now: u64) -> Vec<String> {
        let one = |l: &Leaving| {
            let (what, more) = match &l.path {
                Some(p) => (p.as_str(), format!(" --path {p}")),
                None => ("everything", String::new()),
            };
            let days = l.days(runs, now);
            let name = &self.name;
            format!(
                "{what} goes for ever in {days} days. Take it back: kermanich backup-server keep {name}{more}"
            )
        };
        self.leaving.iter().map(one).collect()
    }
    fn login(&self) -> String {
        format!("{}-write", self.name)
    }
    fn reader(&self) -> String {
        format!("{}-read", self.name)
    }
    /// Why its login may write nothing.
    fn why(&self) -> Option<String> {
        if self.goes() {
            let keep = format!("`kermanich backup-server keep {}` on the backup server", self.name);
            return Some(format!("somebody is removing it, and {keep} takes that back"));
        }
        if self.stopped { Some("somebody stopped it".into()) } else { self.closed.clone() }
    }
    fn judge(&mut self, u: Used, disk: Disk) {
        self.closed = if disk.is_full() {
            Some("the disk of the backup server is almost full".into())
        } else if u.data >= self.limit {
            Some(format!("it holds {} of {}", gib(u.data), gib(self.limit)))
        } else {
            None
        };
        self.notes_closed = u.notes >= NOTES;
    }
}
/// `3.5 GiB`, `32.0 MiB`
pub fn gib(n: u64) -> String {
    let (unit, of) = if n >= 1 << 30 { ("GiB", 1u64 << 30) } else { ("MiB", 1 << 20) };
    format!("{:.1} {unit}", n as f64 / of as f64)
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Used {
    data: u64,
    notes: u64,
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct Disk {
    size: u64,
    free: u64,
    /// Entries for files that are left. Btrfs has no such number and says 0.
    files: u64,
}
impl Disk {
    /// At least so much was written since `then`, by the measure of the limits.
    fn since(self, then: Disk) -> u64 {
        let files = then.files.saturating_sub(self.files).saturating_mul(FILE);
        then.free.saturating_sub(self.free).max(files)
    }
    /// The last 5 % are for the server itself: to stop a login and to remove something it has to write.
    fn is_full(self) -> bool {
        self.free < self.size / 20
    }
}
/// What a `Secret` for `backup.to` needs.
pub struct Login {
    pub key: String,
    pub secret: Zeroizing<String>,
    pub ca: String,
}
/// What `clean` did in one folder.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Cleaned {
    pub at: u64,
    pub removed: u64,
    pub hidden: u64,
    /// Files whose content was changed, though nobody writes them twice.
    pub changed: u64,
    /// Why old versions stay.
    pub why: Option<String>,
}
/// Lies at `server/status` in each bucket, where its logins can read it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Status {
    /// When it was counted.
    pub at: u64,
    pub version: String,
    /// Bytes of the disk.
    pub size: u64,
    pub free: u64,
    /// Bytes of this folder, with all versions and with unfinished uploads.
    pub used: u64,
    pub limit: u64,
    /// Why nothing may be written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed: Option<String>,
    /// What goes soon, and how to take that back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub leaving: Vec<String>,
    /// The last look for versions that nobody needs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleaned: Option<Cleaned>,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}
fn at(name: &str) -> PathBuf {
    Path::new(ETC).join(name)
}
fn random() -> Result<Zeroizing<String>, Fault> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut b = Zeroizing::new([0u8; 32]);
    SystemRandom::new().fill(&mut *b).map_err(|_| fault("no random numbers"))?;
    Ok(Zeroizing::new(b.iter().map(|b| format!("{b:02x}")).collect()))
}
/// A name for a folder that means the same in a path, in a rule and in a login.
fn is_name(s: &str) -> bool {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    (1..=60).contains(&s.len()) && s.chars().all(plain) && !s.starts_with('-') && !s.ends_with('-')
}
/// Whoever changes `server.json` or the rights holds this. It ends with the process.
fn lock() -> Result<fs::File, Fault> {
    let p = "/run/kermanich-backup-server.lock";
    let f = fs::File::create(p).map_err(|e| fault(format!("{p}: {e}")))?;
    rustix::fs::flock(&f, rustix::fs::FlockOperation::LockExclusive)
        .map_err(|e| fault(format!("{p}: {e}")))?;
    Ok(f)
}

impl Server {
    /// `None` if there is none on this machine.
    pub fn read() -> Result<Option<Server>, Fault> {
        let p = at("server.json");
        let Some(b) = read_if_there(&p)? else { return Ok(None) };
        let s = serde_json::from_slice(&b).map_err(|e| fault(format!("{}: {e}", p.display())))?;
        Ok(Some(s))
    }
    fn store(&self) -> Result<(), Fault> {
        let text = serde_json::to_vec_pretty(self).map_err(|e| fault(e.to_string()))?;
        write(&at("server.json"), &text, "root", "root", 0o600).map(|_| ())
    }
    pub fn endpoint(&self) -> String {
        let name = self.names.first().map(String::as_str).unwrap_or_default();
        match name.parse::<IpAddr>() {
            Ok(IpAddr::V6(a)) => format!("https://[{a}]:{}", self.port),
            _ => format!("https://{name}:{}", self.port),
        }
    }
    fn authority() -> Result<String, Fault> {
        let p = at("authority.pem");
        let b = read_if_there(&p)?.ok_or_else(|| fault(format!("{} is missing", p.display())))?;
        String::from_utf8(b).map_err(|_| fault(format!("{} is damaged", p.display())))
    }
    /// Over the same way as everybody, so that a certificate that nobody accepts is seen here first.
    fn bucket(&self, name: &str) -> Result<Bucket, Fault> {
        let here = format!("https://127.0.0.1:{}", self.port);
        Bucket::new(name, &here, &at("root.credentials"), Some(Self::authority()?))
    }
    fn disk(&self) -> Result<Disk, Fault> {
        let d = rustix::fs::statvfs(&self.at).map_err(|e| fault(format!("{}: {e}", self.at.display())))?;
        Ok(Disk { size: d.f_blocks * d.f_frsize, free: d.f_bavail * d.f_frsize, files: d.f_favail })
    }
    fn find(&mut self, name: &str) -> Result<&mut Folder, Fault> {
        self.folders.iter_mut().find(|f| f.name == name).ok_or_else(|| {
            fault(format!("there is no {name}")).fix(format!("kermanich backup-server add {name} --limit …"))
        })
    }
    fn unit(&self) -> String {
        let (etc, d) = (ETC, self.at.display());
        format!(
            "# Written by `kermanich backup-server setup`.
[Unit]
Description=Backups of other machines (Versity S3 Gateway {VERSION})
After=network-online.target
Wants=network-online.target
RequiresMountsFor={d}
# A disk that is not mounted must not look like an empty one.
AssertPathExists={d}/objects

[Service]
User={USER}
Group={USER}
EnvironmentFile={etc}/root.env
ExecStart={LIB}/versitygw --port :{port} --admin-port {ADMIN} --cert {etc}/server.pem --key {etc}/server.key \\
  --iam-dir {d}/logins --quiet posix --versioning-dir {d}/versions --fsync {d}/objects
Restart=always
RestartSec=2
LimitNOFILE=65536
LimitCORE=0
NoNewPrivileges=yes
ProtectSystem=strict
ReadWritePaths={d}
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectControlGroups=yes
RestrictSUIDSGID=yes
CapabilityBoundingSet=

[Install]
WantedBy=multi-user.target
",
            port = self.port
        )
    }
}
const CLEAN: &str = "# Written by `kermanich backup-server setup`.
[Unit]
Description=Look at the backups of other machines and remove versions that nobody needs
After=kermanich-backup-server.service

[Service]
Type=oneshot
# systemd gives none, and our program looks for its settings there.
Environment=HOME=/root
ExecStart=/usr/local/lib/kermanich-backup-server/kermanich backup-server clean
TimeoutStartSec=6h
Nice=10
IOSchedulingClass=idle
LimitCORE=0
";
const TIMER: &str = "# Written by `kermanich backup-server setup`.
[Unit]
Description=Look at the backups of other machines once a day

[Timer]
OnCalendar=daily
Persistent=true
RandomizedDelaySec=1h

[Install]
WantedBy=timers.target
";

const WATCH: &str = "# Written by `kermanich backup-server setup`.
[Unit]
Description=Keep each login of the backup server within its limit
After=kermanich-backup-server.service

[Service]
Environment=HOME=/root
ExecStart=/usr/local/lib/kermanich-backup-server/kermanich backup-server watch
Restart=always
RestartSec=10
LimitCORE=0

[Install]
WantedBy=multi-user.target
";

/// Can be repeated. What is there and right stays, above all the keys and the files.
pub async fn setup(
    folder: &Path,
    disk: Option<&str>,
    names: Vec<String>,
    port: u16,
    from: Option<&Path>,
    new_disk: bool,
    say: &mut (dyn FnMut(String) + Send),
) -> Result<Server, Fault> {
    if !rustix::process::geteuid().is_root() {
        return Err(fault("this needs root").fix("sudo kermanich backup-server setup …"));
    }
    if Path::new(crate::units::LIB).join("kermanich-node").exists() {
        return Err(fault("this machine belongs to an installation. Its backups have to lie on another one"));
    }
    let _lock = lock()?;
    let old = Server::read()?;
    if names.is_empty() || names.iter().any(|n| !is_host(n)) {
        return Err(fault("--name <name or address> has to say how the other machines reach this one"));
    }
    let moved = |o: &Path, n: &Path| {
        fault(format!("the backups lie in {}, and not in {}", o.display(), n.display()))
            .fix(format!("systemctl stop {UNIT}, move the folder, and change `at` in {ETC}/server.json"))
    };
    // Before a disk is touched.
    if let (Some(_), Some(o)) = (disk, &old)
        && o.at != folder
    {
        return Err(moved(&o.at, folder));
    }
    if let Some(d) = disk
        && let Some(done) = crate::disk::for_backups(d, folder, new_disk)?
    {
        say(done);
    }
    let mut s = Server { at: fits(folder)?, names, port, folders: vec![], runs: Runs::default(), until: 0 };
    if let Some(o) = old {
        if o.at != s.at {
            return Err(moved(&o.at, &s.at));
        }
        let same = o.names == s.names;
        s = Server { until: if same { o.until } else { 0 }, folders: o.folders, runs: o.runs, ..s };
    }
    // A disk that is not mounted looks like a new one, and backups would go to the disk of the system.
    if !s.folders.is_empty() && !s.at.join("objects").exists() && !new_disk {
        let names: Vec<_> = s.folders.iter().map(|f| f.name.as_str()).collect();
        return Err(fault(format!(
            "{} is empty, but it should hold the backups of {}",
            s.at.display(),
            names.join(", ")
        ))
        .fix("mount the disk. If the old one is lost and this one is new, add --new-disk"));
    }
    let changed = program(from, say)?;
    if id_of("/etc/passwd", USER).is_none() {
        let args = ["--system", "--user-group", "--home-dir", "/nonexistent", "--shell", "/usr/sbin/nologin"];
        command(Command::new("useradd").args(args).arg(USER))?;
        say(format!("User {USER}"));
    }
    make_folder(Path::new(ETC), "root", USER, 0o750)?;
    for f in ["objects", "versions", "logins"] {
        let p = s.at.join(f);
        // The disk of another machine: there the user had another number. The folder itself comes last, so
        // after a cut this is done again.
        use std::os::unix::fs::MetadataExt as _;
        if fs::symlink_metadata(&p).is_ok_and(|m| Some(m.uid()) != id_of("/etc/passwd", USER)) {
            say(format!("The files in {} get the owner that they have on this machine", p.display()));
            command(Command::new("chown").args(["-R", "-h", &format!("{USER}:{USER}")]).arg(&p))?;
        }
        make_folder(&p, USER, USER, 0o700)?;
    }
    if read_if_there(&at("root.env"))?.is_none() {
        let secret = random()?;
        let env = Zeroizing::new(format!("ROOT_ACCESS_KEY=root\nROOT_SECRET_KEY={}\n", *secret));
        write(&at("root.env"), env.as_bytes(), "root", "root", 0o600)?;
    }
    // Made of the first one each time, so that a cut between both does no harm.
    let env = Zeroizing::new(read_if_there(&at("root.env"))?.unwrap_or_default());
    let secret = std::str::from_utf8(&env)
        .ok()
        .and_then(|t| t.lines().find_map(|l| l.strip_prefix("ROOT_SECRET_KEY=")));
    let secret =
        secret.filter(|s| s.len() == 64).ok_or_else(|| fault(format!("{ETC}/root.env is damaged")))?;
    let text = Zeroizing::new(format!("aws_access_key_id = root\naws_secret_access_key = {secret}\n"));
    write(&at("root.credentials"), text.as_bytes(), "root", "root", 0o600)?;
    certificate(&mut s)?;
    s.store()?;
    let units = [
        (format!("{UNIT}.service"), s.unit()),
        ("kermanich-backup-watch.service".to_owned(), WATCH.to_owned()),
        ("kermanich-backup-clean.service".to_owned(), CLEAN.to_owned()),
        ("kermanich-backup-clean.timer".to_owned(), TIMER.to_owned()),
    ];
    for (name, text) in units {
        write(&Path::new("/etc/systemd/system").join(name), text.as_bytes(), "root", "root", 0o644)?;
    }
    command(Command::new("systemctl").arg("daemon-reload"))?;
    command(Command::new("systemctl").args([
        "enable",
        "--quiet",
        UNIT,
        "kermanich-backup-watch",
        "kermanich-backup-clean.timer",
    ]))?;
    command(Command::new("systemctl").args(["restart", UNIT]))?;
    command(Command::new("systemctl").args(["start", "kermanich-backup-clean.timer"]))?;
    if let Err(why) = ready(&s).await {
        let (now, before) = (Path::new(LIB).join("versitygw"), Path::new(LIB).join(BEFORE));
        let Some(old) = read_if_there(&before)?.filter(|_| changed) else { return Err(why) };
        write(&now, &old, "root", "root", 0o755)?;
        command(Command::new("systemctl").args(["restart", UNIT]))?;
        ready(&s).await?;
        return Err(fault(format!(
            "version {VERSION} does not answer, so the one before runs again: {}",
            why.text
        ))
        .fix(format!("journalctl -u {UNIT} -n 100")));
    }
    let mut lost = vec![];
    for f in &s.folders {
        // Logins lie on the disk with the backups. A new disk has none, and there are no rights without them.
        for key in [f.login(), f.reader()] {
            let secret = random()?;
            let (admin, root) = (format!("http://{ADMIN}"), at("root.credentials"));
            if kermanich_backup::versions::new_account(&admin, &root, &key, &secret).await? {
                lost.push(key);
            }
        }
        rights(&s, f).await?;
    }
    if !lost.is_empty() {
        say(format!("These logins need a new secret, with `backup-server login`: {}", lost.join(", ")));
    }
    // The settings were lost, but not the disk.
    let known = |n: &str| s.folders.iter().any(|f| f.name == n);
    let there = fs::read_dir(s.at.join("objects")).map_err(|e| fault(format!("{}: {e}", s.at.display())))?;
    for n in there.filter_map(|e| e.ok()?.file_name().into_string().ok()).filter(|n| is_name(n) && !known(n))
    {
        say(format!(
            "There are backups of {n}, and its limit is not known: kermanich backup-server add {n} --limit …"
        ));
    }
    command(Command::new("systemctl").args(["restart", "kermanich-backup-watch"]))?;
    // A look that failed with the program before says nothing about this one.
    let _ = Command::new("systemctl").args(["reset-failed", "--quiet", "kermanich-backup-clean"]).status();
    // Long enough for one that ends at once.
    tokio::time::sleep(Duration::from_secs(3)).await;
    if let Some(why) = asleep(None, 0).first() {
        return Err(fault(why.clone()));
    }
    say(format!("It answers at {}, and keeps every version for at least {HIDDEN_DAYS} days", s.endpoint()));
    Ok(s)
}
fn is_host(s: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '.';
    s.parse::<IpAddr>().is_ok() || (!s.is_empty() && s.len() < 254 && s.chars().all(plain))
}
/// Waits until it answers and takes our own login.
async fn ready(s: &Server) -> Result<(), Fault> {
    let socket = std::net::SocketAddr::from(([127, 0, 0, 1], s.port));
    for _ in 0..60 {
        if tokio::net::TcpStream::connect(socket).await.is_ok() {
            return s.bucket("nothing")?.answers().await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    Err(fault("the server does not answer").fix(format!("journalctl -u {UNIT} -n 50")))
}
/// Bucket, versions and the table of rights of one folder.
async fn rights(s: &Server, f: &Folder) -> Result<(), Fault> {
    let b = s.bucket(&f.name)?;
    b.make().await?;
    let (login, reader) = (f.login(), f.reader());
    let write = f.why().is_none();
    b.allow(&Rights { login: &login, reader: &reader, write, note: !f.notes_closed }).await
}

/// The folder has to be there: a wrong path would fill the disk of the system, and nobody would notice.
fn fits(folder: &Path) -> Result<PathBuf, Fault> {
    let path = folder.canonicalize().map_err(|e| {
        fault(format!("{}: {e}", folder.display()))
            .fix("make the folder, on the disk that is meant for backups")
    })?;
    let text = path.to_str().unwrap_or("");
    let plain = |c: char| c.is_ascii_alphanumeric() || "/-_.".contains(c);
    if text.len() < 2 || !text.chars().all(plain) {
        return Err(fault(format!("{}: only letters, digits and - _ . / are possible", path.display())));
    }
    let bad = |what: &str, e: rustix::io::Errno| fault(format!("{}: {what}: {e}", path.display()));
    let kind = rustix::fs::statfs(&path).map_err(|e| bad("cannot be looked at", e))?.f_type;
    if !LOCAL.contains(&(kind as i64)) {
        return Err(fault(format!("{} is no local disk with ext4, XFS, Btrfs or ZFS", path.display()))
            .fix("shares of the network are not tested yet. Run this on the machine that has the disk"));
    }
    // The server keeps the numbers of versions in such attributes.
    let probe = path.join(".kermanich-probe");
    fs::write(&probe, b"").map_err(|e| fault(format!("{}: {e}", probe.display())))?;
    let set = rustix::fs::setxattr(&probe, "user.kermanich", b"1", rustix::fs::XattrFlags::empty());
    let _ = fs::remove_file(&probe);
    set.map_err(|e| bad("extended attributes do not work here", e))?;
    Ok(path)
}
/// ext4, XFS, Btrfs, ZFS.
const LOCAL: [i64; 4] = [0xEF53, 0x5846_5342, 0x9123_683E, 0x2FC1_2FC1];

/// The S3 program that ran before an update.
const BEFORE: &str = "versitygw.before";
const PUBLIC: &str = "/etc/ssl/certs/ca-certificates.crt";
/// The name of the archive that `setup` needs on this machine. `None`: this program is there already.
pub fn needs() -> Result<Option<String>, Fault> {
    let Some((_, arch, _, wanted)) = SUMS.into_iter().find(|s| s.0 == std::env::consts::ARCH) else {
        return Ok(None);
    };
    let there = read_if_there(&Path::new(LIB).join("versitygw"))?.is_some_and(|b| sha256(&b) == wanted);
    Ok((!there).then(|| format!("versitygw_v{VERSION}_Linux_{arch}.tar.gz")))
}
/// The S3 program, and ourselves for the timer. Returns whether another S3 program was there.
fn program(from: Option<&Path>, say: &mut (dyn FnMut(String) + Send)) -> Result<bool, Fault> {
    let cpu = std::env::consts::ARCH;
    let Some((_, arch, archive, wanted)) = SUMS.into_iter().find(|s| s.0 == cpu) else {
        return Err(fault(format!("there is no backup server for the processor type {cpu} yet")));
    };
    make_folder(Path::new(LIB), "root", "root", 0o755)?;
    let me =
        std::env::current_exe().and_then(fs::read).map_err(|e| fault(format!("our own program: {e}")))?;
    write(&Path::new(LIB).join("kermanich"), &me, "root", "root", 0o755)?;
    // So that `sudo kermanich` finds it, wherever this one lies.
    let link = Path::new("/usr/local/bin/kermanich");
    if fs::symlink_metadata(link).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        std::os::unix::fs::symlink(Path::new(LIB).join("kermanich"), link)
            .map_err(|e| fault(format!("{}: {e}", link.display())))?;
    }
    let to = Path::new(LIB).join("versitygw");
    let old = read_if_there(&to)?;
    if old.as_ref().is_some_and(|b| sha256(b) == wanted) {
        return Ok(false);
    }
    let name = format!("versitygw_v{VERSION}_Linux_{arch}");
    let work = Path::new(LIB).join("new");
    let _ = fs::remove_dir_all(&work);
    make_folder(&work, "root", "root", 0o700)?;
    let r = (|| {
        let archive_at =
            |f: &Path| if f.is_file() { f.to_path_buf() } else { f.join(format!("{name}.tar.gz")) };
        let got = match from.map(archive_at).filter(|f| f.exists()) {
            Some(f) => f,
            None => {
                // A Debian with only what has to be there has neither.
                if !Path::new("/usr/bin/curl").exists() || !Path::new(PUBLIC).exists() {
                    say("Installing curl and ca-certificates".into());
                    let apt = |args: &[&str]| {
                        let mut c = Command::new("apt-get");
                        command(c.env("DEBIAN_FRONTEND", "noninteractive").arg("-qq").args(args))
                    };
                    apt(&["update"])?;
                    apt(&["install", "-y", "curl", "ca-certificates"])?;
                }
                say(format!("Downloading Versity S3 Gateway {VERSION}"));
                let url = format!(
                    "https://github.com/versity/versitygw/releases/download/v{VERSION}/{name}.tar.gz"
                );
                let to = work.join("got.tar.gz");
                let args =
                    ["-fsSL", "--proto", "=https", "--retry", "3", "--connect-timeout", "20", "--max-time"];
                command(Command::new("curl").arg("-q").args(args).arg("600").arg("-o").arg(&to).arg(url))?;
                to
            }
        };
        let bytes = fs::read(&got).map_err(|e| fault(format!("{}: {e}", got.display())))?;
        if sha256(&bytes) != archive {
            return Err(fault(format!("{} does not have the checksum that we expect", got.display())));
        }
        // The checked bytes are unpacked, not whatever is in the file now.
        let checked = work.join("checked.tar.gz");
        write(&checked, &bytes, "root", "root", 0o600)?;
        let inside = [format!("{name}/versitygw"), format!("{name}/LICENSE"), format!("{name}/NOTICE")];
        command(
            Command::new("tar")
                .arg("-xzf")
                .arg(&checked)
                .arg("-C")
                .arg(&work)
                .arg("--no-same-owner")
                .args(&inside),
        )?;
        let read =
            |p: &str| fs::read(work.join(p)).map_err(|e| fault(format!("the archive has no {p}: {e}")));
        let program = read(&inside[0])?;
        if sha256(&program) != wanted {
            return Err(fault("the program in the archive does not have the checksum that we expect"));
        }
        for (p, n) in inside[1..].iter().zip(["LICENSE.versitygw", "NOTICE.versitygw"]) {
            write(&Path::new(LIB).join(n), &read(p)?, "root", "root", 0o644)?;
        }
        if let Some(b) = &old {
            write(&Path::new(LIB).join(BEFORE), b, "root", "root", 0o755)?;
        }
        write(&to, &program, "root", "root", 0o755)
    })();
    let _ = fs::remove_dir_all(&work);
    r?;
    say(format!("Versity S3 Gateway {VERSION}, checksum verified"));
    Ok(old.is_some())
}

/// The authority stays for ever: every login carries it. The certificate is made anew when names change or its
/// end comes near.
fn certificate(s: &mut Server) -> Result<bool, Fault> {
    use rcgen::*;
    const YEAR: u64 = 365 * DAY;
    let odd = |e: rcgen::Error| fault(format!("no certificate can be made: {e}"));
    let there = read_if_there(&at("server.pem"))?.is_some() && read_if_there(&at("server.key"))?.is_some();
    if there && s.until > now() + 60 * DAY {
        // On another machine the group has another number.
        for f in ["server.pem", "server.key"] {
            own(&at(f), "root", USER, 0o640)?;
        }
        return Ok(false);
    }
    let day = |time: u64| date_time_ymd(1970, 1, 1) + Duration::from_millis(time);
    let mut ca = CertificateParams::default();
    ca.distinguished_name.push(DnType::CommonName, "kermanich backup server");
    ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    // Fixed, because the certificate below names its authority by all of this.
    (ca.not_before, ca.not_after) = (date_time_ymd(2026, 1, 1), date_time_ymd(2076, 1, 1));
    let key = match read_if_there(&at("authority.key"))? {
        Some(b) => {
            let b = Zeroizing::new(String::from_utf8(b).map_err(|_| fault("authority.key is damaged"))?);
            KeyPair::from_pem(&b).map_err(|_| fault(format!("{ETC}/authority.key is damaged")))?
        }
        // The certificate without its key: a new key would lock everybody out who has a login.
        None if read_if_there(&at("authority.pem"))?.is_some() => {
            return Err(fault(format!("{ETC}/authority.key is missing"))
                .fix("get it back from a copy of this folder"));
        }
        None => {
            let k = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(odd)?;
            write(&at("authority.key"), Zeroizing::new(k.serialize_pem()).as_bytes(), "root", "root", 0o600)?;
            k
        }
    };
    if read_if_there(&at("authority.pem"))?.is_none() {
        let pem = ca.self_signed(&key).map_err(odd)?.pem();
        write(&at("authority.pem"), pem.as_bytes(), "root", "root", 0o644)?;
    }
    // Our own look at it goes over 127.0.0.1.
    let mut names = s.names.clone();
    names.extend(["127.0.0.1".to_owned(), "localhost".to_owned()]);
    names.dedup();
    let mut leaf = CertificateParams::new(names).map_err(odd)?;
    leaf.distinguished_name = DistinguishedName::new();
    leaf.distinguished_name.push(DnType::CommonName, s.names[0].clone());
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    leaf.use_authority_key_identifier_extension = true;
    let until = now() + 2 * YEAR;
    // Not from today: if the clock is ahead now, nobody could get in once it is right again.
    (leaf.not_before, leaf.not_after) = (ca.not_before, day(until));
    let own = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(odd)?;
    let pem = leaf.signed_by(&own, &Issuer::from_params(&ca, &key)).map_err(odd)?.pem();
    write(&at("server.key"), Zeroizing::new(own.serialize_pem()).as_bytes(), "root", USER, 0o640)?;
    write(&at("server.pem"), pem.as_bytes(), "root", USER, 0o640)?;
    s.until = until - DAY;
    Ok(true)
}

/// A folder and two logins for it. Their secrets come from [`login`]. Repeated, it changes days and limit.
pub async fn add(name: &str, days: u64, limit: Option<u64>) -> Result<(), Fault> {
    let guard = lock()?;
    let mut s = Server::read()?.ok_or_else(none)?;
    // The name of a bucket has at least three characters.
    if !is_name(name) || name.len() < 3 {
        return Err(fault(format!("`{name}`: 3 to 60 small letters, digits and `-`")));
    }
    let there = s.folders.iter().position(|f| f.name == name);
    if there.is_some_and(|n| s.folders[n].goes()) {
        return Err(
            fault(format!("somebody is removing {name}")).fix(format!("kermanich backup-server keep {name}"))
        );
    }
    let limit = limit.or(there.map(|n| s.folders[n].limit)).filter(|l| *l > 0).ok_or_else(|| {
        fault("--limit <size> has to say how much room these backups may take")
            .fix("think of all backups of the last 45 days: what is deleted stays for at least 30 days")
    })?;
    let (all, disk) = (others(&s, name).saturating_add(limit), s.disk()?);
    if all > disk.size / 10 * 9 {
        return Err(fault(format!(
            "all limits together would be {}, and the disk has {}. More than 90 % is not possible, or one login \
             could stop the backups of the others",
            gib(all),
            gib(disk.size)
        )));
    }
    let n = there.unwrap_or(s.folders.len());
    if there.is_none() {
        let new = Folder { name: name.into(), days, limit, ..Folder::default() };
        s.bucket(name)?.make().await?;
        // The server refuses rules for logins that it does not know.
        for key in [new.login(), new.reader()] {
            account(&key, &random()?).await?;
        }
        s.folders.push(new);
    }
    (s.folders[n].days, s.folders[n].limit) = (days, limit);
    s.store()?;
    rights(&s, &s.folders[n]).await?;
    drop(guard);
    count(&mut |_| ()).await.map(|_| ())
}
fn others(s: &Server, name: &str) -> u64 {
    s.folders.iter().filter(|f| f.name != name).fold(0, |n, f| n.saturating_add(f.limit))
}
/// Takes the right to write from a login, or gives it back. Reading and restores go on.
pub async fn stop(name: &str, stopped: bool) -> Result<(), Fault> {
    let _lock = lock()?;
    let mut s = Server::read()?.ok_or_else(none)?;
    s.find(name)?.stopped = stopped;
    s.store()?;
    rights(&s, s.folders.iter().find(|f| f.name == name).ok_or_else(none)?).await
}
/// Marks a folder with its logins, or what lies below `path`, as removed. The daily look deletes it after
/// [`GRACE_DAYS`], or this does with `at_once`. `confirm` has to name it, or this only tells what would go.
pub async fn remove(
    name: &str,
    path: Option<&str>,
    confirm: Option<&str>,
    at_once: bool,
) -> Result<String, Fault> {
    let guard = lock()?;
    let mut s = Server::read()?.ok_or_else(none)?;
    s.find(name)?;
    let part = |p: &str| !p.is_empty() && p != "." && p != "..";
    if path.is_some_and(|p| !p.split('/').all(part)) {
        return Err(fault("--path is a folder below this one, without a slash at the begin or the end"));
    }
    let b = s.bucket(name)?;
    let (all, uploads) = lies(&b, path).await?;
    if all.is_empty() && uploads.is_empty() && path.is_some() {
        return Err(fault("nothing lies there"));
    }
    let size = all.iter().fold(0, |n, v| n + v.size) + uploads.iter().fold(0, |n, u| n + u.size);
    let what = path.map_or_else(|| name.to_owned(), |p| format!("{name}/{p}"));
    let held = format!("{} versions with {}", all.len(), gib(size));
    let more = path.map_or(String::new(), |p| format!(" --path {p}"));
    if confirm != Some(what.as_str()) {
        let found = histories(&all, &owners(&b).await?, now());
        let lives: Vec<_> = found.iter().filter(|h| h.lives).map(|h| h.name.as_str()).collect();
        let lives = match lives[..] {
            [] => String::new(),
            _ => {
                format!("\nWRITTEN IN THE LAST DAY: {}. So this is probably the wrong one", lives.join(", "))
            }
        };
        let lines: String = found.iter().take(50).map(|h| format!("\n  {}", h.line)).collect();
        return Err(fault(format!("{what} holds {held}{lines}{lives}")).fix(format!(
            "to remove it: kermanich backup-server remove {name}{more} --confirm {what}\nIt can be taken back for \
             {GRACE_DAYS} days. With --now it is gone at once, and nothing brings it back"
        )));
    }
    if at_once {
        destroy(&mut s, name, path).await?;
        drop(guard);
        // The login may be below its limit again.
        count(&mut |_| ()).await?;
        return Ok(format!("Removed: {held}"));
    }
    let f = s.find(name)?;
    if !f.leaving.iter().any(|l| l.path.as_deref() == path) {
        f.leaving.push(Leaving { path: path.map(str::to_owned), since: now() });
    }
    let f = f.clone();
    s.store()?;
    rights(&s, &f).await?;
    let stop = if path.is_none() { "Its login may write nothing more. " } else { "" };
    Ok(format!(
        "{stop}{what} goes for ever in {GRACE_DAYS} days: {held}\nTake it back: kermanich backup-server keep {name}{more}"
    ))
}
/// Takes a removal back.
pub async fn keep(name: &str, path: Option<&str>) -> Result<(), Fault> {
    let _lock = lock()?;
    let mut s = Server::read()?.ok_or_else(none)?;
    let f = s.find(name)?;
    let before = f.leaving.len();
    f.leaving.retain(|l| l.path.as_deref() != path);
    if f.leaving.len() == before {
        let others: Vec<_> = f.leaving.iter().map(|l| l.path.as_deref().unwrap_or("all of it")).collect();
        let others = if others.is_empty() { "nothing".into() } else { others.join(", ") };
        return Err(fault(format!("nobody is removing that. Of {name} goes: {others}")));
    }
    let f = f.clone();
    s.store()?;
    rights(&s, &f).await
}
/// All versions and unfinished uploads, or those below a path.
async fn lies(b: &Bucket, path: Option<&str>) -> Result<(Vec<Version>, Vec<Upload>), Fault> {
    let below = path.map(|p| format!("{DATA}/{p}/"));
    let all = b.versions(below.as_deref().unwrap_or_default()).await?;
    let mut uploads = b.uploads().await?;
    uploads.retain(|u| below.as_ref().is_none_or(|p| u.key.starts_with(p)));
    Ok((all, uploads))
}
/// Deletes for ever. The caller holds the lock.
async fn destroy(s: &mut Server, name: &str, path: Option<&str>) -> Result<(), Fault> {
    let b = s.bucket(name)?;
    if path.is_none() {
        let f = s.find(name)?;
        f.stopped = true;
        let f = f.clone();
        s.store()?;
        rights(s, &f).await?;
    }
    // After that, so that nothing comes behind it.
    let (mut all, uploads) = lies(&b, path).await?;
    if let Some(p) = path {
        let note = format!("good/{DATA}/{p}");
        let of = |v: &Version| v.key.strip_prefix(&note).is_some_and(|r| r.is_empty() || r.starts_with('/'));
        all.extend(b.versions(&note).await?.into_iter().filter(of));
    }
    for u in &uploads {
        b.give_up(u).await?;
    }
    // The oldest first: without its newest version the server would put the one before in its place, and that
    // needs room.
    b.remove_all(&all.iter().rev().collect::<Vec<_>>()).await?;
    if path.is_none() {
        b.unmake().await?;
        let f = s.find(name)?.clone();
        for key in [f.login(), f.reader()] {
            kermanich_backup::versions::no_account(&format!("http://{ADMIN}"), &at("root.credentials"), &key)
                .await?;
        }
        s.folders.retain(|f| f.name != name);
    } else {
        s.find(name)?.leaving.retain(|l| l.path.as_deref() != path);
    }
    s.store()
}
/// Deletes what was removed long enough ago. Returns whether the folder itself is gone.
async fn leave(name: &str, now: u64, say: &mut (dyn FnMut(String) + Send)) -> Result<bool, Fault> {
    let _lock = lock()?;
    // Somebody may have taken it back a moment ago.
    let mut s = Server::read()?.ok_or_else(none)?;
    let Ok(f) = s.find(name) else { return Ok(true) };
    let mut all = f.leaving.clone();
    all.retain(|l| l.days(&s.runs, now) == 0);
    all.sort_by_key(|l| l.path.is_some());
    for l in all {
        let path = l.path.as_deref();
        let what = path.unwrap_or("all of it");
        if path.is_some() {
            let (there, _) = lies(&s.bucket(name)?, path).await?;
            if there.iter().any(|v| v.made + DAY > now) {
                say(format!("{name}: {what} stays, because somebody wrote there in the last day"));
                continue;
            }
        }
        destroy(&mut s, name, path).await?;
        say(format!("{name}: {what} is gone, {GRACE_DAYS} days after somebody removed it"));
        if path.is_none() {
            return Ok(true);
        }
    }
    Ok(false)
}
/// A new secret for one of both logins. The one before ends with it.
pub async fn login(name: &str, reader: bool) -> Result<Login, Fault> {
    let mut s = Server::read()?.ok_or_else(none)?;
    let f = s.find(name)?;
    let key = if reader { f.reader() } else { f.login() };
    let secret = random()?;
    account(&key, &secret).await?;
    Ok(Login { key, secret, ca: Server::authority()? })
}
fn none() -> Fault {
    fault("there is no backup server on this machine")
        .fix("kermanich backup-server setup --at <folder> --name …")
}
/// Makes the login, or gives it another secret: after a cut the first of both may be there already.
async fn account(key: &str, secret: &str) -> Result<(), Fault> {
    let at = format!("http://{ADMIN}");
    kermanich_backup::versions::account(&at, &self::at("root.credentials"), key, secret).await
}

/// Every database has a folder of its own, `postgres/<ID>`, and another one with each new key.
struct History {
    name: String,
    line: String,
    /// Something was written there in the last day.
    lives: bool,
}
fn histories(all: &[Version], owners: &BTreeMap<String, String>, now: u64) -> Vec<History> {
    let mut found: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    for v in all {
        let mut parts = v.key.split('/');
        if let (Some(DATA), Some(a), Some(b), Some(_)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        {
            let (size, newest) = found.entry(format!("{a}/{b}")).or_default();
            (*size, *newest) = (*size + v.size, v.made.max(*newest));
        }
    }
    let one = |(p, (size, newest)): (String, (u64, u64))| {
        let of = owners.get(&p).map_or(String::new(), |o| format!(" of {o}"));
        let line = format!("--path {p}{of}: {}, the newest of {}", gib(size), moment(newest));
        History { name: format!("{p}{of}"), line, lives: newest + DAY > now }
    };
    found.into_iter().map(one).collect()
}
/// Which database a folder belongs to, as its weekly test wrote it. Only for people: a thief could write here
/// what they like.
async fn owners(b: &Bucket) -> Result<BTreeMap<String, String>, Fault> {
    let (mut all, start) = (BTreeMap::new(), format!("good/{DATA}/"));
    for key in b.names(&start).await? {
        let path: Vec<&str> = key[start.len()..].splitn(3, '/').take(2).collect();
        let note = b.read(&key).await?.and_then(|n| serde_json::from_slice::<Note>(&n).ok());
        if let Some(of) = note.and_then(|n| n.of) {
            let plain = |c: &char| c.is_ascii_alphanumeric() || "/-_. ".contains(*c);
            all.insert(path.join("/"), of.chars().filter(plain).take(100).collect());
        }
    }
    Ok(all)
}
/// What lies in one bucket. Unfinished uploads count: no list of files shows them.
async fn used(b: &Bucket) -> Result<Used, Fault> {
    let all = b.versions("").await?;
    Ok(room_of(all.iter(), &b.uploads().await?))
}
fn room_of<'a>(all: impl Iterator<Item = &'a Version>, begun: &[Upload]) -> Used {
    let more = |n: u64, size: u64| n.saturating_add(size.max(FILE));
    let mut u = Used { data: begun.iter().fold(0, |n, u| more(n, u.size)), notes: 0 };
    for v in all {
        if v.key.starts_with("data/") {
            u.data = more(u.data, v.size);
        } else if v.key.starts_with("good/") {
            u.notes = more(u.notes, v.size);
        }
    }
    u
}
/// Counts every folder, takes the right to write from those above their limit and gives it back to those below.
/// The result is the least that one of them may still write, and the folders that were counted.
pub async fn count(say: &mut (dyn FnMut(String) + Send)) -> Result<(u64, Vec<Folder>), Fault> {
    let s = Server::read()?.ok_or_else(none)?;
    let mut found = vec![];
    for f in &s.folders {
        // One that cannot be counted stays as it is, and does not keep the others from being counted.
        match used(&s.bucket(&f.name)?).await {
            Ok(u) => found.push((f.name.clone(), u)),
            Err(e) => say(format!("{} cannot be counted: {}", f.name, e.text)),
        }
    }
    let _lock = lock()?;
    let mut s = Server::read()?.ok_or_else(none)?;
    let (disk, mut room) = (s.disk()?, u64::MAX);
    for (name, u) in &found {
        let Ok(f) = s.find(name) else { continue };
        let before = f.clone();
        f.judge(*u, disk);
        if f.why().is_none() {
            // Not smaller, or somebody just below the limit would be counted all the time.
            room = room.min((f.limit - u.data).max(f.limit / 100));
        }
        let f = f.clone();
        if f != before {
            say(match f.why() {
                Some(why) => format!("{name} may not write: {why}"),
                None => format!("{name} may write"),
            });
        }
        // Each time, also when nothing seems to have changed: whoever stopped it may have been cut off between
        // writing that down and doing it. One that fails does not keep the others from being stopped.
        match rights(&s, &f).await {
            Ok(()) if f != before => s.store()?,
            Ok(()) => {}
            Err(e) => {
                say(format!("{name}: its rights cannot be changed: {}", e.text));
                *s.find(name)? = before;
                room = 0;
            }
        }
    }
    let mut counted = vec![];
    for (name, u) in found {
        if let Ok(f) = s.find(&name) {
            let f = f.clone();
            counted.push(f.clone());
            if let Err(e) = publish(&s, &f, u, disk, None).await {
                say(format!("{name}: the status cannot be written: {}", e.text));
            }
        }
    }
    Ok((room, counted))
}
async fn publish(s: &Server, f: &Folder, u: Used, disk: Disk, cleaned: Option<Cleaned>) -> Result<(), Fault> {
    let b = s.bucket(&f.name)?;
    let old = b.read(STATUS).await?.and_then(|b| serde_json::from_slice::<Status>(&b).ok());
    let status = Status {
        at: now(),
        version: VERSION.into(),
        size: disk.size,
        free: disk.free,
        used: u.data,
        limit: f.limit,
        closed: f.why(),
        leaving: f.told(&s.runs, now()),
        cleaned: cleaned.or_else(|| old.and_then(|o| o.cleaned)),
    };
    b.write(STATUS, serde_json::to_string(&status).map_err(|e| fault(e.to_string()))?).await?;
    // Nobody needs an older one, and this is written every hour.
    for v in b.versions(STATUS).await?.iter().filter(|v| v.key == STATUS && !v.latest) {
        b.remove(v).await?;
    }
    Ok(())
}
const STATUS: &str = "server/status";
/// What does not run although it should. Without the watcher there are no limits, and without the timer nothing
/// is ever removed. `cleaned` is the last look of the timer.
pub fn asleep(cleaned: Option<u64>, now: u64) -> Vec<String> {
    let is = |word: &str, unit: &str| {
        Command::new("systemctl").args([word, "--quiet", unit]).status().is_ok_and(|s| s.success())
    };
    let mut all = vec![];
    for (unit, what) in [
        (UNIT, "the S3 program does not run"),
        ("kermanich-backup-watch", "the watcher does not run, so no limit is kept"),
        ("kermanich-backup-clean.timer", "the daily timer is off, so nothing is removed"),
    ] {
        // A service that ends and is started again and again is `activating`.
        if !is("is-active", unit) {
            all.push(format!("{what}: journalctl -u {unit} -n 50"));
        }
    }
    let unit = "kermanich-backup-clean";
    if is("is-failed", unit) || cleaned.is_some_and(|t| t + 3 * DAY < now) {
        all.push(format!("the daily look at the versions does not work: journalctl -u {unit} -n 50"));
    }
    all
}
/// Runs all the time. Counting reads the whole list, so it does that only when the disk got so much fuller that
/// a folder may have reached its limit.
pub async fn watch(say: &mut (dyn FnMut(String) + Send)) -> Result<(), Fault> {
    struct Last {
        at: std::time::Instant,
        pause: Duration,
        disk: Disk,
        room: u64,
        /// A new folder or another limit makes the room that was counted worthless.
        folders: Vec<Folder>,
    }
    let mut last: Option<Last> = None;
    loop {
        let s = Server::read()?.ok_or_else(none)?;
        let disk = s.disk()?;
        let due = last.as_ref().is_none_or(|l| {
            l.at.elapsed() > l.pause
                || disk.since(l.disk) >= l.room
                || l.disk.is_full() != disk.is_full()
                || l.folders != s.folders
        });
        if due {
            let begin = std::time::Instant::now();
            last = match count(say).await {
                // One that came meanwhile is not among them, so the next look counts again.
                Ok((room, folders)) => {
                    let at = std::time::Instant::now();
                    Some(Last { at, pause: pause(at - begin), disk, room, folders })
                }
                Err(e) => {
                    say(e.text);
                    None
                }
            };
        } else if let Some(l) = &mut last {
            // Room that was made in the meantime must not hide what is written after it.
            (l.disk.free, l.disk.files) = (l.disk.free.max(disk.free), l.disk.files.max(disk.files));
        }
        tokio::time::sleep(LOOK).await;
    }
}

/// Once a day. Removes what nobody needs.
pub async fn clean(say: &mut (dyn FnMut(String) + Send)) -> Result<(), Fault> {
    let guard = lock()?;
    let mut s = Server::read()?.ok_or_else(none)?;
    if certificate(&mut s)? {
        s.store()?;
        command(Command::new("systemctl").args(["restart", UNIT]))?;
        say("The certificate was made anew. The logins stay as they are".into());
    }
    ready(&s).await?;
    let now = now();
    s.runs.add(now);
    s.store()?;
    // It may take hours, and others must be able to stop a login meanwhile.
    drop(guard);
    for f in &s.folders {
        match leave(&f.name, now, say).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(e) => say(format!("{}: what was removed is still there: {}", f.name, e.text)),
        }
        let (b, mut c) = (s.bucket(&f.name)?, Cleaned { at: now, ..Cleaned::default() });
        // One folder that cannot be read does not keep the others from being looked at.
        let u = match one(&b, f, &s.runs, now, &mut c).await {
            Ok(u) => Ok(u),
            Err(e) => {
                c.why = Some(e.text);
                used(&b).await
            }
        };
        say(match &c.why {
            Some(w) => format!("{}: {} removed. Old versions stay: {w}", f.name, c.removed),
            None => format!("{}: {} removed", f.name, c.removed),
        });
        let _lock = lock()?;
        let s = Server::read()?.ok_or_else(none)?;
        let Some(f) = s.folders.iter().find(|n| n.name == f.name) else { continue };
        let told = async { publish(&s, f, u?, s.disk()?, Some(c)).await };
        if let Err(e) = told.await {
            say(format!("{}: the status cannot be written: {}", f.name, e.text));
        }
    }
    // The folders as they were when this began are in the status now, so once more.
    count(say).await.map(|_| ())
}
async fn one(b: &Bucket, f: &Folder, runs: &Runs, now: u64, c: &mut Cleaned) -> Result<Used, Fault> {
    let mut begun = b.uploads().await?;
    // pgBackRest and restic never go on with an upload after a break.
    for u in begun.extract_if(.., |u| u.made + 2 * DAY < now) {
        b.give_up(&u).await?;
    }
    // Once for everything below: with 200,000 files a list takes the server half a minute. Before the notes are
    // read, so that a note never speaks for less than what stands here.
    let mut rest = b.versions("").await?;
    let (mut left, mut hidden) = (Used::default(), 0);
    let good = format!("good/{DATA}/");
    let mut paths: Vec<String> =
        b.names(&good).await?.iter().filter_map(|n| n.strip_prefix("good/").map(str::to_owned)).collect();
    // A note for a folder around another repository would speak for that one as well.
    let around =
        |p: &String| paths.iter().any(|q| q.strip_prefix(p.as_str()).is_some_and(|r| r.starts_with('/')));
    let wide: Vec<String> = paths.iter().filter(|p| around(p)).cloned().collect();
    if let Some(p) = wide.first() {
        c.why = Some(format!("the note for {p} is about more than one repository"));
    }
    paths.retain(|p| !wide.contains(p));
    if paths.is_empty() && wide.is_empty() {
        c.why = Some("no check has been good yet".into());
    }
    let mut odd = 0;
    for p in &paths {
        let below = format!("{p}/");
        let all: Vec<Version> = rest.extract_if(.., |v| v.key.starts_with(&below)).collect();
        let mut gone = std::collections::HashSet::new();
        let note = b.read(&format!("good/{p}")).await?;
        let note: Option<Note> = note.and_then(|n| serde_json::from_slice(&n).ok());
        match may_go(&all, p, f.days, note.as_ref(), runs, now) {
            Err(why) => c.why = Some(format!("{p}: {why}")),
            Ok(found) => {
                odd += found.odd.len() as u64;
                b.remove_all(&found.go).await?;
                c.removed += found.go.len() as u64;
                gone.extend(found.go.iter().map(|v| (v.key.clone(), v.id.clone())));
            }
        }
        let stays: Vec<&Version> =
            all.iter().filter(|v| !gone.contains(&(v.key.clone(), v.id.clone()))).collect();
        hidden += stays.iter().filter(|v| !v.latest).count();
        let u = room_of(stays.into_iter(), &[]);
        left = Used { data: left.data.saturating_add(u.data), notes: 0 };
    }
    // The others have their note, and this one would be silent about why it grows.
    let bare = rest.iter().find(|v| v.key.starts_with(&format!("{DATA}/")) && !v.latest);
    if let (None, Some(v)) = (&c.why, bare) {
        let place = v.key.rsplit_once('/').map_or("", |k| k.0);
        c.why = Some(format!("no check has been good yet for {place}"));
    }
    c.changed = odd;
    c.hidden = (hidden + rest.iter().filter(|v| v.key.starts_with("data/") && !v.latest).count()) as u64;
    let u = room_of(rest.iter(), &begun);
    Ok(Used { data: left.data.saturating_add(u.data), notes: u.notes })
}
/// Every folder with its last status. How full the disk is and who is stopped is read now.
pub async fn status() -> Result<(Server, Vec<(String, Option<Status>)>), Fault> {
    let s = Server::read()?.ok_or_else(none)?;
    let (mut all, disk) = (vec![], s.disk()?);
    for f in &s.folders {
        let b = s.bucket(&f.name)?.read(STATUS).await?;
        let last = b.map(|b| serde_json::from_slice(&b).map_err(|e| fault(format!("{}: {e}", f.name))));
        let mut last: Option<Status> = last.transpose()?;
        if let Some(l) = &mut last {
            (l.size, l.free, l.limit, l.closed) = (disk.size, disk.free, f.limit, f.why());
            l.leaving = f.told(&s.runs, now());
        }
        all.push((f.name.clone(), last));
    }
    Ok((s, all))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_mean_one_thing() {
        for good in ["orders", "shop-orders-2"] {
            assert!(is_name(good), "{good}");
        }
        for bad in ["", "a/b", "../x", "A", "a*", "-a", "a-", "a b", "a\n"] {
            assert!(!is_name(bad), "{bad:?}");
        }
        assert!(is_host("backup.example.com") && is_host("2001:db8::5") && !is_host("a b") && !is_host(""));
    }
    #[test]
    fn addresses_with_colons_get_brackets() {
        let names = vec!["2001:db8::5".into()];
        let s =
            Server { at: "/b".into(), names, port: 7443, folders: vec![], runs: Runs::default(), until: 0 };
        assert_eq!(s.endpoint(), "https://[2001:db8::5]:7443");
        assert!(s.unit().contains("--fsync /b/objects"));
    }
    #[test]
    fn above_its_limit_only_that_one_stops() {
        let mut f = Folder { name: "orders".into(), days: 14, limit: 100 << 30, ..Folder::default() };
        let disk = |free: u64| Disk { size: 1000 << 30, free: free << 30, files: 0 };
        let of = |data: u64, notes| Used { data: data << 30, notes };
        f.judge(of(99, 0), disk(500));
        assert_eq!((f.closed.as_deref(), f.notes_closed), (None, false));
        f.judge(of(100, 0), disk(500));
        assert_eq!(f.closed.as_deref(), Some("it holds 100.0 GiB of 100.0 GiB"));
        f.judge(of(1, NOTES), disk(500));
        assert_eq!((f.closed.as_deref(), f.notes_closed), (None, true));
        // The last 5 % are for the server.
        f.judge(of(1, 0), disk(49));
        assert!(f.closed.as_deref().unwrap().contains("almost full"));
        // A thousand tiny files are 16 MiB, though the disk hardly got fuller.
        let (then, now) =
            (Disk { size: 0, free: 9000, files: 5000 }, Disk { size: 0, free: 8000, files: 4000 });
        assert_eq!(now.since(then), 1000 * FILE);
    }
    #[test]
    fn a_removal_can_be_taken_back_for_seven_days() {
        const START: u64 = 1_800_000_000_000;
        let l = Leaving { path: None, since: START };
        let mut runs = Runs::default();
        assert_eq!(l.days(&runs, START), 7);
        // The clock jumps a year ahead, and the timer looks once.
        runs.add(START + 365 * DAY);
        assert_eq!(l.days(&runs, START + 365 * DAY), 6);
        let mut runs = Runs::default();
        (1..=6).for_each(|d| runs.add(START + d * DAY));
        assert_eq!(l.days(&runs, START + 6 * DAY), 1);
        runs.add(START + 7 * DAY);
        assert_eq!(l.days(&runs, START + 7 * DAY), 0);
        let f = Folder { name: "orders".into(), leaving: vec![l], ..Folder::default() };
        assert!(f.why().unwrap().contains("backup-server keep orders"));
        let part = Leaving { path: Some("postgres/1".into()), since: START };
        assert_eq!(Folder { leaving: vec![part], ..f }.why(), None, "the login writes to other folders");
    }
    #[test]
    fn people_see_who_wrote_there_in_the_last_day() {
        let v = |key: &str, made| Version {
            key: key.into(),
            id: "1".into(),
            made,
            mark: false,
            latest: true,
            etag: "e".into(),
            size: 1 << 20,
        };
        let all =
            [v("data/postgres/a/1/x", 5 * DAY), v("data/postgres/b/1/x", 9 * DAY), v("server/status", 9)];
        let owners = BTreeMap::from([("postgres/b".to_owned(), "Postgres/orders".to_owned())]);
        let found = histories(&all, &owners, 9 * DAY + 5);
        let seen: Vec<_> = found.iter().map(|h| (h.name.as_str(), h.lives)).collect();
        assert_eq!(seen, [("postgres/a", false), ("postgres/b of Postgres/orders", true)]);
    }
    #[test]
    fn a_quick_count_comes_again_soon() {
        let s = Duration::from_secs;
        assert_eq!([pause(s(0)), pause(s(5)), pause(s(40))], [s(60), s(500), s(3600)]);
    }
}
