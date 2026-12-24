//! `kermanich setup`: from an empty Debian 13 machine to running services. Every step looks first
//! and changes only what differs, so it can be repeated, and goes on after an interruption.
//!
//! A key or a value that exists is never made again: a new one would make the old data unreadable.
pub mod accounts;
pub mod alone;
pub mod backup;
pub mod bundle;
pub mod disk;
mod files;
pub mod handing;
pub mod keeper;
pub mod leave;
pub mod member;
mod plain;
pub mod restore;
pub mod uninstall;
pub mod units;
pub mod upgrade;
pub mod volumes;

use files::*;
use kermanich_courier::bao::{Bao, Health, NO_LEADER};
use kermanich_courier::bootstrap::{self, Birth, Config, wait_for};
use kermanich_courier::login::{LoginKey, Session};
use kermanich_gitsync::trust::{Source, protocol_of, read_sources};
use kermanich_model::{Id, Value};
use kermanich_proto::{Fault, cluster::MemberToken, mode::Says, secrets, version::Program, wire};
pub use plain::Joins;
use std::fs;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use units::{BAO, LIB};
use zeroize::Zeroizing;

pub const BAO_VERSION: &str = "2.7.4";
/// SHA-256 of the archive for this CPU from github.com/openbao/openbao, and of the program in it.
const BAO_SUMS: [(&str, &str, &str, &str); 2] = [
    (
        "aarch64",
        "arm64",
        "983ce6e4c9bc431d2f8767f72286bb4989859c3526ecc30c529d2c36a7c098b8",
        "30f2fd577fdb9e90962761a2722e33d26f044963e16aaad790c2c63275412888",
    ),
    (
        "x86_64",
        "amd64",
        "07da74902ea02b35acf06dd5e446e02fd8dd982f82ca06a0ae6c4e27a38d0cd4",
        "5c89a3f9548bcde54f33f2c55b7eb378814d100c63a7ce8f332ba9330f9ec04a",
    ),
];
const PROGRAMS: [&str; 7] = [
    "kermanich",
    "kermanich-core",
    "kermanich-courier",
    "kermanich-node",
    "kermanich-hold",
    "kermanich-engine-postgres",
    "kermanich-ui",
];
/// For AWS. They come with every release. A folder with programs that a person built may lack them, and then
/// everything else works.
pub(crate) const AWS: [&str; 3] = ["kermanich-broker-aws", "kermanich-engine-aws", kermanich_types::AWS];
/// Images that come with a release, as an OCI layout. The agent looks here before it asks a registry.
pub const IMAGES: &str = "images.tar";
/// The image of the proxy, which we do not give out: `kermanich release get` fetches it from its makers. The agent looks
/// here too. It checks every part, so this file has no checksum of its own.
pub const PROXY: &str = "proxy.tar";
/// What a folder with programs may lack. Everything else works without it.
pub(crate) fn may_lack(name: &str) -> bool {
    name == IMAGES || AWS.contains(&name)
}
/// Files that belong to the programs, and that nobody runs.
pub(crate) fn is_plain_file(name: &str) -> bool {
    name == IMAGES || name.ends_with(".types")
}
/// Units that read this file at their start, if it is not a program.
fn readers(file: &str) -> &'static [&'static str] {
    if file == kermanich_types::AWS { &["kermanich-core", "kermanich-engine-aws"] } else { &[] }
}
const PACKAGES: [&str; 15] = [
    "ca-certificates",
    "conntrack",
    "crun",
    "cryptsetup-bin",
    "curl",
    "e2fsprogs",
    "git",
    "iproute2",
    "lvm2",
    "nftables",
    "openssh-client",
    "smartmontools",
    "thin-provisioning-tools",
    "wireguard-tools",
    "xfsprogs",
];
/// Only where there is a TPM: the libraries with which systemd uses it. The agent seals its keys there.
const TPM_PACKAGE: &str = "tpm2-tools";
const GROUPS: [&str; 2] = ["kermanich-run", "kermanich-engines"];
const USERS: [&str; 7] = [
    "kermanich",
    "kermanich-secrets",
    "kermanich-postgres",
    "kermanich-ui",
    "kermanich-broker",
    "kermanich-aws",
    "openbao",
];
pub const SOCKET: &str = "/run/openbao/bao.sock";
/// Where members talk to its API. The port after it is for the copies of its data.
pub(crate) const BAO_PORT: u16 = 8200;
const UNITS: &str = "/etc/systemd/system";
const ETC: &str = "/etc/kermanich";
const SEAL: &str = "/etc/openbao/seal.key";
const LOGIN: &str = "/var/lib/kermanich-courier/login.key";
const BIRTH: &str = "/etc/kermanich/recovery/unfinished.json";
/// OpenBao has been in use here. Stays for ever.
const INITIALIZED: &str = "/etc/kermanich/recovery/openbao-initialized";
/// Units that still run what was there before, one on each line.
const PENDING: &str = "/etc/kermanich/restart-pending";
/// Exists only between the question to OpenBao for its first keys and their arrival in `BIRTH`.
const ASKED: &str = "/etc/kermanich/recovery/asked";
pub const RECOVERY: &str = "/etc/kermanich/recovery/recovery.txt";
/// Never change these: a backup made before the change could not be restored, because OpenBao stays locked
/// when the names differ from those in the snapshot.
pub const AUDIT: [&str; 2] = ["/var/log/openbao/audit-1.log", "/var/log/openbao/audit-2.log"];
/// Size at which a new audit file begins, and how many old ones stay.
const AUDIT_BYTES: u64 = 64 << 20;
const AUDIT_KEEP: u32 = 8;

#[derive(Debug, Default)]
pub struct Options {
    /// Folder with the programs. Not needed when they are installed already.
    pub from: Option<PathBuf>,
    /// Who vouches for them, in words.
    pub origin: String,
    pub installation: Option<String>,
    /// A new installation is one for tests, for ever.
    pub test: bool,
    /// Repositories to trust, with all of their `targets/`.
    pub sources: Vec<String>,
    /// Where other machines reach this one, to have more than one.
    pub address: Option<std::net::Ipv4Addr>,
    /// From `kermanich node add`, or from a group of machines: this machine only runs programs.
    pub join: Option<Joins>,
    /// What `kermanich member add` printed: this machine joins an installation that exists.
    pub member: Option<MemberToken>,
    /// File from `kermanich member kit`. Without it the keys come over the connection, once a person has typed
    /// the code of this machine there.
    pub kit: Option<PathBuf>,
    /// Instead of a new installation: one that a backup holds.
    pub restore: Option<restore::Restore>,
    /// An empty disk for the store and OpenBao alone.
    pub store_disk: Option<PathBuf>,
    /// This machine gets no copies until a person opens it.
    pub no_programs: bool,
    /// Only packages and programs, for an image from which machines are made. Nothing runs, and it has no name.
    pub image: bool,
}

const DATA: &str = "/var/lib/kermanich";
/// The core makes a new store only where it finds this, and removes it then.
const NEW_STORE: &str = "new-store";
/// In `/etc/kermanich`, once there is a store.
const STORE: &str = "store";
fn has_store(data: &Path) -> bool {
    ["member", "log", "state.redb", "snapshots"].iter().any(|f| data.join(f).exists())
}

pub(crate) fn mark_store() -> Done {
    let mark = Path::new(ETC).join(STORE);
    if has_store(Path::new(DATA)) && !mark.exists() {
        let text = b"There is a store in /var/lib/kermanich. Without it nothing new may begin there.\n";
        write(&mark, text, "root", "root", 0o644)?;
    }
    Ok(())
}

fn fault(text: impl Into<String>) -> Fault {
    Fault::new("Setup", text)
}
type Done = Result<(), Fault>;

/// dpkg notes its unfinished work in files whose names are numbers. apt looks at the same place.
fn dpkg_was_cut_off(updates: &Path) -> bool {
    let number = |n: std::ffi::OsString| n.as_encoded_bytes().iter().all(u8::is_ascii_digit);
    fs::read_dir(updates).is_ok_and(|d| d.flatten().any(|e| number(e.file_name())))
}

/// Whether setup can work on this machine at all. Looks only.
pub fn fits() -> Done {
    if !cfg!(target_os = "linux") {
        return Err(fault("setup is for servers with Debian 13, and this is another system")
            .fix("run it there. This program here can reach the installation later: kermanich key new"));
    }
    if !rustix::process::geteuid().is_root() {
        return Err(fault("setup needs root").fix("sudo kermanich setup …"));
    }
    let os = fs::read_to_string("/etc/os-release").unwrap_or_default();
    let has = |l: &str| os.lines().any(|x| x.replace('"', "") == l);
    if !has("ID=debian") || !has("VERSION_ID=13") {
        return Err(fault("this is not Debian 13, the only system that build 1 supports"));
    }
    if !Path::new("/run/systemd/system").is_dir() {
        return Err(fault("systemd does not run here"));
    }
    Ok(())
}
/// All programs are in place already.
pub fn is_installed() -> bool {
    PROGRAMS.iter().all(|p| Path::new(LIB).join(p).is_file())
}
/// Those of a machine that only runs programs.
pub fn is_plain_installed() -> bool {
    plain::PROGRAMS.iter().all(|p| Path::new(LIB).join(p).is_file())
}

pub async fn run(o: Options, say: &mut (dyn FnMut(String) + Send)) -> Done {
    let mut s = Setup { o, say, restart: vec![], here: None, restored: None };
    if let Some(t) = s.o.join.clone() {
        return s.plain(&t).await;
    }
    if s.o.image {
        return s.image();
    }
    if let Some(t) = &s.o.member {
        s.o.installation = Some(t.installation.clone());
        if s.o.kit.is_none() && !t.asks {
            return Err(fault("the installation has a release that gives its keys only as a file")
                .fix("there: sudo kermanich member kit <file>. Here: the same command with --kit <file>"));
        }
    }
    s.machine()?;
    let _lock = alone()?;
    if Path::new(uninstall::BEGUN).exists() {
        return Err(
            fault("kermanich was half taken off this machine").fix("kermanich uninstall, which goes on")
        );
    }
    let programs = s.programs_to_copy()?;
    s.fetch().await?;
    s.installation()?;
    let new = s.no_store_yet(Path::new(ETC), Path::new(DATA))?;
    // A restore brings the store of before, with its format. It is not a new installation.
    let new = new && s.restored.is_none();
    s.packages()?;
    s.users()?;
    s.store_disk()?;
    s.folders()?;
    let left = read_if_there(Path::new(PENDING))?.unwrap_or_default();
    let left = String::from_utf8_lossy(&left).into_owned();
    s.restart = units::all().iter().map(|u| u.name).filter(|u| left.lines().any(|l| l == *u)).collect();
    s.put_back()?;
    if new {
        write(&Path::new(DATA).join(NEW_STORE), b"", "kermanich", "kermanich", 0o640)?;
    }
    s.same_address()?;
    // A new member asks with the key of its agent as well, and only the agent can make that one.
    s.programs(programs)?;
    s.member().await?;
    s.without_programs()?;
    s.sources()?;
    s.units(&units::all().iter().filter(|u| u.is_installed()).map(|u| u.name).collect::<Vec<_>>())?;
    s.openbao().await?;
    s.node()?;
    s.start().await?;
    if new {
        newest_format().await?;
        if s.o.member.is_none() {
            (s.say)(
                "Programs reach only what their `uses` names, and nothing outside, until a NetworkPolicy allows it"
                    .into(),
            );
        }
    }
    s.end_of_restore()
}

/// A new installation has only programs of this release, so it begins with the newest format. Others raise it with
/// `kermanich upgrade finish`.
async fn newest_format() -> Done {
    use kermanich_proto::{client::Request, cluster::ClusterRequest, version::FORMAT};
    let q = Request::Cluster(ClusterRequest::RaiseFormat { to: FORMAT });
    let at = Path::new("/run/kermanich/client.sock");
    let end = tokio::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let f = match wire::call::<_, kermanich_proto::client::Reply>(at, &q).await {
            Ok(_) => return Ok(()),
            Err(f) => f,
        };
        // The agent of this machine may still be greeting the core.
        if f.code == "Refused" && tokio::time::Instant::now() < end {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            continue;
        }
        return Err(fault(format!("the new store does not take format {FORMAT}: {}", f.text))
            .fix("kermanich upgrade finish"));
    }
}

/// Two at the same time would each make keys. The kernel gives the lock back, whatever ends us.
fn alone() -> Result<fs::File, Fault> {
    lock(Path::new(LOCK))
}
const LOCK: &str = "/run/kermanich-setup.lock";
fn lock(path: &Path) -> Result<fs::File, Fault> {
    use std::os::unix::fs::MetadataExt;
    let at = |e: std::io::Error| fault(format!("{}: {e}", path.display()));
    loop {
        let f = fs::File::create(path).map_err(at)?;
        if rustix::fs::flock(&f, rustix::fs::FlockOperation::NonBlockingLockExclusive).is_err() {
            return Err(fault("another setup is running").fix("wait until it ends"));
        }
        // `uninstall` removes the file at its end. Whoever has opened it just before holds a lock that nobody else sees.
        let mine = f.metadata().map_err(at)?;
        if fs::metadata(path).is_ok_and(|m| (m.dev(), m.ino()) == (mine.dev(), mine.ino())) {
            return Ok(f);
        }
    }
}

struct Copy {
    manifest: bundle::Manifest,
    programs: Vec<(String, Vec<u8>)>,
}
struct Setup<'a> {
    o: Options,
    say: &'a mut (dyn FnMut(String) + Send),
    /// Units whose program, unit file or settings changed.
    restart: Vec<&'static str>,
    here: Option<member::Here>,
    restored: Option<kermanich_proto::cluster::BackupView>,
}

impl Setup<'_> {
    fn changed(&mut self, what: impl std::fmt::Display) {
        (self.say)(format!("  {what}"));
    }
    /// Called before a file changes. A setup that is cut off between the file and the restart would
    /// find everything in place the next time, and leave the old program running.
    fn restarts(&mut self, unit: &'static str) -> Done {
        if !self.restart.contains(&unit) {
            self.restart.push(unit);
            self.keep_restarts()?;
        }
        Ok(())
    }
    fn keep_restarts(&self) -> Done {
        write(Path::new(PENDING), self.restart.join("\n").as_bytes(), "root", "root", 0o600).map(|_| ())
    }
    /// Like `write`, for a file that a unit reads when it starts.
    fn replace(
        &mut self,
        unit: Option<&'static str>,
        p: &Path,
        new: &[u8],
        group: &str,
        mode: u32,
    ) -> Result<bool, Fault> {
        if let Some(u) = unit
            && read_if_there(p)?.is_none_or(|old| old != new)
        {
            self.restarts(u)?;
        }
        write(p, new, "root", group, mode)
    }

    fn machine(&mut self) -> Done {
        (self.say)("Looking at this machine".into());
        fits()?;
        let f = rustix::fs::statvfs("/var/lib").map_err(|e| fault(format!("/var/lib: {e}")))?;
        let free = f.f_bavail * f.f_frsize;
        if free < 2 << 30 {
            return Err(fault(format!(
                "only {} MiB are free in /var/lib. At least 2048 are needed",
                free >> 20
            )));
        }
        Ok(())
    }

    /// Looks for all programs before anything is changed.
    fn programs_to_copy(&mut self) -> Result<Option<Copy>, Fault> {
        let mut copy = vec![];
        let mut missing = vec![];
        for p in self.wanted() {
            match self.o.from.as_ref().map(|f| f.join(p)).filter(|f| f.is_file()) {
                Some(_) => copy.push(*p),
                None if Path::new(LIB).join(p).is_file() => {}
                None => missing.push(*p),
            }
        }
        if let (true, Some(from)) = (missing.is_empty(), self.o.from.clone()) {
            if !self.only_runs_programs() {
                copy.extend(AWS.into_iter().filter(|p| from.join(p).is_file()));
            }
            copy.extend([IMAGES].into_iter().filter(|p| from.join(p).is_file()));
            let m = match bundle::Manifest::read(&from)? {
                Some(m) => m,
                None if copy.is_empty() => return Ok(None),
                None => {
                    self.changed(format!(
                        "{} has no {}, so nothing is checked",
                        from.display(),
                        bundle::MANIFEST
                    ));
                    let plain = self.only_runs_programs();
                    let names = if plain { self.wanted().to_vec() } else { [&PROGRAMS[..], &AWS].concat() };
                    let names = [&names[..], &[IMAGES]].concat();
                    bundle::Manifest::of(&from, Program::this(), &names)?
                }
            };
            if m.cpu != std::env::consts::ARCH {
                return Err(fault(format!("these programs are for {}, and this machine is not", m.cpu)));
            }
            // In the middle of a cluster the order matters, and the way back.
            let other = |p: &Program| p.newer_than(&m.program) || m.program.newer_than(p);
            if let Some(is) = upgrade::program()?.filter(other) {
                return Err(fault(format!(
                    "release {} is installed here, and {} has release {}",
                    is.name,
                    from.display(),
                    m.program.name
                ))
                .fix(format!(
                    "{}/kermanich upgrade --from {}",
                    from.display(),
                    from.display()
                )));
            }
            // What the list does not name lies there by chance.
            copy.retain(|p| !may_lack(p) || m.sums.contains_key(*p));
            let programs = m.programs(&from, &copy)?;
            return Ok(Some(Copy { manifest: m, programs }));
        }
        if missing.is_empty() {
            return Ok(None);
        }
        let place = self
            .o
            .from
            .as_ref()
            .map_or("--from was not given".into(), |f| format!("looked in {}", f.display()));
        Err(fault(format!("these programs are missing: {} ({place})", missing.join(", "))))
    }

    fn installation(&mut self) -> Done {
        let path = Path::new(ETC).join("installation.yaml");
        let wanted = self.o.installation.clone();
        if let Some(text) = read_if_there(&path)? {
            let name = path.display().to_string();
            let docs = kermanich_file::parse(&name, &text).map_err(|e| fault(e.to_string()))?;
            let v = docs.first().map(|d| &d.value);
            let get = |p| v.and_then(|v| v.get(p)).and_then(Value::as_text).map(str::to_owned);
            let (Some(is), Some(_)) = (get("installation"), get("node.id").and_then(|i| Id::parse(&i)))
            else {
                return Err(fault(format!("{name} has no `installation` or no `node.id`")));
            };
            for_tests(&is, Some(Says::of_file(v.unwrap_or(&Value::Null))), self.o.test)?;
            return match wanted {
                Some(w) if w != is => {
                    Err(fault(format!("this machine belongs to the installation `{is}`, not `{w}`")))
                }
                _ => Ok(()),
            };
        }
        // One that only ran programs until now stays the same node.
        let joined = plain::joined()?.filter(|_| self.o.member.is_some());
        // Without its file but with data, a new node ID would make this machine forget its own copies.
        for d in ["/var/lib/kermanich/log", "/var/lib/kermanich-node", "/var/lib/openbao/raft"] {
            if Path::new(d).exists() && !(joined.is_some() && d.ends_with("-node")) {
                return Err(fault(format!("{d} exists, but {} is missing", path.display()))
                    .fix("bring the file back from a backup"));
            }
        }
        let name = wanted.ok_or_else(|| {
            fault("a new machine needs a name for its installation").fix("--installation <name>")
        })?;
        if !kermanich_file::load::valid_name(&name) {
            return Err(fault(
                "the name of an installation has small letters, digits and dashes, at most 63",
            ));
        }
        let host: String =
            fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default().trim().to_lowercase();
        let host = self.o.member.as_ref().map_or(host, |t| t.name.clone());
        let host = host
            .split('.')
            .next()
            .filter(|h| kermanich_file::load::valid_name(h))
            .unwrap_or("node-1")
            .to_owned();
        if let Some(j) = &joined
            && (&j.installation, &j.name) != (&name, &host)
        {
            return Err(fault(format!(
                "this machine is {} of `{}`, and not {host} of `{name}`",
                j.name, j.installation
            ))
            .fix(format!("there: kermanich member add {}", j.name)));
        }
        // Whoever joins or comes back is what the others were. What a token says is compared with their keys later.
        let is = match (&self.o.member, &self.o.kit, &self.restored) {
            (Some(_), Some(k), _) => Some(member::mode_of_kit(k)?),
            (Some(t), None, _) => Some(Says::of_word(&t.mode)),
            (None, _, Some(_)) => Some(restore::mode()?),
            _ => None,
        };
        let test = for_tests(&name, is, self.o.test)?;
        if joined.as_ref().is_some_and(|j| Says::of_word(&j.mode).is_test() != test) {
            return Err(fault("this machine and the others do not agree whether they are for tests")
                .fix("take kermanich off this machine, and let it join again: sudo kermanich uninstall"));
        }
        let mode = if test {
            "# For tests, for ever. Changing this word makes nothing else believe it.\nmode: test\n"
        } else {
            ""
        };
        let id = joined.map_or_else(Id::fresh, |j| j.node);
        let text = format!("installation: {name}\n{mode}cell: a1\nnode:\n  id: {id}\n  name: {host}\n");
        make_folder(Path::new(ETC), "root", "root", 0o755)?;
        write(&path, text.as_bytes(), "root", "root", 0o644)?;
        self.changed(format!("{} for `{name}`", path.display()));
        Ok(())
    }

    /// Whether the core may make a new store. Not if there was one: it would lead, and build everything a second
    /// time. `/etc` usually survives the disk with the data.
    fn no_store_yet(&self, etc: &Path, data: &Path) -> Result<bool, Fault> {
        let there = has_store(data);
        let joins = self.o.member.is_some() || etc.join("join").exists();
        match etc.join(STORE).exists() {
            true if !there && !joins => Err(fault(format!(
                "{} says that this machine has a store, and there is none in {}",
                etc.join(STORE).display(),
                data.display()
            ))
            .fix(
                "mount its disk, or restore a backup. With other members: `kermanich member retire` and `member \
                 add` there, and `--member` here",
            )),
            _ => Ok(!there && !joins),
        }
    }

    fn packages(&mut self) -> Done {
        let there = |p: &&str| {
            let o = Command::new("dpkg-query").args(["-W", "-f=${Status}", p]).output();
            !o.is_ok_and(|o| o.stdout == b"install ok installed")
        };
        // Whoever makes an image does not know which of its machines will have one.
        let tpm = (self.o.image || Path::new("/dev/tpmrm0").exists()).then_some(TPM_PACKAGE);
        let missing: Vec<&str> = self.packages_wanted().into_iter().chain(tpm).filter(there).collect();
        if missing.is_empty() {
            return Ok(());
        }
        (self.say)(format!("Installing {}", missing.join(", ")));
        let apt = |args: &[&str]| {
            let mut c = Command::new("apt-get");
            c.env("DEBIAN_FRONTEND", "noninteractive")
                .args(["-q", "-y", "-o", "DPkg::Lock::Timeout=120"])
                .args(args);
            command(&mut c)
        };
        apt(&["update"])?;
        let install = [&["install", "--no-install-recommends"][..], &missing].concat();
        let first = apt(&install);
        // A setup that was cut off here, or a machine that lost power, leaves half of the work to dpkg, and apt
        // refuses everything until it is done. unattended-upgrades does the same. Only after apt has failed: it
        // has waited for the lock, so no other program is in the middle of its own work.
        if first.is_err() && dpkg_was_cut_off(Path::new("/var/lib/dpkg/updates")) {
            (self.say)("An earlier installation of packages was cut off. Finishing it".into());
            let mut c = Command::new("dpkg");
            c.env("DEBIAN_FRONTEND", "noninteractive").args(["--force-confold", "--configure", "-a"]);
            command(&mut c)?;
            return apt(&install);
        }
        first
    }

    fn users(&mut self) -> Done {
        for g in GROUPS {
            if id_of("/etc/group", g).is_none() {
                command(Command::new("groupadd").args(["--system", g]))?;
                self.changed(format!("group {g}"));
            }
        }
        for u in USERS {
            if id_of("/etc/passwd", u).is_none() {
                let shell =
                    ["--system", "--user-group", "--no-create-home", "--home-dir", "/nonexistent", "--shell"];
                command(Command::new("useradd").args(shell).args(["/usr/sbin/nologin", u]))?;
                self.changed(format!("user {u}"));
            }
        }
        Ok(())
    }

    fn folders(&mut self) -> Done {
        for (path, user, group, mode) in [
            (LIB, "root", "root", 0o755),
            ("/usr/local/lib/kermanich/openbao", "root", "root", 0o755),
            (ETC, "root", "root", 0o755),
            ("/etc/kermanich/git", "root", "kermanich", 0o750),
            // `ui.yaml` may name credentials for writing to a repository. They lie here, and not in `git`.
            ("/etc/kermanich/ui", "root", "kermanich-ui", 0o750),
            // What proves to AWS who we are. Only the broker reads it.
            ("/etc/kermanich/aws", "root", "kermanich-broker", 0o750),
            ("/etc/kermanich/recovery", "root", "root", 0o700),
            ("/etc/openbao", "root", "openbao", 0o750),
            ("/var/lib/openbao", "openbao", "openbao", 0o700),
            ("/var/lib/openbao/raft", "openbao", "openbao", 0o700),
            ("/var/log/openbao", "openbao", "openbao", 0o700),
            // Files in here take the group, so that the courier can read the placement table.
            ("/var/lib/kermanich", "kermanich", "kermanich-run", 0o2750),
            ("/var/lib/kermanich-courier", "kermanich-secrets", "kermanich-secrets", 0o700),
            ("/var/lib/kermanich-courier/nodes", "kermanich-secrets", "kermanich-secrets", 0o700),
            ("/var/lib/kermanich-node", "root", "root", 0o700),
        ] {
            if make_folder(Path::new(path), user, group, mode)? {
                self.changed(path);
            }
        }
        Ok(())
    }

    fn programs(&mut self, copy: Option<Copy>) -> Done {
        if let Some(Copy { manifest, programs }) = copy {
            for (name, b) in programs {
                let unit = units::all().iter().find(|u| u.program == name).map(|u| u.name);
                let units: Vec<_> = unit.into_iter().chain(readers(&name).iter().copied()).collect();
                // Copies keep the program that holds them. New ones take the new one.
                if self.put(Path::new(LIB), vec![(name, b)])? {
                    for u in units {
                        self.restarts(u)?;
                    }
                }
            }
            upgrade::installs(&manifest, &[upgrade::Part::Services, upgrade::Part::Agent])?;
            upgrade::write_origin(&self.o.origin)?;
        }
        self.links()?;
        if let Some(from) = self.o.from.clone() {
            upgrade::others(&from)?;
        }
        self.openbao_program()
    }
    fn links(&mut self) -> Done {
        for link in ["/usr/local/bin/kermanich", "/usr/local/bin/kerm"] {
            let to = format!("{LIB}/kermanich");
            if fs::read_link(link).ok().as_deref() != Some(Path::new(&to)) {
                let _ = fs::remove_file(link);
                std::os::unix::fs::symlink(&to, link).map_err(|e| fault(format!("{link}: {e}")))?;
                self.changed(link);
            }
        }
        Ok(())
    }

    /// Takes the archive from `--from` if it lies there, for machines without internet.
    fn openbao_program(&mut self) -> Done {
        let cpu = std::env::consts::ARCH;
        let Some((_, arch, archive, program)) = BAO_SUMS.into_iter().find(|s| s.0 == cpu) else {
            return Err(fault(format!("there is no OpenBao for the processor type {cpu}")));
        };
        if openbao_is_there()? {
            return Ok(());
        }
        let file = format!("openbao_{BAO_VERSION}_linux_{arch}.tar.gz");
        let work = Path::new(LIB).join("openbao/new");
        let _ = fs::remove_dir_all(&work);
        make_folder(&work, "root", "root", 0o700)?;
        let given = self.o.from.as_ref().map(|f| f.join(&file)).filter(|f| f.is_file());
        let got = match given {
            Some(f) => f,
            None => {
                (self.say)(format!("Downloading OpenBao {BAO_VERSION}"));
                let url =
                    format!("https://github.com/openbao/openbao/releases/download/v{BAO_VERSION}/{file}");
                let to = work.join(&file);
                let args = [
                    "-fsSL",
                    "--proto",
                    "=https",
                    "--retry",
                    "3",
                    "--connect-timeout",
                    "20",
                    "--max-time",
                    "600",
                    "-o",
                ];
                command(Command::new("curl").arg("-q").args(args).arg(&to).arg(url))?;
                to
            }
        };
        let bytes = fs::read(&got).map_err(|e| fault(format!("{}: {e}", got.display())))?;
        if sha256(&bytes) != archive {
            let _ = fs::remove_dir_all(&work);
            return Err(fault(format!(
                "{file} does not have the checksum that kermanich expects. Nothing was installed"
            )));
        }
        // The checked bytes are unpacked, not whatever is in the file now.
        let checked = work.join("checked.tar.gz");
        fs::write(&checked, &bytes).map_err(|e| fault(format!("{}: {e}", checked.display())))?;
        command(
            Command::new("tar")
                .args(["-xzf"])
                .arg(&checked)
                .arg("-C")
                .arg(&work)
                .args(["--no-same-owner", "bao"]),
        )?;
        let bao =
            fs::read(work.join("bao")).map_err(|e| fault(format!("the archive has no program: {e}")))?;
        if sha256(&bao) != program {
            return Err(fault("the OpenBao program does not have the checksum that kermanich expects"));
        }
        self.restarts("openbao")?;
        write(Path::new(BAO), &bao, "root", "root", 0o755)?;
        let _ = fs::remove_dir_all(&work);
        self.changed(format!("{BAO}, version {BAO_VERSION}, checksum verified"));
        Ok(())
    }

    fn sources(&mut self) -> Done {
        let path = Path::new(ETC).join("sources.yaml");
        let name = path.display().to_string();
        let old = read_if_there(&path)?;
        let mut list = match &old {
            Some(t) => read_sources(&name, t).map_err(fault)?,
            None => vec![],
        };
        let before = list.len();
        for s in &self.o.sources {
            let protocol = protocol_of(s).map_err(fault)?;
            if !list.iter().any(|x| x.repository == *s) {
                let (repository, branch, folders) = (s.clone(), "main".into(), vec!["targets".into()]);
                list.push(Source { repository, protocol, branch, folders, credentials: None, key: None });
            }
        }
        if old.is_some() && list.len() == before {
            return Ok(());
        }
        let mut text =
            "# Repositories that may describe what runs here, and the folders they may use.\n".to_owned();
        text += if list.is_empty() { "sources: []\n" } else { "sources:\n" };
        for s in &list {
            text += &format!(
                "  - repository: {}\n    branch: {}\n    folders:\n",
                quoted(&s.repository),
                quoted(&s.branch)
            );
            s.folders.iter().for_each(|f| text += &format!("      - {}\n", quoted(f)));
            for (k, v) in [("credentials", &s.credentials), ("key", &s.key)] {
                if let Some(v) = v {
                    text += &format!("    {k}: {}\n", quoted(v));
                }
            }
        }
        if read_sources(&name, text.as_bytes()).map_err(fault)? != list {
            return Err(fault(format!("{name} cannot be written without changing its meaning")));
        }
        if let Some(t) = old {
            write(&path.with_extension("yaml.old"), &t, "root", "root", 0o644)?;
        }
        write(&path, text.as_bytes(), "root", "root", 0o644)?;
        self.changed(format!("{name}: {} trusted repositories", list.len()));
        Ok(())
    }

    fn units(&mut self, only: &[&str]) -> Done {
        let folder = Path::new(UNITS);
        for u in units::all_of(self.here.is_some()).into_iter().filter(|u| only.contains(&u.name)) {
            let file = format!("{}.service", u.name);
            if self.replace(Some(u.name), &folder.join(&file), u.text.as_bytes(), "root", 0o644)? {
                self.changed(file);
            }
        }
        for (file, text) in units::timer().into_iter().chain(units::for_agent()) {
            write(&folder.join(file), text.as_bytes(), "root", "root", 0o644)?;
        }
        write(
            Path::new("/etc/tmpfiles.d/kermanich.conf"),
            units::TMPFILES.as_bytes(),
            "root",
            "root",
            0o644,
        )?;
        command(Command::new("systemd-tmpfiles").args(["--create", "/etc/tmpfiles.d/kermanich.conf"]))?;
        // Always: an earlier run may have been cut off after it had written the files.
        command(Command::new("systemctl").arg("daemon-reload"))
    }

    /// If a new member dies before OpenBao counts it, OpenBao can give the vote to it all the same, and then stay without a
    /// majority although two of three run. So nobody goes on to the next machine before that. It is no fault if it takes
    /// longer: others may be away.
    async fn wait_for_the_vote(&mut self, key: &LoginKey, bao: &Bao) {
        const LONG: Duration = Duration::from_secs(90);
        let Some(node) = self.here.as_ref().map(|h| h.openbao.clone()) else { return };
        let (begun, mut said) = (std::time::Instant::now(), false);
        while !matches!(key.has_a_vote(bao, &node).await, Ok(true)) {
            if begun.elapsed() > LONG {
                let text = "OpenBao does not count this machine yet. Run this command once more before you take \
                            another member away";
                return (self.say)(text.into());
            }
            if !said {
                (self.say)("OpenBao has everything, and waits a little before it counts this machine".into());
                said = true;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
    async fn openbao(&mut self) -> Done {
        let data = fs::read_dir("/var/lib/openbao/raft")
            .map_err(|e| fault(format!("/var/lib/openbao/raft: {e}")))?;
        let empty = data.count() == 0;
        if !Path::new(SEAL).exists() {
            if !empty {
                return Err(fault(format!(
                    "{SEAL} is missing, and without it the stored secrets cannot be read"
                ))
                .fix(format!("bring it back: the same key is in {RECOVERY}")));
            }
            let key = bootstrap::random_key().map_err(|e| fault(e.to_string()))?;
            write(Path::new(SEAL), &*key, "openbao", "openbao", 0o400)?;
            self.changed(format!("{SEAL}: the key that unlocks OpenBao"));
        }
        let config = Config {
            folder: "/var/lib/openbao/raft",
            seal_key: SEAL,
            socket: SOCKET,
            socket_mode: "0660",
            socket_owner: ("openbao", "openbao"),
            port: BAO_PORT,
            audit: AUDIT,
            cluster: self.here.as_ref().map(member::Here::cluster),
        };
        let file = Path::new("/etc/openbao/openbao.hcl");
        if self.replace(Some("openbao"), file, config.text().as_bytes(), "openbao", 0o640)? {
            self.changed("/etc/openbao/openbao.hcl");
        }
        self.enable("openbao")?;
        let bao = Bao::new(SOCKET);
        if self.here.as_ref().is_some_and(|h| !h.friends.is_empty()) {
            // It brings nothing of its own. The others send it everything, in encrypted form.
            wait_for(&bao, &[Health::Standby, Health::Active], 180).await?;
            let key = LoginKey::load(Path::new(LOGIN)).map_err(|e| fault(format!("{LOGIN}: {e}")))?;
            let session = Session::new(key);
            session.token(&bao).await?;
            self.wait_for_the_vote(&session.key, &bao).await;
            return Ok(());
        }
        let mut health =
            wait_for(&bao, &[Health::NotInitialized, Health::Active, Health::Standby], 60).await?;
        if health == Health::Standby {
            // Just started: one alone is active a moment later, and it refuses every login before. One of
            // several may stay a standby, and answers all the same.
            health = wait_for(&bao, &[Health::Active], 30).await.unwrap_or(health);
        }
        if health == Health::Active && Path::new(ASKED).exists() && !Path::new(BIRTH).exists() {
            // Interrupted before the keys were written down. Nobody has ever had access to this
            // OpenBao, so nothing can be in it. It is moved away and not deleted all the same.
            let aside = format!("/var/lib/openbao/without-keys-{}", Id::fresh());
            command(Command::new("systemctl").args(["stop", "openbao"]))?;
            fs::rename("/var/lib/openbao/raft", &aside).map_err(|e| fault(format!("{aside}: {e}")))?;
            make_folder(Path::new("/var/lib/openbao/raft"), "openbao", "openbao", 0o700)?;
            self.changed(format!("an unfinished OpenBao was moved to {aside}"));
            self.enable("openbao")?;
            health = wait_for(&bao, &[Health::NotInitialized], 60).await?;
        }
        if health == Health::NotInitialized {
            // An empty folder is what a disk looks like that was not mounted. A new OpenBao on top of
            // it would give every program new secrets. `LOGIN` is there since the first day, and the
            // recovery file is not: people are told to take it away.
            let used = [INITIALIZED, RECOVERY, BIRTH, LOGIN].into_iter().find(|p| Path::new(p).exists());
            if let Some(p) = used.filter(|_| self.restored.is_none()) {
                return Err(fault(format!("OpenBao is empty, but {p} shows that it was in use"))
                    .fix("is the disk of /var/lib/openbao mounted? If its data is gone, restore this installation from a backup"));
            }
            write(Path::new(ASKED), b"", "root", "root", 0o400)?;
            let birth = bootstrap::initialize(&bao).await?;
            // Before anything else: these are given out only once.
            let json = Zeroizing::new(serde_json::to_vec(&birth).map_err(|e| fault(e.to_string()))?);
            write(Path::new(BIRTH), &json, "root", "root", 0o400)?;
            write(Path::new(INITIALIZED), b"", "root", "root", 0o444)?;
            self.changed("OpenBao is initialised");
            wait_for(&bao, &[Health::Active], 60).await?;
        }
        if self.restored.is_some() {
            return self.refill_openbao(&bao).await;
        }
        let key = self.login_key()?;
        let Some(birth) = read_if_there(Path::new(BIRTH))? else {
            gone(ASKED)?;
            let known = Session::new(key).token(&bao).await.map(|_| ());
            if known.is_ok() {
                write(Path::new(INITIALIZED), b"", "root", "root", 0o444)?;
            }
            return known.map_err(|e| {
                fault(format!("OpenBao is in use but does not know this courier: {e}"))
                    .fix(format!("three shares from {RECOVERY} make a new root token: openbao.org/docs/api/system/generate-root"))
            });
        };
        let birth = Zeroizing::new(birth);
        let birth: Birth =
            serde_json::from_slice(&birth).map_err(|_| fault(format!("{BIRTH} is damaged")))?;
        // Written after everything is configured, so from then on the root token may be revoked already.
        if !Path::new(RECOVERY).exists() {
            bootstrap::configure(
                &bao,
                &birth,
                &key.public_pem(),
                &member::installation()?.0,
                member::mode()?.is_test(),
            )
            .await?;
            self.recovery_file(&birth)?;
        }
        bootstrap::revoke_root(&bao, &birth).await?;
        Session::new(key).token(&bao).await?;
        // In this order: without `BIRTH`, `ASKED` would mean that the keys never arrived.
        gone(ASKED)?;
        gone(BIRTH)?;
        self.changed("OpenBao is set up, and its root token is revoked");
        (self.say)(format!("Write down {RECOVERY} and keep it outside this machine"));
        Ok(())
    }
    fn login_key(&mut self) -> Result<LoginKey, Fault> {
        let path = Path::new(LOGIN);
        let at = |e: std::io::Error| fault(format!("{LOGIN}: {e}"));
        let unfinished = Path::new(BIRTH).exists() && !Path::new(RECOVERY).exists();
        if path.exists() {
            own(path, "kermanich-secrets", "kermanich-secrets", 0o400)?;
            match LoginKey::load(path) {
                // Cut off while it was written. OpenBao learns the new one below.
                Err(_) if unfinished => fs::remove_file(path).map_err(at)?,
                r => return r.map_err(at),
            }
        }
        if !unfinished {
            return Err(fault(format!("{LOGIN} is missing, and OpenBao knows only that key"))
                .fix("bring the file back from a backup"));
        }
        let k = LoginKey::create(path).map_err(at)?;
        own(path, "kermanich-secrets", "kermanich-secrets", 0o400)?;
        self.changed(LOGIN);
        Ok(k)
    }
    fn recovery_file(&mut self, birth: &Birth) -> Done {
        let seal = Zeroizing::new(fs::read(SEAL).map_err(|e| fault(format!("{SEAL}: {e}")))?);
        let hex = Zeroizing::new(seal.iter().map(|b| format!("{b:02x}")).collect::<String>());
        let mut t = Zeroizing::new(String::with_capacity(4096));
        t.push_str(
            "RECOVERY OF THE SECRETS OF THIS INSTALLATION\n\n\
             Keep this outside of this machine, on paper or in a password manager, and then delete the file.\n\
             Whoever has the seal key and a backup can read every secret.\n\n\
             1. Seal key. It encrypts everything. If it is lost, all secrets are lost, backups included.\n   \
             /etc/openbao/seal.key as 64 hex digits (restore with: xxd -r -p):\n\n   ",
        );
        t.push_str(&hex);
        t.push_str(
            "\n\n2. Recovery shares. Any three of the five allow to make a new root token. They cannot decrypt\n   \
             anything. Give them to different people.\n\n",
        );
        for (i, s) in birth.shares.iter().enumerate() {
            t.push_str(&format!("   {}: ", i + 1));
            t.push_str(s);
            t.push('\n');
        }
        write(Path::new(RECOVERY), t.as_bytes(), "root", "root", 0o400)?;
        Ok(())
    }

    fn enable(&mut self, unit: &'static str) -> Done {
        command(Command::new("systemctl").args(["enable", "--quiet", unit]))?;
        let verb = match self.restart.iter().position(|u| *u == unit) {
            Some(i) => {
                self.restart.remove(i);
                "restart"
            }
            None => "start",
        };
        command(Command::new("systemctl").args([verb, unit]))?;
        if verb == "restart" {
            self.keep_restarts()?;
        }
        Ok(())
    }
    async fn start(&mut self) -> Done {
        (self.say)("Starting the services".into());
        command(Command::new("systemctl").args([
            "enable",
            "--now",
            "--quiet",
            "kermanich-audit.timer",
            "kermanich-backup-login.timer",
            "kermanich-backup.timer",
            "kermanich-volume-backups.timer",
            units::copies().0,
        ]))?;
        if Path::new(units::ACCOUNTS).is_file() {
            own(Path::new(units::ACCOUNTS), "root", "kermanich-broker", 0o640)?;
        }
        // Without an account systemd takes note of the start of the two for AWS and lets them be.
        for u in units::all().iter().filter(|u| u.name != "openbao" && u.is_installed()) {
            self.enable(u.name)?;
        }
        // A program that ends at once would look fine for a moment.
        let end = Instant::now() + Duration::from_secs(60);
        let sockets: Vec<_> = sockets().iter().map(|s| Path::new("/run/kermanich").join(s)).collect();
        loop {
            let wanted = units::all().into_iter().filter(units::Unit::is_wanted).map(|u| u.name);
            let off: Vec<&str> = wanted.filter(|u| !is_active(u)).collect();
            let quiet: Vec<_> =
                sockets.iter().filter(|s| std::os::unix::net::UnixStream::connect(s).is_err()).collect();
            let courier = if quiet.is_empty() { ask_courier(&sockets[1]).await } else { Ok(()) };
            let placed = match (&self.here, &self.o.member) {
                (Some(h), None) if off.is_empty() && quiet.is_empty() => h.is_placed(&sockets[0]).await,
                (Some(h), Some(_)) if off.is_empty() && quiet.is_empty() => h.is_heard(&sockets[0]).await,
                _ => Ok(()),
            };
            let placed = match placed.is_ok() && off.is_empty() && quiet.is_empty() {
                true => member::has_a_node(&sockets[0], self.here.is_none()).await,
                false => placed,
            };
            if off.is_empty() && quiet.is_empty() && courier.is_ok() && placed.is_ok() {
                mark_store()?;
                (self.say)("Ready".into());
                return Ok(());
            }
            if Instant::now() > end {
                // The others are away, and this machine must be able to go on without them, also while somebody repairs that.
                if let (true, true, Err(f), Ok(())) = (off.is_empty(), quiet.is_empty(), &courier, &placed)
                    && f.code == NO_LEADER
                {
                    mark_store()?;
                    (self.say)(format!("Ready, but {}. Look at each member: kermanich doctor", f.text));
                    return Ok(());
                }
                let what = match (off.first(), quiet.first(), courier, placed) {
                    (Some(u), ..) => format!("{u} does not stay up"),
                    (_, Some(s), ..) => format!("nobody answers at {}", s.display()),
                    (_, _, Err(f), _) => format!("the courier is not ready: {}", f.text),
                    (.., Err(f)) => f.text,
                    _ => continue,
                };
                let unit = off.first().copied().unwrap_or("'kermanich-*'");
                return Err(fault(what).fix(format!("journalctl -u {unit} -n 50")));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
}

/// Where somebody has to answer on this machine.
pub fn sockets() -> Vec<&'static str> {
    let mut all = vec!["client.sock", "courier.sock", "engines/postgres.sock"];
    if units::all().iter().any(|u| u.name == "kermanich-engine-aws" && u.is_wanted()) {
        all.extend(["broker.sock", "engines/aws.sock"]);
    }
    all
}
pub fn sum(b: &[u8]) -> String {
    sha256(b)
}
/// Name of the archive with OpenBao for this processor.
pub fn openbao_archive(cpu: &str) -> Option<String> {
    let arch = BAO_SUMS.iter().find(|s| s.0 == cpu)?.1;
    Some(format!("openbao_{BAO_VERSION}_linux_{arch}.tar.gz"))
}
fn openbao_is_there() -> Result<bool, Fault> {
    let wanted = BAO_SUMS.iter().find(|s| s.0 == std::env::consts::ARCH).map(|s| s.3);
    Ok(read_if_there(Path::new(BAO))?.is_some_and(|b| Some(&*sha256(&b)) == wanted))
}
fn gone(p: &str) -> Done {
    match fs::remove_file(p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(fault(format!("{p}: {e}"))),
        _ => fs::File::open("/etc/kermanich/recovery")
            .and_then(|f| f.sync_all())
            .map_err(|e| fault(e.to_string())),
    }
}
/// That nobody leads is no fault of this machine.
async fn courier_health(socket: &Path) -> Done {
    ask_courier(socket).await.or_else(|f| if f.code == NO_LEADER { Ok(()) } else { Err(f) })
}
/// Whether the courier itself can use OpenBao: our own look at it is as root.
async fn ask_courier(socket: &Path) -> Done {
    let ask = wire::call::<_, secrets::Reply>(socket, &secrets::Request::Health);
    match tokio::time::timeout(Duration::from_secs(5), ask).await {
        Ok(Ok(secrets::Reply::Health(r))) => r.map(|_| ()),
        Ok(Ok(_)) => Err(fault("an answer of another kind")),
        Ok(Err(f)) => Err(f),
        Err(_) => Err(fault("no answer")),
    }
}
fn quoted(s: &str) -> String {
    serde_json::Value::from(s).to_string()
}
pub fn is_active(unit: &str) -> bool {
    Command::new("systemctl").args(["is-active", "--quiet", unit]).status().is_ok_and(|s| s.success())
}

/// Begins new audit files when the present ones are large. OpenBao opens them again on SIGHUP.
pub fn rotate_audit(force: bool) -> Result<bool, Fault> {
    let mut moved = false;
    for p in AUDIT {
        let at = |e: std::io::Error| fault(format!("{p}: {e}"));
        let Ok(m) = fs::metadata(p) else { continue };
        if m.len() < AUDIT_BYTES && !force {
            continue;
        }
        let old = |n: u32| format!("{p}.{n}");
        for n in (1..AUDIT_KEEP).rev().filter(|n| Path::new(&old(*n)).exists()) {
            fs::rename(old(n), old(n + 1)).map_err(at)?;
        }
        fs::rename(p, old(1)).map_err(at)?;
        // OpenBao writes to the old file until the signal, so no line is lost.
        // By the open file and not by its name: the folder belongs to the service.
        let new = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(p).map_err(at)?;
        std::os::unix::fs::fchown(&new, Some(m.uid()), Some(m.gid())).map_err(at)?;
        moved = true;
    }
    if moved {
        command(Command::new("systemctl").args(["kill", "--signal=HUP", "--kill-whom=main", "openbao"]))?;
    }
    Ok(moved)
}

/// Whether this machine gets an installation for tests. `is`: what the installation that it belongs to is already.
fn for_tests(name: &str, is: Option<Says>, wanted: bool) -> Result<bool, Fault> {
    match is {
        Some(Says::Unclear(why)) => Err(fault(format!("nobody can tell what this belongs to: {why}"))),
        Some(Says::Production) if wanted => {
            Err(fault(format!("`{name}` is a production installation, and stays one"))
                .fix("the same without --test"))
        }
        Some(is) => Ok(is.is_test()),
        None => Ok(wanted),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Who repairs a lost majority must not be stopped by our own setup or upgrade.
    #[tokio::test]
    async fn only_that_nobody_leads_is_no_fault_of_this_machine() {
        let p = std::env::temp_dir().join(format!("kerm-courier-{}", std::process::id()));
        for (code, passes) in [(NO_LEADER, true), ("OpenBao", false)] {
            let _ = fs::remove_file(&p);
            let door = tokio::net::UnixListener::bind(&p).unwrap();
            let answer = tokio::spawn(wire::serve(door, move |_, _: secrets::Request, _| async move {
                Ok::<_, Fault>(secrets::Reply::Health(Err(Fault::new(code, "x"))))
            }));
            assert_eq!(courier_health(&p).await.is_ok(), passes, "{code}");
            answer.abort();
        }
        fs::remove_file(&p).unwrap();
    }

    #[test]
    fn a_lock_whose_file_was_removed_locks_nobody_out() {
        let p = std::env::temp_dir().join(format!("kerm-lock-{}", std::process::id()));
        let first = lock(&p).unwrap();
        assert!(lock(&p).unwrap_err().text.contains("another setup"));
        fs::remove_file(&p).unwrap();
        let second = lock(&p).unwrap();
        drop(first);
        assert!(lock(&p).is_err(), "the second one still has it");
        drop(second);
        lock(&p).unwrap();
        fs::remove_file(&p).unwrap();
    }
    #[test]
    fn only_a_new_installation_can_become_one_for_tests() {
        assert!(for_tests("lab", None, true).unwrap());
        assert!(!for_tests("lab", None, false).unwrap());
        // A second member or a restore is what the others were, with or without the word.
        for wanted in [true, false] {
            assert!(for_tests("lab", Some(Says::Test), wanted).unwrap());
            assert!(for_tests("lab", Some(Says::Unclear("x".into())), wanted).is_err());
        }
        assert!(!for_tests("lab", Some(Says::Production), false).unwrap());
        let f = for_tests("lab", Some(Says::Production), true).unwrap_err();
        assert!(f.text.contains("stays one"), "{f:?}");
    }
    #[test]
    fn a_token_and_the_keys_say_the_same_about_tests() {
        use Says::*;
        for (here, others, fits) in [
            (Test, Test, true),
            (Production, Production, true),
            (Test, Production, false),
            (Production, Test, false),
            (Production, Unclear("x".into()), false),
        ] {
            assert_eq!(member::same_mode(&here, &others).is_ok(), fits, "{here:?} {others:?}");
        }
    }
    /// A kit from a member of the version before has no word, and belongs to production.
    #[test]
    fn a_kit_without_the_word_is_one_of_production() {
        let p = std::env::temp_dir().join(format!("kerm-kit-{}", std::process::id()));
        for (word, says) in [("", Says::Production), (r#""mode":"test","#, Says::Test)] {
            let kit = r#""installation":"lab","seal":[],"login":[],"certificate":"","key":"","state":[]"#;
            fs::write(&p, format!("{{{word}{kit}}}")).unwrap();
            assert_eq!(member::mode_of_kit(&p).unwrap(), says);
        }
        fs::write(&p, "{}").unwrap();
        assert!(member::mode_of_kit(&p).is_err());
        fs::remove_file(&p).unwrap();
    }

    #[test]
    fn work_that_dpkg_left_is_seen() {
        let d = std::env::temp_dir().join(format!("kerm-dpkg-{}", std::process::id()));
        assert!(!dpkg_was_cut_off(&d));
        fs::create_dir(&d).unwrap();
        fs::write(d.join("tmp.i"), "").unwrap();
        assert!(!dpkg_was_cut_off(&d));
        fs::write(d.join("0003"), "").unwrap();
        assert!(dpkg_was_cut_off(&d));
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_lost_store_does_not_begin_anew() {
        let root = std::env::temp_dir().join(format!("kerm-setup-{}", std::process::id()));
        let (etc, data) = (root.join("etc"), root.join("data"));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&etc).unwrap();
        let s = Setup {
            o: Options::default(),
            say: &mut |_: String| {},
            restart: vec![],
            here: None,
            restored: None,
        };
        assert!(s.no_store_yet(&etc, &data).unwrap(), "a new machine, or a setup that was cut off");
        fs::create_dir_all(data.join("log")).unwrap();
        fs::write(etc.join(STORE), "").unwrap();
        assert!(!s.no_store_yet(&etc, &data).unwrap());
        fs::remove_dir_all(&data).unwrap();
        let f = s.no_store_yet(&etc, &data).unwrap_err();
        assert!(f.text.contains("there is none"), "{f:?}");
        // A machine that joins gets its store from the others.
        fs::write(etc.join("join"), "").unwrap();
        assert!(!s.no_store_yet(&etc, &data).unwrap());
        fs::remove_dir_all(&root).unwrap();
    }
}
