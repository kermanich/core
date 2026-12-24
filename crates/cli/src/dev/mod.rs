//! `kermanich dev`: an installation in a small VM on this computer (spec11-dev.md). Everything is ordinary in it.
//! Here is only what makes the VM, and the way there.
pub mod door;
mod follow;
mod image;
pub mod inside;
pub mod machine;
mod parts;
#[cfg(any(target_os = "linux", all(test, unix)))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod qemu;
mod trust;
#[cfg(target_os = "macos")]
mod vz;

use crate::{Out, files::at, local, release, remote, show::Paint, show::clean, usage};
use clap::{Args, Subcommand};
use kermanich_model::Value;
use kermanich_proto::{
    Fault,
    client::{Reply, Request},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, IsTerminal},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tokio::io::{AsyncBufReadExt, BufReader};

const GIB: u64 = 1 << 30;

pub fn fault(t: impl Into<String>) -> Fault {
    Fault::new("Dev", t)
}

#[derive(Subcommand)]
pub enum Dev {
    /// Make the VM or start it, and apply a target in it.
    ///
    /// The first start downloads Debian and the programs, and takes some minutes. After that it needs no
    /// internet. The name of the installation is the one in the target.yaml of the folder.
    Up(Up),
    /// Whether it runs, its addresses, and what it takes of this computer.
    Status,
    /// Let this computer trust the certificates of the VM, after a question.
    Trust {
        /// Take it back.
        #[arg(long)]
        remove: bool,
        /// Do not ask.
        #[arg(long)]
        yes: bool,
    },
    /// Back to the state after the installation. Everything that was applied is gone.
    Reset {
        /// Also without the images that were downloaded. Everything is made again.
        #[arg(long)]
        all: bool,
        /// Do not ask.
        #[arg(long)]
        yes: bool,
    },
    /// The programs of this release into the VM.
    Upgrade {
        #[command(flatten)]
        programs: Programs,
    },
    /// Stop the VM. Everything stays.
    Down,
    /// Delete the VM, its disks, its folder and the trust in its certificates.
    Remove {
        /// Do not ask.
        #[arg(long)]
        yes: bool,
    },
}
#[derive(Args)]
pub struct Programs {
    #[command(flatten)]
    source: release::Source,
    /// Folder with a release, or with programs for Linux that you built. Without it the release of this program
    /// is downloaded.
    #[arg(long)]
    from: Option<PathBuf>,
}
#[derive(Args)]
pub struct Up {
    /// A target to apply, such as targets/dev.
    folder: Option<PathBuf>,
    /// Stay, and apply again after each change of the files or the images.
    #[arg(short, long, requires = "folder")]
    follow: bool,
    /// Instead of this image take one from Docker or Podman on this computer. Can be repeated.
    #[arg(long = "image", value_name = "REPOSITORY=IMAGE", requires = "folder")]
    images: Vec<String>,
    /// Processors of the VM.
    #[arg(long)]
    cpus: Option<u32>,
    /// Memory of the VM, such as 4Gi. At most half of this computer. Default: a quarter.
    #[arg(long)]
    memory: Option<String>,
    /// Size to which each of its two disks may grow, such as 60Gi. Never smaller than before.
    #[arg(long)]
    disk: Option<String>,
    /// Never let it sleep, and `--awake=false` takes that back.
    ///
    /// On a Mac the VM goes to sleep when nobody used it for 30 minutes, and gives its memory back. The next
    /// command or request wakes it up. Jobs with a schedule do not run while it sleeps. On Linux it never
    /// sleeps, because there it gives memory back all the time.
    #[arg(long, value_name = "true|false", num_args = 0..=1, require_equals = true, default_missing_value = "true")]
    awake: Option<bool>,
    #[command(flatten)]
    programs: Programs,
}

/// What stays between two starts.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub installation: String,
    pub cpus: u32,
    pub memory: u64,
    pub disk: u64,
    /// The programs in the VM: version, and who vouches for them.
    pub programs: String,
    /// It never goes to sleep.
    pub awake: bool,
}
impl Settings {
    pub fn read(folder: &Path) -> Result<Option<Settings>, Fault> {
        let p = folder.join("dev.json");
        match fs::read(&p) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            r => serde_json::from_slice(&r.map_err(at(&p))?).map(Some).map_err(|e| {
                fault(format!("{} is damaged: {e}", p.display())).fix("kermanich dev remove, and then dev up")
            }),
        }
    }
    fn write(&self, folder: &Path) -> Result<(), Fault> {
        let (p, new) = (folder.join("dev.json"), folder.join("dev.json.new"));
        let text = serde_json::to_vec_pretty(self).map_err(|e| fault(e.to_string()))?;
        fs::write(&new, text).and_then(|()| fs::rename(&new, &p)).map_err(at(&p))
    }
}

/// `KERMANICH_DEV_FOLDER` for tests, and for whoever has a larger disk somewhere else.
pub fn folder() -> Result<PathBuf, Fault> {
    if let Some(f) = std::env::var_os("KERMANICH_DEV_FOLDER") {
        return Ok(f.into());
    }
    let home = std::env::var_os("HOME").ok_or_else(|| usage("HOME is not set"))?;
    Ok(Path::new(&home).join(".local/share/kermanich/dev"))
}
/// Folder of the sockets, if the VM runs.
pub fn running() -> Option<PathBuf> {
    let run = folder().ok()?.join("run");
    std::os::unix::net::UnixStream::connect(run.join("door.sock")).ok().map(|_| run)
}
/// Its key signs approvals in the VM. It is only a file, because nothing in there is worth more.
pub fn approver() -> Option<PathBuf> {
    folder().ok().map(|f| f.join("approver"))
}

/// Memory of this computer, and how much of it nobody uses.
fn memory() -> Option<(u64, u64)> {
    if cfg!(target_os = "macos") {
        let get = |k: &str| {
            let o = Command::new("/usr/sbin/sysctl").args(["-n", k]).output().ok()?;
            String::from_utf8(o.stdout).ok()?.trim().parse::<u64>().ok()
        };
        let all = get("hw.memsize")?;
        return Some((all, all / 100 * get("kern.memorystatus_level")?));
    }
    let info = fs::read_to_string("/proc/meminfo").ok()?;
    let of = |k: &str| {
        let l = info.lines().find_map(|l| l.strip_prefix(k))?;
        l.trim().strip_suffix("kB")?.trim().parse::<u64>().ok().map(|k| k << 10)
    };
    Some((of("MemTotal:")?, of("MemAvailable:")?))
}
/// Numbers for a new VM, or changed ones for one that is there.
fn sizes(old: Option<&Settings>, u: &Up, all: u64, cpus: u32) -> Result<(u32, u64, u64), Fault> {
    let size = |t: &Option<String>| {
        let n = |t: &String| match kermanich_model::units::size(t) {
            Some(n) if n >= GIB => Ok(n),
            _ => Err(usage(format!("`{t}` is no size of at least 1Gi")).fix("such as 4Gi")),
        };
        t.as_ref().map(n).transpose()
    };
    let memory = match (size(&u.memory)?, old) {
        (Some(n), _) if n > all / 2 => {
            return Err(usage(format!("{} is more than half of the memory of this computer", gib(n)))
                .fix(format!("at most {}", gib(all / 2))));
        }
        (Some(n), _) if n < 3 * GIB => {
            return Err(usage("a VM with less than 3 GiB is too small for an installation"));
        }
        (Some(n), _) => n,
        (None, Some(o)) => o.memory,
        (None, None) if all < 12 * GIB => {
            return Err(fault(format!(
                "this computer has {}. A quarter of it is too little for an installation",
                gib(all)
            ))
            .fix("--memory 3Gi, if you can spare it"));
        }
        (None, None) => (all / 4).min(8 * GIB) >> 20 << 20,
    };
    let disk = size(&u.disk)?.or(old.map(|o| o.disk)).unwrap_or(40 * GIB);
    if let Some(o) = old.filter(|o| disk < o.disk) {
        return Err(usage(format!("a disk of {} cannot become smaller", gib(o.disk))));
    }
    let n = u.cpus.or(old.map(|o| o.cpus)).unwrap_or((cpus / 2).clamp(2, 4));
    if n == 0 || n > cpus.max(2) {
        return Err(usage(format!("--cpus {n}: this computer has {cpus}")));
    }
    Ok((n, memory, disk))
}

pub async fn run(d: Dev, json: bool, p: &Paint) -> Out {
    let f = folder()?;
    match d {
        Dev::Up(u) => up(&f, u, p).await,
        Dev::Status => status(&f, json).await,
        Dev::Trust { remove, yes } => trust::run(&f, remove, yes).await,
        Dev::Reset { all, yes } => reset(&f, all, yes).await,
        Dev::Upgrade { programs } => upgrade(&f, &programs).await,
        Dev::Down => {
            let was = down(&f).await?;
            Ok((
                if was { "The VM is off. Everything in it stays.\n" } else { "It does not run.\n" }.into(),
                0,
            ))
        }
        Dev::Remove { yes } => remove(&f, yes).await,
    }
}
/// `3.5 GiB`
fn gib(n: u64) -> String {
    let n = n as f64 / GIB as f64;
    if n < 10.0 { format!("{n:.1} GiB") } else { format!("{n:.0} GiB") }
}
fn say(t: impl std::fmt::Display) {
    eprintln!("{t}");
}
pub fn sure(yes: bool, what: &str) -> Result<(), Fault> {
    if yes {
        return Ok(());
    }
    if !io::stdin().is_terminal() {
        return Err(usage("nobody is here to confirm").fix("use a terminal, or --yes"));
    }
    eprint!("{what}\nType `yes` to go on: ");
    let mut l = String::new();
    let _ = io::stdin().read_line(&mut l);
    if l.trim() == "yes" { Ok(()) } else { Err(usage("nothing was done")) }
}

/// Random letters that only this user can read.
fn secret(p: &Path) -> Result<String, Fault> {
    if let Ok(t) = fs::read_to_string(p)
        && t.trim().len() == 64
    {
        return Ok(t.trim().into());
    }
    let mut b = [0u8; 32];
    let mut r = fs::File::open("/dev/urandom").map_err(at(Path::new("/dev/urandom")))?;
    io::Read::read_exact(&mut r, &mut b).map_err(at(p))?;
    let t: String = b.iter().map(|b| format!("{b:02x}")).collect();
    let mut f =
        fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(p).map_err(at(p))?;
    io::Write::write_all(&mut f, t.as_bytes()).map_err(at(p))?;
    Ok(t)
}
fn approver_key(f: &Path) -> Result<String, Fault> {
    let (key, public) = (f.join("approver"), f.join("approver.pub"));
    if !public.exists() {
        let _ = fs::remove_file(&key);
        let mut c = Command::new("ssh-keygen");
        c.args(["-q", "-t", "ed25519", "-N", "", "-C", "kermanich-dev", "-f"]).arg(&key);
        let ok = c.stdin(Stdio::null()).status().map_err(|e| fault(format!("ssh-keygen: {e}")))?.success();
        if !ok {
            return Err(fault("ssh-keygen made no key"));
        }
    }
    fs::read_to_string(&public).map_err(at(&public))
}
/// The programs for the VM as `parcel.raw`. Gives who vouches for them.
fn pack(f: &Path, p: &Programs) -> Result<String, Fault> {
    let (programs, origin) = release::for_dev(&p.source, p.from.as_deref())?;
    parts::parcel(&programs, &f.join("parcel.raw"))?;
    Ok(origin)
}

async fn up(f: &Path, u: Up, p: &Paint) -> Out {
    // Mistakes in the files first: nobody wants to wait for a VM and then hear of them.
    let swaps = image::wanted(&u.images)?;
    let wants = match &u.folder {
        Some(t) => Some(apply::installation(t)?),
        None => None,
    };
    if let Some(run) = running() {
        let s = Settings::read(f)?.unwrap_or_default();
        belongs(&s, wants.as_deref())?;
        if u.cpus.is_some() || u.memory.is_some() || u.disk.is_some() || u.awake.is_some() {
            say("New settings count from the next start: kermanich dev down, and then dev up again");
        }
        let _ = run;
    } else {
        start(f, &u, wants.as_deref()).await?;
    }
    remote::use_vm(f.join("run"));
    let Some(target) = u.folder else {
        return Ok((format!("{}\n", words(f).await?), 0));
    };
    apply::up(&target, swaps, u.follow, p).await
}
fn belongs(s: &Settings, wants: Option<&str>) -> Result<(), Fault> {
    match wants.filter(|w| *w != s.installation) {
        None => Ok(()),
        Some(w) => Err(fault(format!(
            "this target is for the installation `{w}`, and the one in the VM is `{}`",
            s.installation
        ))
        .fix(format!(
            "write `installation: {}` in its target.yaml, in a folder of its own for development. \
             Or: kermanich dev remove, and then dev up again",
            s.installation
        ))),
    }
}
/// Looks before each step, so that it can be cut off and called again.
async fn start(f: &Path, u: &Up, wants: Option<&str>) -> Result<(), Fault> {
    #[cfg(target_os = "linux")]
    let missing = qemu::missing();
    #[cfg(target_os = "macos")]
    let missing = vz::missing();
    if let Some(e) = missing {
        return Err(e);
    }
    let old = Settings::read(f)?;
    if let Some(o) = &old {
        belongs(o, wants)?;
    }
    let (all, free) = memory().ok_or_else(|| fault("cannot see how much memory this computer has"))?;
    let cpus = std::thread::available_parallelism().map_or(2, |n| n.get() as u32);
    let (cpus, memory, disk) = sizes(old.as_ref(), u, all, cpus)?;
    if free < memory + GIB {
        return Err(fault(format!(
            "the VM may take {} of memory, and only {} are free on this computer",
            gib(memory),
            gib(free)
        ))
        .fix("close something large, or give it less: --memory 3Gi"));
    }
    fs::DirBuilder::new().recursive(true).mode(0o700).create(f).map_err(at(f))?;
    if f.join("run/client.sock").as_os_str().len() > 100 {
        return Err(fault(format!("the path {} is too long for a socket", f.display()))
            .fix("KERMANICH_DEV_FOLDER=<a shorter one>"));
    }
    let new = !f.join("base.raw").exists();
    let room = rustix::fs::statvfs(f).map(|s| s.f_bavail * s.f_frsize).unwrap_or(u64::MAX);
    if new && room < 12 * GIB {
        return Err(fault(format!("the VM needs about 12 GiB of disk, and {} are free", gib(room))));
    }
    let mut s = Settings { cpus, memory, disk, ..old.unwrap_or_default() };
    s.awake = u.awake.unwrap_or(s.awake);
    if s.installation.is_empty() {
        s.installation = wants.unwrap_or("dev").into();
    }
    if !f.join("parcel.raw").exists() || s.programs.is_empty() {
        s.programs = pack(f, &u.programs)?;
    }
    if !f.join("system.raw").exists() {
        let image = parts::debian(f, &mut |l| say(l))?;
        say("Unpacking Debian");
        parts::system(&image, &f.join("system.raw"), disk)?;
        let word = secret(&f.join("word"))?;
        let told = parts::Told {
            installation: &s.installation,
            word: &word,
            approver: &approver_key(f)?,
            listen: &if cfg!(target_os = "macos") {
                format!("vsock::{}", door::PORT)
            } else {
                door::PORT.to_string()
            },
        };
        // A new name makes cloud-init begin anew.
        parts::seed(&f.join("seed.raw"), &told, &format!("{:x}", jiff::Timestamp::now().as_millisecond()))?;
    }
    parts::at_least(&f.join("system.raw"), disk)?;
    parts::at_least(&f.join("cache.raw"), disk)?;
    s.write(f)?;
    boot(f).await?;
    if new {
        first(f).await?;
        // Now nothing has been applied yet: `reset` comes back to this.
        say("Keeping this state for `kermanich dev reset`");
        down(f).await?;
        parts::copy(&f.join("system.raw"), &f.join("base.raw"))?;
        boot(f).await?;
    }
    answers(f, Duration::from_secs(180)).await
}
/// Starts the process that holds the VM, and waits until something in the VM answers.
async fn boot(f: &Path) -> Result<(), Fault> {
    say("Starting the VM");
    let own = std::env::current_exe().map_err(|e| fault(format!("this program: {e}")))?;
    #[cfg(target_os = "macos")]
    let own = vz::signed(&own, f)?;
    let p = f.join("machine.log");
    let log = fs::File::create(&p).map_err(at(&p))?;
    let other = log.try_clone().map_err(at(&p))?;
    let mut c = Command::new(own);
    c.arg("__machine").env("KERMANICH_DEV_FOLDER", f).stdin(Stdio::null()).stdout(log).stderr(other);
    let mut child = c.spawn().map_err(|e| fault(format!("cannot start it: {e}")))?;
    let began = Instant::now();
    let why = |t: &str| {
        let log = fs::read_to_string(&p).unwrap_or_default();
        let mut last = ends(&log, 5);
        let console = fs::read(f.join("console.log")).unwrap_or_default();
        let console = ends(&String::from_utf8_lossy(&console), 6);
        if !console.is_empty() {
            last.push("The last lines of its console:".into());
            last.extend(console);
        }
        fault(format!("{t}\n{}", last.join("\n")))
            .fix(format!("the VM itself writes to {}", f.join("console.log").display()))
    };
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            return Err(why("the VM did not start"));
        }
        if door::text(&f.join("run"), "facts").await.is_ok() {
            return Ok(());
        }
        if began.elapsed() > Duration::from_secs(240) {
            return Err(why("nothing in the VM answers"));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}
/// The last lines with something in them, without what moves the cursor of a terminal or colours it.
fn ends(log: &str, most: usize) -> Vec<String> {
    let plain = |l: &str| {
        let mut parts = l.split("\x1b[");
        let first = parts.next().unwrap_or("").to_owned();
        let rest = parts.map(|p| p.trim_start_matches(|c: char| c.is_ascii_digit() || ";?".contains(c)));
        clean(&rest.fold(first, |a, p| a + &p.chars().skip(1).collect::<String>())).trim().to_owned()
    };
    let mut l: Vec<String> = log.lines().rev().map(plain).filter(|l| !l.is_empty()).take(most).collect();
    l.reverse();
    l
}
/// The installation in the VM, with everything that it says.
async fn first(f: &Path) -> Result<(), Fault> {
    say("Installing kermanich in it. This takes some minutes");
    let mut l = BufReader::new(door::ask(&f.join("run"), "first").await?).lines();
    loop {
        match l.next_line().await {
            Ok(Some(l)) if l == ":done" => return Ok(()),
            Ok(Some(l)) if l == ":failed" => {
                return Err(fault("the installation in the VM did not work, see above")
                    .fix("kermanich dev remove, and then dev up again"));
            }
            Ok(Some(l)) => say(format!("  {}", clean(&l))),
            _ => {
                return Err(fault("the VM went away during its installation").fix("kermanich dev up goes on"));
            }
        }
    }
}
/// Waits for the core.
async fn answers(f: &Path, patience: Duration) -> Result<(), Fault> {
    let (socket, began) = (f.join("run/client.sock"), Instant::now());
    loop {
        let ask = kermanich_proto::wire::call::<_, Reply>(&socket, &Request::Status);
        match tokio::time::timeout(Duration::from_secs(5), ask).await {
            Ok(Ok(Reply::Status(_))) => return Ok(()),
            _ if began.elapsed() > patience => {
                return Err(fault("the VM runs, and the core in it does not answer")
                    .fix(format!("see {}", f.join("console.log").display())));
            }
            _ => tokio::time::sleep(Duration::from_millis(500)).await,
        }
    }
}
/// `false`: it did not run.
async fn down(f: &Path) -> Result<bool, Fault> {
    let run = f.join("run");
    let Ok(mut s) = door::ask(&run, "here down").await else { return Ok(false) };
    say("Stopping the VM");
    // The process ends when the VM is off, and then this connection does.
    let _ = tokio::time::timeout(Duration::from_secs(120), tokio::io::AsyncReadExt::read_u8(&mut s)).await;
    if door::ask(&run, "here status").await.is_ok() {
        return Err(fault("the VM does not stop").fix(format!("see {}", f.join("machine.log").display())));
    }
    Ok(true)
}

async fn reset(f: &Path, all: bool, yes: bool) -> Out {
    if Settings::read(f)?.is_none() {
        return Err(fault("there is no VM").fix("kermanich dev up"));
    }
    if all {
        trusted_no_more(f)?;
    }
    sure(yes, "Everything that was applied in the VM is lost, with all data in it.")?;
    down(f).await?;
    if all {
        trust::forget(f)?;
    }
    let gone: &[&str] = if all { &["system.raw", "base.raw", "cache.raw"] } else { &["system.raw"] };
    for n in gone {
        remove_file(&f.join(n))?;
    }
    if all || !f.join("base.raw").exists() {
        return Ok(("Reset. `kermanich dev up` makes everything again.\n".into(), 0));
    }
    parts::copy(&f.join("base.raw"), &f.join("system.raw"))?;
    boot(f).await?;
    answers(f, Duration::from_secs(180)).await?;
    // The state after the installation may have older programs than the VM had a moment ago.
    if f.join("newer").exists() {
        send_programs(f).await?;
    }
    Ok(("Reset. Nothing is applied.\n".into(), 0))
}
async fn send_programs(f: &Path) -> Result<(), Fault> {
    let parcel = f.join("parcel.raw");
    say("Upgrading the programs in the VM");
    door::send(&f.join("run"), "upgrade", fs::File::open(&parcel).map_err(at(&parcel))?).await?;
    answers(f, Duration::from_secs(180)).await
}
async fn upgrade(f: &Path, p: &Programs) -> Out {
    let mut s = Settings::read(f)?.ok_or_else(|| fault("there is no VM").fix("kermanich dev up"))?;
    if running().is_none() {
        return Err(fault("the VM does not run").fix("kermanich dev up"));
    }
    s.programs = pack(f, p)?;
    // Before it is done: if it is cut off, `reset` does it again.
    fs::write(f.join("newer"), "").map_err(at(f))?;
    send_programs(f).await?;
    s.write(f)?;
    Ok((format!("The VM has the new programs. Who vouches for them: {}\n", s.programs), 0))
}
fn remove_file(p: &Path) -> Result<(), Fault> {
    match fs::remove_file(p) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(at(p)(e)),
        _ => Ok(()),
    }
}
/// Before the certificates of the VM are gone for good.
fn trusted_no_more(f: &Path) -> Result<(), Fault> {
    if cfg!(target_os = "linux") && f.join("trusted").exists() {
        // The commands that take it back need a file from this folder.
        return Err(fault("this computer may still trust the certificates of the VM")
            .fix("kermanich dev trust --remove, and then this again"));
    }
    Ok(())
}
async fn remove(f: &Path, yes: bool) -> Out {
    // Only a folder that `up` has made, whatever the setting says.
    if !f.exists() || Settings::read(f)?.is_none() && !f.join("word").exists() {
        return Ok(("There is no VM.\n".into(), 0));
    }
    trusted_no_more(f)?;
    sure(yes, &format!("The VM and everything in it is deleted: {}", f.display()))?;
    down(f).await?;
    trust::forget(f)?;
    fs::remove_dir_all(f).map_err(at(f))?;
    Ok(("The VM is gone.\n".into(), 0))
}

async fn facts(f: &Path) -> Result<(serde_json::Value, serde_json::Value), Fault> {
    let run = f.join("run");
    let json = |t: String| serde_json::from_str::<serde_json::Value>(t.trim()).unwrap_or_default();
    let here = json(door::text(&run, "here status").await?);
    // A VM that stands still says nothing, and one that sleeps is not woken up for this.
    let there = match here["asleep"].is_string() {
        true => serde_json::Value::Null,
        false => door::text(&run, "here facts").await.map(json).unwrap_or_default(),
    };
    Ok((here, there))
}
/// What it takes on the disk of this computer, not what it may grow to.
fn takes(f: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let l = fs::read_dir(f).into_iter().flatten().flatten();
    l.filter_map(|e| e.metadata().ok()).map(|m| m.blocks() * 512).sum()
}
async fn status(f: &Path, json: bool) -> Out {
    let s = Settings::read(f)?;
    if running().is_none() {
        let word = if s.is_some() { "off" } else { "none" };
        let next = if s.is_some() {
            "it is off. Start it: kermanich dev up"
        } else {
            "there is none. Make one: kermanich dev up"
        };
        let j = serde_json::json!({"vm": word, "folder": f, "disk": takes(f)});
        return Ok((if json { format!("{j:#}\n") } else { format!("VM: {next}\n") }, 0));
    }
    if !json {
        return Ok((words(f).await? + "\n", 0));
    }
    let (here, there) = facts(f).await?;
    let word = match (here["paused"].is_string(), here["asleep"].is_string()) {
        (true, _) => "paused",
        (_, true) => "asleep",
        _ => "runs",
    };
    let j = serde_json::json!({"vm": word, "folder": f, "disk": takes(f), "settings": s, "here": here, "inside": there});
    Ok((format!("{j:#}\n"), 0))
}
async fn words(f: &Path) -> Result<String, Fault> {
    let s = Settings::read(f)?.unwrap_or_default();
    let (here, there) = facts(f).await?;
    let mut o = vec![match (here["paused"].as_str(), here["asleep"].as_str()) {
        (None, None) => {
            format!(
                "VM: runs, installation `{}`. Who vouches for its programs: {}",
                clean(&s.installation),
                clean(&s.programs)
            )
        }
        (Some(why), _) => format!("VM: paused: {why}"),
        (_, Some(why)) => format!("VM: asleep: {why}\n  the next command or request wakes it up"),
    }];
    let port = |of: u64| {
        let l = here["ports"].as_array()?;
        l.iter().find(|p| p[1] == of).and_then(|p| p[0].as_u64())
    };
    match (port(80), port(443)) {
        (Some(80), Some(443)) => {
            o.push("addresses: http and https, every name that ends with .localhost".into())
        }
        (Some(a), Some(b)) => {
            o.push(format!(
                "addresses: http at port {a}, https at port {b}, every name that ends with .localhost"
            ));
            if cfg!(target_os = "linux") {
                o.push(
                    "  80 and 443 would work after: sudo sysctl net.ipv4.ip_unprivileged_port_start=80"
                        .into(),
                );
            }
        }
        _ => o.push("addresses: none, all ports are taken by other programs".into()),
    }
    let n = |v: &serde_json::Value| v.as_u64().unwrap_or(0);
    let used = |v: &serde_json::Value| gib(n(&v["size"]).saturating_sub(n(&v["free"])));
    if there.is_object() {
        o.push(format!("memory: {} in use, {} at most", used(&there["memory"]), gib(s.memory)));
        o.extend(rest(&here["rest"]).filter(|_| cfg!(target_os = "macos")));
        o.push(format!(
            "disk: {} on this computer. In the VM {} of {} in use, and {} of images",
            gib(takes(f)),
            used(&there["system"]),
            gib(n(&there["system"]["size"])),
            used(&there["images"])
        ));
        if there["internet"] != true {
            o.push("internet: the VM has no way out. New images cannot be downloaded".into());
        }
    }
    o.push(match f.join("trusted").exists() {
        true => "certificates: this computer was told to trust them".into(),
        false => "certificates: a browser warns. `kermanich dev trust` changes that".into(),
    });
    Ok(o.join("\n"))
}

/// When it goes to sleep, or why it does not.
fn rest(r: &serde_json::Value) -> Option<String> {
    if let Some(why) = r["sleepless"].as_str() {
        return Some(format!("  it does not give memory back, because {why}"));
    }
    let (after, idle) = (r["after"].as_u64()?, r["idle"].as_u64()?);
    Some(match r["open"].as_u64()? {
        0 => {
            let left = after.saturating_sub(idle);
            let left = if left < 60 { format!("{left} s") } else { format!("{} min", left.div_ceil(60)) };
            format!("  it gives all of it back in {left}, if nobody uses it")
        }
        1 => "  it stays awake, because one connection to it is open".into(),
        n => format!("  it stays awake, because {n} connections to it are open"),
    })
}

/// What concerns the files of a target.
mod apply {
    use super::*;
    use crate::show::plan;
    use kermanich_control::check;
    use kermanich_file::{Files, swap};

    type Sent = Vec<(String, Vec<u8>)>;

    fn files(folder: &Path) -> Result<(String, Sent), Fault> {
        local::target(folder)
    }
    /// Which installation this target is for. Every mistake that can be seen without one is said here.
    pub fn installation(folder: &Path) -> Result<String, Fault> {
        let (target, l) = files(folder)?;
        looked(&target, &l).map(|c| c.installation)
    }
    fn looked(target: &str, l: &Sent) -> Result<check::Checked, Fault> {
        let all: Files = l.iter().cloned().collect();
        let c = check::target(target, &mut |c| match c {
            None => Ok(all.clone()),
            Some(c) => Err(format!(
                "a package from the commit {c} cannot be used in the VM, which has no repository"
            )),
        });
        let said = |p: &check::Problem| {
            let object = if p.object.is_empty() { String::new() } else { format!("{}: ", p.object) };
            let line = if p.line > 0 { format!(":{}", p.line) } else { String::new() };
            clean(&format!("{}{line}: {object}{}", p.file, p.text))
        };
        let errors: Vec<String> = c.problems.iter().filter(|p| p.error).map(said).collect();
        if errors.is_empty() {
            return Ok(c);
        }
        Err(Fault::new("BadFiles", errors.join("\n")).fix("correct the files. Nothing was changed"))
    }
    /// What no class of a laptop can do. Better said now than looked for later.
    pub fn cannot(target: &str, l: &Sent) -> Vec<String> {
        let all: Files = l.iter().cloned().collect();
        let seen = kermanich_file::look(target, &mut |_| Ok(all.clone()));
        let mut out = vec![];
        for d in seen.objects {
            let class = d.spec.get("class").and_then(Value::as_text).unwrap_or("");
            let why = match d.kind.as_str() {
                k if k.contains("::") => "objects of a cloud are not made here",
                "Bucket" => "there is no class for a bucket on a laptop yet",
                "Domain" if !class.is_empty() => {
                    "names are not published from here. Use one that ends with .localhost"
                }
                _ => continue,
            };
            out.push(format!("{}/{}: {why}", d.kind, d.name));
        }
        out
    }

    pub async fn up(folder: &Path, swaps: Vec<image::Swap>, stay: bool, p: &Paint) -> Out {
        let mut images = image::Images::new(folder_of_vm()?, swaps);
        let read = |images: &image::Images| Ok::<_, Fault>((files(folder)?, images.ids()?));
        let now = read(&images)?;
        for l in cannot(&now.0.0, &now.0.1) {
            say(format!("Not in the VM: {}", clean(&l)));
        }
        let first = once(&now.0, &mut images, p).await;
        if !stay {
            return first;
        }
        let show = |r: Out| match r {
            Ok((t, _)) => print!("{t}"),
            Err(f) => {
                f.text.lines().for_each(|l| eprintln!("error: {}", clean(l)));
                eprintln!("Nothing was changed.");
            }
        };
        show(first);
        say(format!("Following {}. Ctrl-C ends it, and everything goes on in the VM.", folder.display()));
        let images = std::cell::RefCell::new(images);
        let work = follow::follow(
            Some(now),
            || read(&images.borrow()),
            async |r| {
                let r = match r {
                    Ok(new) => {
                        // Nobody else borrows it here: `follow` reads only after this has ended.
                        let mut i = images.replace(image::Images::new(PathBuf::new(), vec![]));
                        let r = once(&new.0, &mut i, p).await;
                        images.replace(i);
                        r
                    }
                    Err(f) => Err(f.clone()),
                };
                show(r);
                true
            },
        );
        tokio::select! {
            () = work => {}
            _ = tokio::signal::ctrl_c() => {}
        }
        Ok((String::new(), 0))
    }
    fn folder_of_vm() -> Result<PathBuf, Fault> {
        Ok(super::folder()?.join("run"))
    }
    async fn once(now: &(String, Sent), images: &mut image::Images, p: &Paint) -> Out {
        let (target, l) = now;
        looked(target, l)?;
        let mut l = l.clone();
        for (repository, new) in images.ready().await? {
            let mut n = 0;
            for (_, b) in l.iter_mut().filter(|f| crate::files::is_yaml(Path::new(&f.0))) {
                if let Ok(t) = std::str::from_utf8(b) {
                    let (t, m) = swap::image(t, &repository, &new);
                    (*b, n) = (t.into_bytes(), n + m);
                }
            }
            if n == 0 {
                return Err(usage(format!(
                    "--image {repository}=…: no file names an image of this repository"
                ))
                .fix("write it as in the files, without tag and digest"));
            }
        }
        let began = Instant::now();
        match crate::ask(Request::Apply { files: l, target: target.clone(), expect: None }, 120.0).await? {
            Reply::Plan(x) => {
                let code = if x.waits_for.is_empty() { 0 } else { 3 };
                Ok((
                    format!("{}Applied in {:.1} s\n", plan(&x, true, p), began.elapsed().as_secs_f32()),
                    code,
                ))
            }
            _ => Err(crate::unexpected()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_last_lines_of_a_console_can_be_read() {
        let grub = "\x1b[H\x1b[J\x1b[1;1H  Booting `Debian GNU/Linux'\r\n\r\n\x1b[31mdead\x1b[0m\r\n\n";
        assert_eq!(ends(grub, 5), ["Booting `Debian GNU/Linux'", "dead"]);
        assert_eq!(ends("a\nb\nc\n", 2), ["b", "c"]);
        assert!(ends("\x1b[", 2).is_empty() && ends("\x1b[\u{e4}x", 2).len() == 1);
    }
    fn wish(a: &str) -> Up {
        use clap::Parser;
        #[derive(Parser)]
        struct P {
            #[command(flatten)]
            up: Up,
        }
        P::try_parse_from(a.split(' ')).unwrap().up
    }
    #[test]
    fn it_never_takes_more_than_its_share() {
        let of = |a: &str, old: Option<&Settings>, all: u64| sizes(old, &wish(a), all * GIB, 8);
        assert_eq!(of("up", None, 16).unwrap(), (4, 4 * GIB, 40 * GIB));
        assert_eq!(of("up", None, 128).unwrap().1, 8 * GIB);
        assert_eq!(of("up --memory 8Gi", None, 16).unwrap().1, 8 * GIB);
        for no in ["up --memory 9Gi", "up --memory 2Gi", "up --memory lots", "up --cpus 9", "up --cpus 0"] {
            assert!(of(no, None, 16).is_err(), "{no}");
        }
        assert!(of("up", None, 8).unwrap_err().fix.contains("--memory 3Gi"));
        assert_eq!(of("up --memory 3Gi", None, 8).unwrap().1, 3 * GIB);
        let old = Settings { cpus: 3, memory: 5 * GIB, disk: 50 * GIB, ..Default::default() };
        assert_eq!(of("up", Some(&old), 16).unwrap(), (3, 5 * GIB, 50 * GIB));
        assert!(of("up --disk 40Gi", Some(&old), 16).is_err());
        assert_eq!(of("up --disk 60Gi", Some(&old), 16).unwrap().2, 60 * GIB);
    }
    #[test]
    fn this_computer_has_memory() {
        let (all, free) = memory().unwrap();
        assert!(all > GIB && free < all, "{all} {free}");
    }
    #[test]
    fn a_target_for_another_installation_stops() {
        let s = Settings { installation: "laptop".into(), ..Default::default() };
        assert!(belongs(&s, None).is_ok() && belongs(&s, Some("laptop")).is_ok());
        assert!(belongs(&s, Some("production")).unwrap_err().text.contains("`production`"));
    }
    #[test]
    fn what_a_laptop_cannot_do_is_named() {
        let t = "target: 01k9x3m7q2v8r4t6w0y1z5abcd\ninstallation: laptop\nnamespace: /shop\n";
        let o = "kind: Bucket\nname: a\nspec: {class: aws}\n---\nkind: \"AWS::SQS::Queue\"\nname: q\n---\nkind: Config\nname: c\nspec: {values: {a: b}}\n";
        let l = vec![("t/target.yaml".into(), t.into()), ("t/a.yaml".into(), o.into())];
        let c = apply::cannot("t", &l);
        assert_eq!(c.len(), 2, "{c:?}");
    }
    #[test]
    fn the_word_stays_and_is_private() {
        use std::os::unix::fs::MetadataExt;
        let p = std::env::temp_dir().join(format!("kerm-word-{}", std::process::id()));
        let a = secret(&p).unwrap();
        assert!(a.len() == 64 && a == secret(&p).unwrap() && fs::metadata(&p).unwrap().mode() & 0o077 == 0);
        fs::remove_file(p).unwrap();
    }
}
