//! `kermanich __machine`: the one process that holds the VM, its ports and the way to its door. It ends when the VM
//! ends. All other commands find it by a folder that only this user can open.
use super::{Settings, door, fault};
use crate::{Out, files::at};
use kermanich_proto::{Fault, wire};
use std::{
    fs::{self, File},
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex as Plain},
    time::{Duration, Instant, SystemTime},
};
use tokio::{
    io::{AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, UnixListener, UnixStream},
    signal::unix::{SignalKind, signal},
    sync::{Mutex, mpsc},
};

const GIB: u64 = 1 << 30;
/// How long the VM may take to stop by itself.
const PATIENCE: Duration = Duration::from_secs(90);

/// The VM, whatever holds it.
pub enum Vm {
    #[cfg(target_os = "linux")]
    Qemu(Box<super::qemu::Vm>),
    #[cfg(target_os = "macos")]
    Apple(Box<super::vz::Vm>),
    /// Only the door, on a port of this computer.
    #[cfg(test)]
    Fake { port: u16, ended: bool, asleep: bool },
}
impl Vm {
    async fn start(folder: &Path, s: &Settings) -> Result<Vm, Fault> {
        #[cfg(target_os = "linux")]
        return super::qemu::Vm::start(folder, s).await.map(|v| Vm::Qemu(Box::new(v)));
        #[cfg(target_os = "macos")]
        return super::vz::Vm::start(folder, s).await.map(|v| Vm::Apple(Box::new(v)));
    }
    async fn dial(&self) -> io::Result<UnixStream> {
        match self {
            #[cfg(target_os = "linux")]
            Vm::Qemu(v) => v.dial().await,
            #[cfg(target_os = "macos")]
            Vm::Apple(v) => v.dial().await,
            #[cfg(test)]
            Vm::Fake { asleep: true, .. } => Err(io::ErrorKind::NotConnected.into()),
            #[cfg(test)]
            Vm::Fake { port, .. } => {
                door::stream(tokio::net::TcpStream::connect(("127.0.0.1", *port)).await?.into_std()?)
            }
        }
    }
    fn ended(&mut self) -> bool {
        match self {
            #[cfg(target_os = "linux")]
            Vm::Qemu(v) => v.ended(),
            #[cfg(target_os = "macos")]
            Vm::Apple(v) => v.ended(),
            #[cfg(test)]
            Vm::Fake { ended, .. } => *ended,
        }
    }
    async fn pause(&self, yes: bool) -> io::Result<()> {
        match self {
            #[cfg(target_os = "linux")]
            Vm::Qemu(v) => {
                if yes {
                    v.pause().await
                } else {
                    v.resume().await
                }
            }
            #[cfg(target_os = "macos")]
            Vm::Apple(v) => {
                if yes {
                    v.pause().await
                } else {
                    v.resume().await
                }
            }
            #[cfg(test)]
            Vm::Fake { .. } => Ok(()),
        }
    }
    /// Something in it has answered, so the system starts.
    async fn came_up(&self) -> io::Result<()> {
        match self {
            #[cfg(target_os = "linux")]
            Vm::Qemu(v) => v.came_up().await,
            #[cfg(target_os = "macos")]
            Vm::Apple(_) => Ok(()),
            #[cfg(test)]
            Vm::Fake { .. } => Ok(()),
        }
    }
    /// Why its memory cannot go to the disk. `None`: it can.
    fn sleepless(&self) -> Option<String> {
        match self {
            #[cfg(target_os = "linux")]
            Vm::Qemu(_) => Some("QEMU gives back by itself what the VM does not use".into()),
            #[cfg(target_os = "macos")]
            Vm::Apple(v) => v.sleepless.clone(),
            #[cfg(test)]
            Vm::Fake { .. } => None,
        }
    }
    fn asleep(&self) -> bool {
        match self {
            #[cfg(target_os = "linux")]
            Vm::Qemu(_) => false,
            #[cfg(target_os = "macos")]
            Vm::Apple(v) => v.asleep(),
            #[cfg(test)]
            Vm::Fake { asleep, .. } => *asleep,
        }
    }
    async fn sleep(&mut self) -> io::Result<()> {
        match self {
            #[cfg(target_os = "linux")]
            Vm::Qemu(_) => Err(io::ErrorKind::Unsupported.into()),
            #[cfg(target_os = "macos")]
            Vm::Apple(v) => v.sleep().await,
            #[cfg(test)]
            Vm::Fake { asleep, .. } => {
                *asleep = true;
                Ok(())
            }
        }
    }
    /// `false`: it had to start anew, like after a loss of power.
    async fn wake(&mut self) -> Result<bool, Fault> {
        match self {
            #[cfg(target_os = "linux")]
            Vm::Qemu(_) => Ok(true),
            #[cfg(target_os = "macos")]
            Vm::Apple(v) => v.wake().await,
            #[cfg(test)]
            Vm::Fake { asleep, .. } => {
                *asleep = false;
                Ok(true)
            }
        }
    }
    async fn kill(&mut self) {
        match self {
            #[cfg(target_os = "linux")]
            Vm::Qemu(v) => v.kill().await,
            #[cfg(target_os = "macos")]
            Vm::Apple(v) => v.kill().await,
            #[cfg(test)]
            Vm::Fake { ended, .. } => *ended = true,
        }
    }
}

/// When it goes to sleep. A Mac does not get back what a VM has once used in any other way.
#[derive(Clone, Copy)]
pub struct Rest {
    /// So long nobody wanted anything.
    after: Duration,
    /// The same while macOS says that memory is short.
    pressed: Duration,
    /// Memory of the VM: so much goes to the disk, and so much has to be free to wake up.
    memory: u64,
}
impl Rest {
    fn of(s: &Settings) -> Option<Rest> {
        let min = |n: u64| Duration::from_secs(n * 60);
        // So that a test does not wait for half an hour.
        let test = std::env::var("KERMANICH_DEV_REST").ok().and_then(|t| t.parse().ok());
        let after = test.map_or(min(30), Duration::from_secs);
        (!s.awake).then(|| Rest { after, pressed: after.min(min(2)), memory: s.memory })
    }
    fn now(&self, idle: Duration, pressed: impl FnOnce() -> bool) -> bool {
        // Only now and then, because asking for the pressure starts a program.
        idle >= self.after || idle >= self.pressed && idle.as_secs().is_multiple_of(10) && pressed()
    }
}
/// 1: all is well, 2: a warning, 4: critical.
fn pressed() -> bool {
    let c = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "kern.memorystatus_vm_pressure_level"])
        .output();
    c.is_ok_and(|o| matches!(o.stdout.trim_ascii(), b"2" | b"4"))
}
/// Counts a connection for as long as it is there.
struct Use<'a>(&'a Host);
impl Drop for Use<'_> {
    fn drop(&mut self) {
        let mut u = self.0.used.lock().unwrap_or_else(|e| e.into_inner());
        *u = (u.0 - 1, Instant::now());
    }
}

struct Host {
    word: String,
    vm: Mutex<Vm>,
    /// Why it stands still.
    paused: Plain<Option<String>>,
    /// Why it sleeps, or could not wake up.
    asleep: Plain<Option<String>>,
    /// Connections that are open, and when the last one ended.
    used: Plain<(usize, Instant)>,
    rest: Option<Rest>,
    /// Why it never sleeps, or did not when it should have.
    sleepless: Plain<Option<String>>,
    /// Port of the laptop, and that of the VM which it leads to.
    ports: Vec<(u16, u16)>,
    began: SystemTime,
    down: mpsc::Sender<()>,
}

/// `check`: only asks macOS whether it would take this VM, from the signed copy. Nothing is started.
pub async fn run(folder: PathBuf, check: bool) -> Out {
    #[cfg(target_os = "macos")]
    if check {
        let own = std::env::current_exe().map_err(|e| fault(format!("this program: {e}")))?;
        if !own.ends_with(super::vz::COPY) {
            let mut c = std::process::Command::new(super::vz::signed(&own, &folder)?);
            let o = c.args(["__machine", "--check"]).env("KERMANICH_DEV_FOLDER", &folder).output();
            let o = o.map_err(|e| fault(format!("the signed copy: {e}")))?;
            let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_owned();
            return if o.status.success() {
                Ok((text(&o.stdout) + "\n", 0))
            } else {
                Err(fault(text(&o.stderr)))
            };
        }
        let s = Settings::read(&folder)?.ok_or_else(|| fault("there is no VM").fix("kermanich dev up"))?;
        let rest = match super::vz::check(&folder, &s)? {
            None => "It can sleep".into(),
            Some(why) => format!("It cannot sleep: {why}"),
        };
        return Ok((format!("macOS accepts the VM. {rest}\n"), 0));
    }
    let _ = check;
    // Closing the terminal must not end the VM.
    let _ = rustix::process::setsid();
    let s = Settings::read(&folder)?.ok_or_else(|| fault("there is no VM").fix("kermanich dev up"))?;
    let run = folder.join("run");
    fs::create_dir_all(&run).map_err(at(&run))?;
    let lock = File::options().create(true).append(true).open(run.join("lock")).map_err(at(&run))?;
    if rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive).is_err() {
        return Err(fault("the VM runs already"));
    }
    let word = fs::read_to_string(folder.join("word")).map_err(at(&folder.join("word")))?.trim().to_owned();
    let vm = Vm::start(&folder, &s).await?;
    serve(&folder, word, vm, Rest::of(&s)).await?;
    drop(lock);
    Ok((String::new(), 0))
}

/// The first that can be had. The laptop may have a program there already.
async fn port(wanted: impl Iterator<Item = u16>) -> Option<(u16, Vec<TcpListener>)> {
    for p in wanted {
        // Linux gives a port on one address. macOS gives those below 1024 to everybody, but only on all addresses.
        let all = cfg!(target_os = "macos") && p < 1024;
        let v4 = if all { Ipv4Addr::UNSPECIFIED } else { Ipv4Addr::LOCALHOST };
        let v6 = if all { Ipv6Addr::UNSPECIFIED } else { Ipv6Addr::LOCALHOST };
        let Ok(first) = TcpListener::bind(SocketAddr::new(v4.into(), p)).await else { continue };
        let mut l = vec![first];
        // Browsers ask `.localhost` over IPv6 first, and go on without it.
        l.extend(TcpListener::bind(SocketAddr::new(v6.into(), p)).await.ok());
        return Some((p, l));
    }
    None
}
fn from_here(a: IpAddr) -> bool {
    a.is_loopback() || matches!(a, IpAddr::V6(v) if v.to_ipv4_mapped().is_some_and(|v| v.is_loopback()))
}

pub async fn serve(folder: &Path, word: String, vm: Vm, rest: Option<Rest>) -> Result<(), Fault> {
    let run = folder.join("run");
    let mut doors = vec![];
    for (name, what) in [("client.sock", Some("core")), ("login.sock", Some("ui")), ("door.sock", None)] {
        let p = run.join(name);
        let _ = fs::remove_file(&p);
        doors.push((UnixListener::bind(&p).map_err(at(&p))?, what));
    }
    let (mut ports, mut listens) = (vec![], vec![]);
    for (to, others) in [(80, 8080..8100), (443, 8443..8463), (7600, 7600..7620)] {
        let first = (to != 7600).then_some(to);
        if let Some((p, l)) = port(first.into_iter().chain(others)).await {
            ports.push((p, to));
            listens.extend(l.into_iter().map(|l| (l, to)));
        }
    }
    let (down, mut wants_down) = mpsc::channel(1);
    let sleepless = match &rest {
        None => Some("it was told to stay awake".into()),
        Some(_) => vm.sleepless(),
    };
    if let Some(why) = &sleepless {
        eprintln!("{} it does not sleep: {why}", jiff::Timestamp::now());
    }
    let host = Arc::new(Host {
        word,
        vm: Mutex::new(vm),
        paused: Plain::new(None),
        asleep: Plain::new(None),
        used: Plain::new((0, Instant::now())),
        rest: rest.filter(|_| sleepless.is_none()),
        sleepless: Plain::new(sleepless),
        ports,
        began: SystemTime::now(),
        down,
    });
    let mut tasks = tokio::task::JoinSet::new();
    for (l, what) in doors {
        let host = host.clone();
        tasks.spawn(async move {
            loop {
                match l.accept().await {
                    Ok((s, _)) => drop(tokio::spawn(host.clone().near(s, what))),
                    Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                }
            }
        });
    }
    for (l, to) in listens {
        let host = host.clone();
        tasks.spawn(async move {
            loop {
                match l.accept().await {
                    Ok((mut s, from)) if from_here(from.ip()) => {
                        let host = host.clone();
                        tokio::spawn(async move {
                            let _use = host.uses();
                            if let Ok(mut far) = host.far(&format!("port {to}")).await
                                && door::line(&mut far).await.is_ok_and(|l| l == "ok")
                            {
                                let _ = copy_bidirectional(&mut s, &mut far).await;
                            }
                        });
                    }
                    // Somebody in the network of the laptop. Nothing here is meant for them.
                    Ok(_) => {}
                    Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                }
            }
        });
    }
    let sig = |k| signal(k).map_err(|e| fault(format!("signals: {e}")));
    let (mut term, mut int) = (sig(SignalKind::terminate())?, sig(SignalKind::interrupt())?);
    let mut clock = Clock::new();
    let mut every = tokio::time::interval(Duration::from_secs(1));
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut leaves: Option<Instant> = None;
    let mut came = false;
    loop {
        let go = tokio::select! {
            _ = every.tick() => false,
            _ = wants_down.recv() => true,
            _ = term.recv() => true,
            _ = int.recv() => true,
        };
        if go && leaves.is_none() {
            host.hold(None).await;
            // One that sleeps wakes up for this, because only then it can stop properly.
            if let Err(e) = host.say("stop").await {
                eprintln!("{} cannot tell the VM to stop: {e}", jiff::Timestamp::now());
            }
            if host.vm.lock().await.asleep() {
                break;
            }
            leaves = Some(Instant::now());
        }
        if host.vm.lock().await.ended() {
            if !came && leaves.is_none() {
                eprintln!("{} the VM ended before anything in it answered", jiff::Timestamp::now());
            }
            break;
        }
        if leaves.is_some_and(|l| l.elapsed() > PATIENCE) {
            eprintln!("{} the VM did not stop by itself", jiff::Timestamp::now());
            host.vm.lock().await.kill().await;
            break;
        }
        if leaves.is_none() {
            let time = format!("time {}", jiff::Timestamp::now().as_millisecond());
            if !came && host.say(&time).await.is_ok() {
                came = true;
                if let Some((here, _)) = host.ports.iter().find(|p| p.1 == 443) {
                    // A VM with older programs does not know it. Then redirects lead to 443, as before.
                    let said = host.say(&format!("outside {here}")).await.unwrap_or_else(|e| e.to_string());
                    if said != "ok" {
                        eprintln!(
                            "{} the VM does not know the port for https: {said}",
                            jiff::Timestamp::now()
                        );
                    }
                }
                if let Err(e) = host.vm.lock().await.came_up().await {
                    eprintln!("{} if the VM starts anew, it goes off: {e}", jiff::Timestamp::now());
                }
            }
            host.watch(folder, &mut clock).await;
        }
    }
    tasks.shutdown().await;
    for n in ["client.sock", "login.sock", "door.sock"] {
        let _ = fs::remove_file(run.join(n));
    }
    Ok(())
}

/// Compares the clock with one that stands still while the laptop sleeps.
struct Clock(SystemTime, Instant);
impl Clock {
    fn new() -> Clock {
        Clock(SystemTime::now(), Instant::now())
    }
    /// How far they went apart since the last time.
    fn jump(&mut self, now: SystemTime, still: Instant) -> Duration {
        let went = now.duration_since(self.0).unwrap_or_default();
        let jump = went.saturating_sub(still.duration_since(self.1));
        *self = Clock(now, still);
        jump
    }
}
/// Below one it stops before a write fails, and it does not start and stop all the time around a single number.
fn too_full(free: u64, paused: bool) -> bool {
    free < if paused { 2 * GIB } else { GIB }
}

impl Host {
    fn uses(&self) -> Use<'_> {
        self.used.lock().unwrap_or_else(|e| e.into_inner()).0 += 1;
        Use(self)
    }
    /// The VM, awake. `must`: also if there is little memory.
    async fn awake(&self, must: bool) -> io::Result<tokio::sync::MutexGuard<'_, Vm>> {
        let mut vm = self.vm.lock().await;
        if !vm.asleep() {
            return Ok(vm);
        }
        let need = self.rest.map_or(0, |r| r.memory);
        if let Some((_, free)) = super::memory()
            && free < need
            && !must
        {
            let why = format!(
                "the VM sleeps and may take {} of memory, and only {} are free on this computer. Close something large",
                super::gib(need),
                super::gib(free)
            );
            *self.asleep.lock().unwrap_or_else(|e| e.into_inner()) = Some(why.clone());
            return Err(io::Error::other(why));
        }
        let whole = vm.wake().await.map_err(|f| io::Error::other(f.text))?;
        eprintln!(
            "{} woke up{}",
            jiff::Timestamp::now(),
            if whole { "" } else { ", like after a loss of power" }
        );
        *self.asleep.lock().unwrap_or_else(|e| e.into_inner()) = None;
        // Its clock stood still. And if it had to start anew, this waits until somebody answers.
        let until = Instant::now() + Duration::from_secs(if whole { 10 } else { 180 });
        loop {
            let time = format!("time {}", jiff::Timestamp::now().as_millisecond());
            let set = async { door::line(&mut self.talk(&vm, &time).await?).await };
            match tokio::time::timeout(Duration::from_secs(5), set).await {
                Ok(Ok(_)) => return Ok(vm),
                _ if Instant::now() > until => {
                    return Err(io::Error::other("the VM woke up, and nothing in it answers"));
                }
                _ => tokio::time::sleep(Duration::from_millis(200)).await,
            }
        }
    }
    async fn talk(&self, vm: &Vm, what: &str) -> io::Result<UnixStream> {
        let mut s = vm.dial().await?;
        s.write_all(format!("{}\n{what}\n", self.word).as_bytes()).await?;
        Ok(s)
    }
    /// Gives its memory back if nobody needs it now.
    async fn tire(&self, folder: &Path) {
        let Some(r) = self.rest else { return };
        if !r.now(self.idle(), pressed) {
            return;
        }
        let room = rustix::fs::statvfs(folder).is_ok_and(|s| s.f_bavail * s.f_frsize > r.memory + 2 * GIB);
        let mut vm = self.vm.lock().await;
        // Somebody may have come while this waited.
        if vm.asleep() || self.idle() < r.pressed {
            return;
        }
        let end = if room {
            vm.sleep().await
        } else {
            Err(io::Error::other("the disk has no room for its memory"))
        };
        match end {
            Ok(()) => {
                *self.sleepless.lock().unwrap_or_else(|e| e.into_inner()) = None;
                let why = "nobody used it for a while, so its memory went to the disk";
                eprintln!("{} sleeps: {why}", jiff::Timestamp::now());
                *self.asleep.lock().unwrap_or_else(|e| e.into_inner()) = Some(why.into());
            }
            Err(e) => {
                eprintln!("{} cannot sleep: {e}", jiff::Timestamp::now());
                *self.sleepless.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some(format!("the last try failed: {e}"));
                // Not again in the next second.
                self.used.lock().unwrap_or_else(|e| e.into_inner()).1 = Instant::now();
            }
        }
    }
    /// So long nobody wanted anything. An open connection is somebody who does.
    fn idle(&self) -> Duration {
        match *self.used.lock().unwrap_or_else(|e| e.into_inner()) {
            (0, last) => last.elapsed(),
            _ => Duration::ZERO,
        }
    }
    async fn far(&self, what: &str) -> io::Result<UnixStream> {
        if let Some(why) = self.paused.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            return Err(io::Error::other(why));
        }
        let vm = self.awake(false).await?;
        self.talk(&vm, what).await
    }
    async fn say(&self, what: &str) -> io::Result<String> {
        // Outside of the time limit: a VM that wakes up must not be stopped half way.
        drop(self.awake(true).await?);
        let work = async { door::line(&mut self.far(what).await?).await };
        tokio::time::timeout(Duration::from_secs(5), work).await.map_err(|_| io::ErrorKind::TimedOut)?
    }
    /// `what`: this socket leads there. Without it the first line says it.
    async fn near(self: Arc<Self>, mut s: UnixStream, what: Option<&'static str>) {
        let line = match what {
            Some(w) => w.to_owned(),
            None => match door::line(&mut s).await {
                Ok(l) => l,
                Err(_) => return,
            },
        };
        // Asking how it is does not keep it awake, and does not wake it up.
        let _use = (!line.starts_with("here ")).then(|| self.uses());
        match line.as_str() {
            "here status" => {
                let paused = self.paused.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let asleep = self.asleep.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let sleepless = self.sleepless.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let open = self.used.lock().unwrap_or_else(|e| e.into_inner()).0;
                let rest = serde_json::json!({"open": open, "idle": self.idle().as_secs(),
                    "after": self.rest.map(|r| r.after.as_secs()), "sleepless": sleepless});
                let j = serde_json::json!({"ports": self.ports, "paused": paused, "asleep": asleep, "process": std::process::id(), "rest": rest,
                    "seconds": self.began.elapsed().unwrap_or_default().as_secs()});
                let _ = s.write_all(format!("ok\n{j}\n").as_bytes()).await;
            }
            "here facts" => {
                let far = async {
                    let vm = self.vm.lock().await;
                    // `dial` says no if it sleeps, and nothing here wakes it up.
                    self.talk(&vm, "facts").await
                };
                if let Ok(Ok(mut far)) = tokio::time::timeout(Duration::from_secs(5), far).await {
                    let _ = copy_bidirectional(&mut s, &mut far).await;
                }
            }
            "here down" => {
                let _ = self.down.try_send(());
                let _ = s.write_all(b"ok\n").await;
                // Whoever asked waits for the end of this connection, and that is the end of this process.
                std::future::pending::<()>().await;
            }
            l => match self.far(l).await {
                Ok(mut far) => {
                    // A socket of a command expects its core and no `ok`.
                    if what.is_none() || door::line(&mut far).await.is_ok_and(|l| l == "ok") {
                        let _ = copy_bidirectional(&mut s, &mut far).await;
                    }
                }
                Err(e) if what.is_none() => drop(s.write_all(format!("error {e}\n").as_bytes()).await),
                // A command waits for its core here, so the reason comes in the words of the core.
                Err(e) if l == "core" => {
                    let ask = wire::question::<serde::de::IgnoredAny>(s);
                    if let Ok(Some((s, _))) = tokio::time::timeout(Duration::from_secs(5), ask).await {
                        wire::refuse(s, fault(e.to_string()).fix("kermanich dev status")).await;
                    }
                }
                Err(_) => {}
            },
        }
    }
    async fn hold(&self, why: Option<String>) {
        let before = self.paused.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        if before == why.is_some() {
            return;
        }
        match self.vm.lock().await.pause(why.is_some()).await {
            Ok(()) => {
                eprintln!("{} {}", jiff::Timestamp::now(), why.as_deref().unwrap_or("goes on"));
                *self.paused.lock().unwrap_or_else(|e| e.into_inner()) = why;
            }
            Err(e) => eprintln!("{} cannot pause or go on: {e}", jiff::Timestamp::now()),
        }
    }
    async fn watch(&self, folder: &Path, clock: &mut Clock) {
        self.tire(folder).await;
        // It writes nothing, and its clock is set when it wakes up.
        if self.asleep.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
            clock.jump(SystemTime::now(), Instant::now());
            return;
        }
        let free = rustix::fs::statvfs(folder).map(|s| s.f_bavail * s.f_frsize);
        let paused = self.paused.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        // Unreadable is no reason to stop.
        if let Ok(free) = free {
            let why = "the disk of the laptop is nearly full, so the VM stands still until 2 GiB are free";
            self.hold(too_full(free, paused).then(|| why.into())).await;
        }
        let jump = clock.jump(SystemTime::now(), Instant::now());
        if jump > Duration::from_secs(2) || paused {
            let now = jiff::Timestamp::now().as_millisecond();
            let _ = self.say(&format!("time {now}")).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::inside::{Rooms, door as inside};
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn sleep_is_a_jump_and_a_busy_second_is_none() {
        let (t, i) = (SystemTime::now(), Instant::now());
        let mut c = Clock(t, i);
        let s = Duration::from_secs;
        assert_eq!(c.jump(t + s(9), i + s(9)), s(0));
        assert_eq!(c.jump(t + s(3600), i + s(10)), s(3590));
        // Somebody set the clock back.
        assert_eq!(c.jump(t, i + s(11)), s(0));
        assert!(!too_full(3 * GIB / 2, false) && too_full(3 * GIB / 2, true));
        assert!(too_full(GIB - 1, false) && !too_full(2 * GIB, true));
        assert!(from_here("::ffff:127.0.0.1".parse().unwrap()) && !from_here("192.0.2.7".parse().unwrap()));
    }

    #[test]
    fn it_sleeps_after_a_while_and_sooner_if_memory_is_short() {
        let r = Rest::of(&Settings::default()).unwrap();
        let min = |n: u64| Duration::from_secs(n * 60);
        assert!(!r.now(min(29), || false) && r.now(min(30), || false));
        assert!(!r.now(min(1), || true) && r.now(min(2), || true));
        assert!(Rest::of(&Settings { awake: true, ..Default::default() }).is_none());
    }

    /// The door of a machine without a VM, and the process that holds it.
    async fn both_ends(
        name: &str,
        word: &str,
        rest: Option<Rest>,
    ) -> (PathBuf, u16, tokio::task::JoinHandle<Result<(), Fault>>) {
        let f = PathBuf::from(format!("/tmp/kd-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&f);
        fs::create_dir_all(f.join("run")).unwrap();
        let r = Rooms {
            word: f.join("word"),
            core: f.join("core"),
            ui: f.join("ui"),
            state: f.clone(),
            built: f.join("built"),
            authority: f.join("authority"),
            key: f.join("key"),
            kept: f.join("kept"),
        };
        fs::write(&r.word, format!("{word}\n")).unwrap();
        fs::write(&r.authority, "a certificate\n").unwrap();
        fs::write(&r.key, "a key\n").unwrap();
        let core = UnixListener::bind(&r.core).unwrap();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = core.accept().await {
                let mut b = [0; 5];
                s.read_exact(&mut b).await.unwrap();
                s.write_all(&b.map(|b| b.to_ascii_uppercase())).await.unwrap();
            }
        });
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(inside(l.into(), r));
        let vm = Vm::Fake { port, ended: false, asleep: false };
        let (g, w) = (f.clone(), word.to_owned());
        let host = tokio::spawn(async move { serve(&g, w, vm, rest).await });
        let run = f.join("run");
        for _ in 0..100 {
            if run.join("door.sock").exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        (f, port, host)
    }
    /// The connection stays open for as long as the caller keeps it.
    async fn hello(run: &Path) -> UnixStream {
        let mut s = UnixStream::connect(run.join("client.sock")).await.unwrap();
        s.write_all(b"hello").await.unwrap();
        let mut b = [0; 5];
        s.read_exact(&mut b).await.unwrap();
        assert_eq!(&b, b"HELLO");
        s
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn it_sleeps_when_nobody_needs_it_and_the_next_command_wakes_it() {
        let rest =
            |memory| Some(Rest { after: Duration::from_secs(1), pressed: Duration::from_secs(1), memory });
        // Asks all the time, both things that `dev status` asks, and that must not keep it awake.
        let asleep = |run: PathBuf| async move {
            let _ = door::text(&run, "here facts").await;
            let t = door::text(&run, "here status").await.unwrap();
            serde_json::from_str::<serde_json::Value>(&t).unwrap()["asleep"].as_str().map(str::to_owned)
        };
        let until = |run: PathBuf| async move {
            for _ in 0..100 {
                if asleep(run.clone()).await.is_some() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            panic!("it does not sleep");
        };
        let (f, _, host) = both_ends("rest", &"w".repeat(64), rest(0)).await;
        let run = f.join("run");
        until(run.clone()).await;
        let open = hello(&run).await;
        // Somebody holds a connection, so it stays awake.
        tokio::time::sleep(Duration::from_millis(2500)).await;
        assert_eq!(asleep(run.clone()).await, None);
        let t = door::text(&run, "here status").await.unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&t).unwrap()["rest"]["open"], 1, "it says why");
        assert!(door::text(&run, "here facts").await.unwrap().contains("memory"), "and what is in it");
        drop(open);
        until(run.clone()).await;
        assert_eq!(door::text(&run, "authority").await.unwrap(), "a certificate\n");
        host.abort();
        let _ = fs::remove_dir_all(f);
    }

    /// The reason comes to an ordinary command as an answer of the core, and not as a connection that ends.
    #[tokio::test]
    async fn a_command_hears_why_the_vm_does_not_wake_up() {
        let f = PathBuf::from(format!("/tmp/kd-why-{}", std::process::id()));
        let _ = fs::remove_dir_all(&f);
        fs::create_dir_all(&f).unwrap();
        let rest = Rest { after: Duration::ZERO, pressed: Duration::ZERO, memory: u64::MAX };
        let host = Arc::new(Host {
            word: "w".repeat(64),
            vm: Mutex::new(Vm::Fake { port: 1, ended: false, asleep: true }),
            paused: Plain::new(None),
            asleep: Plain::new(Some("nobody used it".into())),
            used: Plain::new((0, Instant::now())),
            rest: Some(rest),
            sleepless: Plain::new(None),
            ports: vec![],
            began: SystemTime::now(),
            down: mpsc::channel(1).0,
        });
        let l = UnixListener::bind(f.join("s")).unwrap();
        let h = host.clone();
        tokio::spawn(async move { h.near(l.accept().await.unwrap().0, Some("core")).await });
        use kermanich_proto::client::{Reply, Request};
        let e = wire::call::<_, Reply>(&f.join("s"), &Request::Status).await.unwrap_err();
        assert!(e.text.contains("only") && e.text.contains("free on this computer"), "{e:?}");
        assert!(host.vm.lock().await.asleep());
        let _ = fs::remove_dir_all(f);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_command_reaches_the_core_through_the_door() {
        let word = "w".repeat(64);
        let (f, port, host) = both_ends("door", &word, None).await;
        let run = f.join("run");
        drop(hello(&run).await);
        assert_eq!(door::text(&run, "authority").await.unwrap(), "a certificate\n");
        assert!(door::text(&run, "open sesame").await.unwrap_err().text.contains("does not know `open`"));
        let status = door::text(&run, "here status").await.unwrap();
        assert!(status.contains("\"paused\":null"), "{status}");
        // What the VM refuses comes back with its reason, also when a lot was sent.
        let e = door::send(&run, "image", io::Cursor::new(vec![7u8; 3 << 20])).await.unwrap_err();
        assert!(e.text.contains("cannot be read"), "{e:?}");
        fs::write(f.join("log"), "one\ntwo\nthr").unwrap();
        fs::write(f.join("done"), "").unwrap();
        assert_eq!(door::text(&run, "first").await.unwrap(), "one\ntwo\n:done\n");

        // Without the word nobody hears anything, not even that it was wrong.
        for w in ["", "x", &"x".repeat(64), &word[..63]] {
            let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            s.write_all(format!("{w}\nauthority\n").as_bytes()).await.unwrap();
            let mut all = vec![];
            let _ = s.read_to_end(&mut all).await;
            assert!(all.is_empty(), "{w}: {all:?}");
        }
        host.abort();
        let _ = fs::remove_dir_all(f);
    }
}
