//! The part of `kermanich dev` that runs in the VM as root: it answers at the door, and gives images that were
//! built on the laptop to the node.
use super::{door, fault, parts};
use crate::{Out, files::at};
use clap::Subcommand;
use kermanich_proto::Fault;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Write},
    os::fd::{AsFd, OwnedFd},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpStream, UnixStream},
};

/// Only for programs in the VM. The node is told that this address needs no TLS.
pub const REGISTRY: &str = "127.0.0.1:5000";

/// Where things are in the VM.
#[derive(Clone)]
pub struct Rooms {
    pub word: PathBuf,
    pub core: PathBuf,
    pub ui: PathBuf,
    pub state: PathBuf,
    /// Parts of images from the laptop, each under its sum.
    pub built: PathBuf,
    pub authority: PathBuf,
    pub key: PathBuf,
    /// Where both of them outlive a reset.
    pub kept: PathBuf,
}
impl Default for Rooms {
    fn default() -> Rooms {
        Rooms {
            word: "/etc/kermanich-dev/word".into(),
            core: "/run/kermanich/client.sock".into(),
            ui: "/run/kermanich-ui/login.sock".into(),
            state: "/var/lib/kermanich-dev".into(),
            built: "/var/cache/kermanich-dev/built".into(),
            authority: "/var/lib/kermanich-node/edge-ca.pem".into(),
            key: "/var/lib/kermanich-node/edge/ca.key".into(),
            kept: "/var/cache/kermanich-dev/authority".into(),
        }
    }
}

#[derive(Subcommand)]
pub enum Inside {
    /// Answers at the socket that systemd gives as standard input.
    Door,
    Images,
}
pub async fn run(c: Inside) -> Out {
    match c {
        Inside::Door => {
            let socket = io::stdin().as_fd().try_clone_to_owned();
            door(socket.map_err(|e| fault(format!("the socket: {e}")))?, Rooms::default()).await?
        }
        Inside::Images => images(REGISTRY, &Rooms::default().built)?,
    }
    Ok((String::new(), 0))
}

pub async fn door(listens: OwnedFd, r: Rooms) -> Result<(), Fault> {
    let word = fs::read_to_string(&r.word).map_err(at(&r.word))?;
    let io = |e: io::Error| fault(format!("the socket: {e}"));
    rustix::io::ioctl_fionbio(&listens, true).map_err(|e| io(e.into()))?;
    // SAFETY: `OwnedFd` always gives the same descriptor, and holds it open for as long as it lives here.
    let listens = unsafe { tokio::io::unix::AsyncFd::register(listens) }.map_err(|e| io(e.into()))?;
    let word: Arc<str> = word.trim().into();
    let r = Arc::new(r);
    loop {
        let mut ready = listens.readable().await.map_err(io)?;
        // Not by a type of the standard library: it may be a socket of the kind VSOCK, which none of them knows.
        let Ok(new) = ready.try_io(|l| Ok(rustix::net::accept(l)?)) else { continue };
        let new = match new {
            Ok(n) => n,
            Err(e) => {
                eprintln!("a connection: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let (word, r) = (word.clone(), r.clone());
        tokio::spawn(async move {
            if let Ok(s) = door::stream(new) {
                answer(s, &word, &r).await;
            }
        });
    }
}
/// Compares every byte, so that the time says nothing about where the first wrong one is.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}
async fn answer(mut s: UnixStream, word: &str, r: &Rooms) {
    let first = tokio::time::timeout(Duration::from_secs(10), door::line(&mut s)).await;
    // Whoever does not know the word learns nothing, also not that there is one.
    if word.len() < 32 || !first.is_ok_and(|w| w.is_ok_and(|w| same(&w, word))) {
        return;
    }
    let Ok(Ok(what)) = tokio::time::timeout(Duration::from_secs(10), door::line(&mut s)).await else {
        return;
    };
    let (verb, rest) = what.split_once(' ').unwrap_or((&what, ""));
    let end = match verb {
        "core" | "ui" => match UnixStream::connect(if verb == "ui" { &r.ui } else { &r.core }).await {
            Ok(to) => return through(s, to).await,
            Err(e) => Err(fault(format!("the {verb} in the VM does not answer: {e}"))),
        },
        "port" => match rest.parse::<u16>() {
            Ok(p) => match TcpStream::connect(("127.0.0.1", p)).await {
                Ok(to) => return through(s, to).await,
                Err(e) => Err(fault(format!("nothing answers at port {p} of the VM: {e}"))),
            },
            Err(_) => Err(fault("no such port")),
        },
        "time" => set_time(rest),
        "outside" => outside(rest),
        "image" | "upgrade" => {
            if s.write_all(b"ok\n").await.is_err() {
                return;
            }
            // Large, so it is read by a thread of its own, and in the simple way.
            let (Ok(s), r, image) = (door::blocking(s), r.clone(), verb == "image") else { return };
            let _ = tokio::task::spawn_blocking(move || {
                let mut from = door::Pieces::new(&s);
                let end =
                    if image { keep(&mut from, &r.built, parts::cpu()) } else { upgrade(&mut from, &r) };
                // Whoever sends goes on until everything is gone, and reads only then.
                if end.is_err() {
                    let _ = io::copy(&mut from, &mut io::sink());
                }
                let _ = (&s).write_all(said(end).as_bytes());
            })
            .await;
            return;
        }
        "authority" => authority(r, Duration::from_secs(20)).await,
        "first" => return first_start(s, &r.state).await,
        "facts" => Ok(facts(r).await),
        "stop" => shell("systemctl", &["poweroff", "--no-block"]).map(|_| String::new()),
        _ => Err(fault(format!("the program in the VM does not know `{verb}`")).fix("kermanich dev upgrade")),
    };
    let _ = s.write_all(said(end).as_bytes()).await;
}
fn said(end: Result<String, Fault>) -> String {
    match end {
        Ok(t) => format!("ok\n{t}"),
        Err(f) if f.fix.is_empty() => format!("error {}\n", f.text.replace('\n', " ")),
        Err(f) => format!("error {}. {}\n", f.text.replace('\n', " "), f.fix.replace('\n', " ")),
    }
}
/// The node makes it a few seconds after the first Route was applied. Empty: there is none.
async fn authority(r: &Rooms, patience: Duration) -> Result<String, Fault> {
    let p = &r.authority;
    let until = tokio::time::Instant::now() + patience;
    loop {
        match fs::read_to_string(p) {
            Err(e) if e.kind() == io::ErrorKind::NotFound && tokio::time::Instant::now() < until => {
                tokio::time::sleep(Duration::from_millis(200)).await
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
            Err(e) => return Err(at(p)(e)),
            // Whoever asks is going to trust it. So it has to be the same after a reset: `first.sh` brings it back.
            Ok(text) => {
                let key = fs::read(&r.key).map_err(at(&r.key))?;
                fs::create_dir_all(&r.kept).map_err(at(&r.kept))?;
                put(&r.kept.join("ca.key"), &key, 0o600)?;
                put(&r.kept.join("ca.pem"), text.as_bytes(), 0o644)?;
                return Ok(text);
            }
        }
    }
}
/// Whole or not at all, and nobody else can read a secret one at any moment.
fn put(p: &Path, content: &[u8], mode: u32) -> Result<(), Fault> {
    let new = p.with_extension("new");
    let _ = fs::remove_file(&new);
    let write = || -> io::Result<()> {
        let mut o = fs::OpenOptions::new();
        let mut f =
            std::os::unix::fs::OpenOptionsExt::mode(o.write(true).create_new(true), mode).open(&new)?;
        f.write_all(content)?;
        f.sync_all()?;
        fs::rename(&new, p)
    };
    write().map_err(at(p))
}
async fn through(mut s: UnixStream, mut to: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin) {
    if s.write_all(b"ok\n").await.is_ok() {
        let _ = tokio::io::copy_bidirectional(&mut s, &mut to).await;
    }
}
fn shell(program: &str, args: &[&str]) -> Result<String, Fault> {
    let o = Command::new(program).args(args).stdin(Stdio::null()).output();
    let o = o.map_err(|e| fault(format!("{program}: {e}")))?;
    match o.status.success() {
        true => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
        false => Err(fault(format!("{program}: {}", String::from_utf8_lossy(&o.stderr).trim()))),
    }
}
/// After the laptop slept. Forward only: certificates and leases of the core must not see an older time.
fn set_time(ms: &str) -> Result<String, Fault> {
    let to: i64 = ms.parse().map_err(|_| fault("no such time"))?;
    let now = jiff::Timestamp::now().as_millisecond();
    if to <= now {
        return Ok(String::new());
    }
    #[cfg(target_os = "linux")]
    {
        let t = rustix::time::Timespec { tv_sec: to / 1000, tv_nsec: (to % 1000) * 1_000_000 };
        rustix::time::clock_settime(rustix::time::ClockId::Realtime, t)
            .map_err(|e| fault(format!("cannot set the clock: {e}")))?;
    }
    Ok(String::new())
}
/// At which port of the laptop people reach https. Without it a redirect from http would lead to 443, where nobody
/// listens. The agent starts anew only if the number is another one, and what runs goes on.
fn outside(port: &str) -> Result<String, Fault> {
    let port: u16 = port.parse().map_err(|_| fault("no such port"))?;
    let file = Path::new("/etc/systemd/system/kermanich-node.service.d/outside.conf");
    let text = format!("[Service]\nEnvironment=KERMANICH_HTTPS_OUTSIDE={port}\n");
    if fs::read_to_string(file).is_ok_and(|t| t == text) {
        return Ok(String::new());
    }
    fs::create_dir_all(file.parent().unwrap_or(file)).map_err(at(file))?;
    put(file, text.as_bytes(), 0o644)?;
    shell("systemctl", &["daemon-reload"])?;
    shell("systemctl", &["try-restart", "--no-block", "kermanich-node.service"]).map(|_| String::new())
}
/// What the first start has said so far, then more as it comes, and at last how it ended.
async fn first_start(mut s: UnixStream, state: &Path) {
    let mut sent = 0;
    if s.write_all(b"ok\n").await.is_err() {
        return;
    }
    loop {
        // Before the log is read, so that its last lines are not missed.
        let end = ["done", "failed"].into_iter().find(|f| state.join(f).exists());
        let log = tokio::fs::read(state.join("log")).await.unwrap_or_default();
        let whole = log.iter().rposition(|b| *b == b'\n').map_or(0, |n| n + 1);
        if whole > sent && s.write_all(&log[sent..whole]).await.is_err() {
            return;
        }
        sent = sent.max(whole);
        if let Some(e) = end {
            let _ = s.write_all(format!(":{e}\n").as_bytes()).await;
            return;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}
async fn facts(r: &Rooms) -> String {
    let room = |p: &Path| {
        let s = rustix::fs::statvfs(p).ok()?;
        Some(serde_json::json!({"size": s.f_blocks * s.f_frsize, "free": s.f_bavail * s.f_frsize}))
    };
    let info = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let of = |k: &str| {
        let l = info.lines().find_map(|l| l.strip_prefix(k))?;
        l.trim_start_matches(':').trim().strip_suffix("kB")?.trim().parse::<u64>().ok().map(|k| k * 1024)
    };
    // An address that is there for this, and gives nothing away.
    let out = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect("deb.debian.org:80")).await;
    let version = kermanich_proto::version::shown();
    serde_json::json!({
        "version": version, "time": jiff::Timestamp::now().as_millisecond(),
        "memory": {"size": of("MemTotal"), "free": of("MemAvailable")},
        "system": room(Path::new("/")), "images": room(&r.built),
        "internet": matches!(out, Ok(Ok(_))), "installed": r.state.join("done").exists(),
    })
    .to_string()
        + "\n"
}
fn upgrade(from: impl Read, r: &Rooms) -> Result<String, Fault> {
    let to = r.state.join("upgrade");
    let _ = fs::remove_dir_all(&to);
    fs::create_dir_all(&to).map_err(at(&to))?;
    let mut from = from;
    tar::Archive::new(&mut from).unpack(to.join("programs")).map_err(at(&to))?;
    // An archive ends before its file does.
    io::copy(&mut from, &mut io::sink()).map_err(at(&to))?;
    let (program, from) = (to.join("programs/kermanich"), to.join("programs").display().to_string());
    let run = |args: &[&str]| shell(&program.display().to_string(), args);
    // Programs that somebody has built by hand. The laptop has said already that nobody vouches for them.
    if !to.join("programs").join(kermanich_setup::bundle::MANIFEST).exists() {
        run(&["upgrade", "pack", &from])?;
    }
    let end = run(&["upgrade", "--from", &from, "--unsigned", "--yes"]);
    if end.is_ok() {
        // The door itself, for the next connection.
        let own = Path::new("/usr/local/lib/kermanich-dev/kermanich");
        let new = own.with_extension("new");
        fs::copy(&program, &new).and_then(|_| fs::rename(&new, own)).map_err(at(own))?;
        shell("systemctl", &["restart", "--no-block", "kermanich-images.service"])?;
        shell("systemd-run", &["--on-active=2", "systemctl", "restart", "kermanich-door.service"])?;
    }
    let _ = fs::remove_dir_all(&to);
    end
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}
/// Takes an image as `docker save` or `podman save` writes it. Puts its parts into the folder, each under its sum,
/// and gives the digest of its manifest.
pub fn keep(from: impl Read, folder: &Path, cpu: &str) -> Result<String, Fault> {
    let bad = |e: io::Error| fault(format!("the image cannot be read: {e}"));
    let work = folder.join(format!("new-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).map_err(at(&work))?;
    let mut from = from;
    let end = (|| {
        // Name in the archive, sum and size.
        let mut parts: BTreeMap<String, (String, u64)> = BTreeMap::new();
        let mut links: Vec<(String, String)> = vec![];
        let mut tar = tar::Archive::new(&mut from);
        for (n, e) in tar.entries().map_err(bad)?.enumerate() {
            let mut e = e.map_err(bad)?;
            let name = e.path().map_err(bad)?.to_string_lossy().trim_start_matches("./").to_owned();
            if let Some(to) = e.link_name().map_err(bad)? {
                // Older versions of Docker write a layer once, and then links to it.
                let to = to.to_string_lossy().trim_start_matches("../").to_owned();
                links.push((name, to));
                continue;
            }
            if !e.header().entry_type().is_file() {
                continue;
            }
            let file = work.join(n.to_string());
            let mut out = File::create(&file).map_err(at(&file))?;
            let (mut sum, mut size, mut b) = (Sha256::new(), 0u64, vec![0; 1 << 17]);
            loop {
                let n = e.read(&mut b).map_err(bad)?;
                if n == 0 {
                    break;
                }
                sum.update(&b[..n]);
                size += n as u64;
                out.write_all(&b[..n]).map_err(at(&file))?;
            }
            let sum = hex(&sum.finalize());
            fs::rename(&file, folder.join(&sum)).map_err(at(folder))?;
            parts.insert(name, (sum, size));
        }
        for (name, to) in links {
            if let Some(p) = parts.get(&to).cloned() {
                parts.insert(name, p);
            }
        }
        // An archive ends before its file does.
        io::copy(&mut from, &mut io::sink()).map_err(bad)?;
        manifest(&parts, folder, cpu)
    })();
    let _ = fs::remove_dir_all(&work);
    end
}
fn json(folder: &Path, sum: &str) -> Option<serde_json::Value> {
    let p = folder.join(sum);
    // A name from the image must not lead out of the folder.
    let good = sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit());
    (good && fs::metadata(&p).ok()?.len() < 8 << 20)
        .then(|| serde_json::from_slice(&fs::read(&p).ok()?).ok())
        .flatten()
}
fn manifest(parts: &BTreeMap<String, (String, u64)>, folder: &Path, cpu: &str) -> Result<String, Fault> {
    let sum = |v: &serde_json::Value| v["digest"].as_str()?.strip_prefix("sha256:").map(str::to_owned);
    // The newer form has an index, and the manifests in it.
    let mut look: Vec<(String, u8)> = match parts.get("index.json").and_then(|p| json(folder, &p.0)) {
        Some(i) => i["manifests"].as_array().into_iter().flatten().filter_map(sum).map(|s| (s, 0)).collect(),
        None => vec![],
    };
    let mut others = vec![];
    while let Some((s, deep)) = look.pop() {
        let Some(m) = json(folder, &s) else { continue };
        if let Some(l) = m["manifests"].as_array().filter(|_| deep < 3) {
            look.extend(l.iter().filter_map(sum).map(|s| (s, deep + 1)));
            continue;
        }
        let Some(c) = sum(&m["config"]).and_then(|c| json(folder, &c)) else { continue };
        if c["os"] != "linux" || c["architecture"] != cpu {
            others.push(format!(
                "{}/{}",
                c["os"].as_str().unwrap_or("?"),
                c["architecture"].as_str().unwrap_or("?")
            ));
            continue;
        }
        let layers = m["layers"].as_array().cloned().unwrap_or_default();
        if layers.iter().filter_map(sum).filter(|l| folder.join(l).is_file()).count() == layers.len() {
            return Ok(format!("sha256:{s}"));
        }
        return Err(
            fault("the image has not all of its layers").fix("docker pull it again, or build it again")
        );
    }
    // The older form names files, and we write the manifest.
    let old = parts.get("manifest.json").and_then(|p| json(folder, &p.0));
    if let Some(m) = old.as_ref().and_then(|m| m.get(0)).filter(|_| others.is_empty()) {
        let part = |v: &serde_json::Value| v.as_str().and_then(|n| parts.get(n)).cloned();
        let config = part(&m["Config"]).ok_or_else(|| fault("the image has no settings"))?;
        let c = json(folder, &config.0).unwrap_or_default();
        if c["architecture"] == cpu {
            let one = |t: &str, p: &(String, u64)| serde_json::json!({"mediaType": format!("application/vnd.oci.image.{t}"), "digest": format!("sha256:{}", p.0), "size": p.1});
            let all = m["Layers"].as_array().cloned().unwrap_or_default();
            let layers: Vec<_> = all.iter().filter_map(part).map(|p| one("layer.v1.tar", &p)).collect();
            if layers.len() != all.len() || layers.is_empty() {
                return Err(fault("the image has not all of its layers"));
            }
            let text = serde_json::json!({"schemaVersion": 2, "mediaType": MANIFEST, "config": one("config.v1+json", &config), "layers": layers}).to_string();
            let sum = hex(&Sha256::digest(text.as_bytes()));
            let to = folder.join(&sum);
            fs::write(&to, text).map_err(at(&to))?;
            return Ok(format!("sha256:{sum}"));
        }
        others.push(c["architecture"].as_str().unwrap_or("?").into());
    }
    if others.is_empty() {
        return Err(fault("this is no image"));
    }
    others.sort();
    others.dedup();
    Err(fault(format!("the image is for {}, and this VM is linux/{cpu}", others.join(", ")))
        .fix(format!("docker build --platform linux/{cpu} …")))
}
const MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";

/// The part of the protocol of registries that reads by digest. Every name leads to the same parts.
fn images(address: &str, folder: &Path) -> Result<(), Fault> {
    let l = std::net::TcpListener::bind(address).map_err(|e| fault(format!("{address}: {e}")))?;
    fs::create_dir_all(folder).map_err(at(folder))?;
    serve(l, folder)
}
fn serve(l: std::net::TcpListener, folder: &Path) -> Result<(), Fault> {
    for s in l.incoming().flatten() {
        let folder = folder.to_owned();
        std::thread::spawn(move || {
            let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
            let _ = s.set_write_timeout(Some(Duration::from_secs(60)));
            let _ = one(s, &folder);
        });
    }
    Ok(())
}
fn one(mut s: std::net::TcpStream, folder: &Path) -> io::Result<()> {
    let mut head = BufReader::new(s.try_clone()?.take(16 << 10)).lines();
    let ask = head.next().transpose()?.unwrap_or_default();
    // To the empty line, or the answer could be cut off.
    while head.next().transpose()?.is_some_and(|l| !l.is_empty()) {}
    let mut words = ask.split(' ');
    let (verb, path) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    let no = |s: &mut std::net::TcpStream, code: &str| {
        write!(s, "HTTP/1.1 {code}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
    };
    if !["GET", "HEAD"].contains(&verb) {
        return no(&mut s, "405 Method Not Allowed");
    }
    if path == "/v2/" || path == "/v2" {
        return no(&mut s, "200 OK");
    }
    let (kind, sum) = path.rsplit_once("/sha256:").unwrap_or_default();
    let good = sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
    let Some(mut f) = good.then(|| File::open(folder.join(sum)).ok()).flatten() else {
        return no(&mut s, "404 Not Found");
    };
    let media = match kind.ends_with("/manifests") {
        true => json(folder, sum)
            .and_then(|m| m["mediaType"].as_str().map(str::to_owned))
            .filter(|m| m.bytes().all(|b| b.is_ascii_graphic()))
            .unwrap_or_else(|| MANIFEST.into()),
        false => "application/octet-stream".into(),
    };
    write!(
        s,
        "HTTP/1.1 200 OK\r\nContent-Type: {media}\r\nContent-Length: {}\r\nDocker-Content-Digest: sha256:{sum}\r\nConnection: close\r\n\r\n",
        f.metadata()?.len()
    )?;
    if verb == "GET" {
        io::copy(&mut f, &mut s)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("kerm-inside-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }
    fn tar_of(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut t = tar::Builder::new(vec![]);
        for (n, b) in files {
            let mut h = tar::Header::new_gnu();
            h.set_size(b.len() as u64);
            h.set_mode(0o644);
            t.append_data(&mut h, n, &b[..]).unwrap();
        }
        t.into_inner().unwrap()
    }
    #[tokio::test]
    async fn the_certificate_may_come_a_little_later() {
        let f = folder("authority");
        let (p, key, kept) = (f.join("ca.pem"), f.join("ca.key"), f.join("kept"));
        fs::write(&key, "a key").unwrap();
        let mut r = Rooms { authority: p.clone(), key, kept, ..Default::default() };
        assert_eq!(authority(&r, Duration::ZERO).await.unwrap(), "");
        assert!(!r.kept.exists());
        let later = p.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            fs::write(later, "a certificate").unwrap();
        });
        assert_eq!(authority(&r, Duration::from_secs(20)).await.unwrap(), "a certificate");
        assert_eq!(fs::read_to_string(r.kept.join("ca.key")).unwrap(), "a key");
        assert_eq!(fs::read_to_string(r.kept.join("ca.pem")).unwrap(), "a certificate");
        let mode = std::os::unix::fs::PermissionsExt::mode(
            &fs::metadata(r.kept.join("ca.key")).unwrap().permissions(),
        );
        assert_eq!(mode & 0o777, 0o600);
        // Something is there, but it cannot be read. That is not the same as none.
        r.authority = f;
        assert!(authority(&r, Duration::ZERO).await.is_err());
    }
    fn sum(b: &[u8]) -> String {
        hex(&Sha256::digest(b))
    }
    /// As Docker 25 and later writes it, with an index in the index.
    fn new_form(cpu: &str) -> (Vec<u8>, String) {
        let config = serde_json::json!({"os": "linux", "architecture": cpu}).to_string().into_bytes();
        let layer = b"a layer".to_vec();
        let one = |b: &[u8]| serde_json::json!({"digest": format!("sha256:{}", sum(b)), "size": b.len()});
        let m = serde_json::json!({"schemaVersion": 2, "mediaType": MANIFEST, "config": one(&config), "layers": [one(&layer)]});
        let m = m.to_string().into_bytes();
        let list = serde_json::json!({"manifests": [one(b"of another system, and not here"), one(&m)]})
            .to_string()
            .into_bytes();
        let index = serde_json::json!({"manifests": [one(&list)]}).to_string().into_bytes();
        let blob = |b: &[u8]| format!("blobs/sha256/{}", sum(b));
        let names = [blob(&config), blob(&layer), blob(&m), blob(&list)];
        let t = tar_of(&[
            (&names[0], config.clone()),
            (&names[1], layer.clone()),
            (&names[2], m.clone()),
            (&names[3], list),
            ("index.json", index),
        ]);
        (t, format!("sha256:{}", sum(&m)))
    }
    fn get(address: std::net::SocketAddr, ask: &str) -> String {
        let mut s = std::net::TcpStream::connect(address).unwrap();
        write!(s, "{ask} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut t = String::new();
        s.read_to_string(&mut t).unwrap();
        t
    }

    #[test]
    fn an_image_from_the_laptop_can_be_pulled() {
        let f = folder("image");
        let (t, want) = new_form("arm64");
        assert_eq!(keep(&t[..], &f, "arm64").unwrap(), want);
        // Again, as after each build.
        assert_eq!(keep(&t[..], &f, "arm64").unwrap(), want);
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (address, g) = (l.local_addr().unwrap(), f.clone());
        std::thread::spawn(move || serve(l, &g));
        assert!(get(address, "GET /v2/").starts_with("HTTP/1.1 200 OK"));
        let m = get(address, &format!("GET /v2/shop/manifests/{want}"));
        assert!(m.contains(&format!("Content-Type: {MANIFEST}\r\n")) && !m.contains("a layer"), "{m}");
        let layer = sum(b"a layer");
        assert!(get(address, &format!("GET /v2/shop/blobs/sha256:{layer}")).ends_with("\r\n\r\na layer"));
        assert!(
            get(address, &format!("HEAD /v2/shop/blobs/sha256:{layer}"))
                .ends_with("Connection: close\r\n\r\n")
        );
        for no in ["GET /v2/shop/manifests/latest", "GET /v2/shop/blobs/sha256:../../../etc/passwd", "GET /"]
        {
            assert!(get(address, no).starts_with("HTTP/1.1 404"), "{no}");
        }
        assert!(get(address, "PUT /v2/shop/manifests/latest").starts_with("HTTP/1.1 405"));
        fs::remove_dir_all(f).unwrap();
    }
    /// As Podman and older versions of Docker write it.
    #[test]
    fn the_older_form_works_too() {
        let f = folder("old");
        let config = serde_json::json!({"os": "linux", "architecture": "amd64"}).to_string().into_bytes();
        let list = serde_json::json!([{"Config": "c.json", "RepoTags": ["shop:dev"], "Layers": ["1/layer.tar", "2/layer.tar"]}]);
        let t = tar_of(&[
            ("c.json", config.clone()),
            ("1/layer.tar", b"one".to_vec()),
            ("2/layer.tar", b"two".to_vec()),
            ("manifest.json", list.to_string().into_bytes()),
        ]);
        let d = keep(&t[..], &f, "amd64").unwrap();
        let m = json(&f, d.strip_prefix("sha256:").unwrap()).unwrap();
        assert_eq!(m["layers"][1]["digest"], format!("sha256:{}", sum(b"two")));
        assert_eq!(m["config"]["digest"], format!("sha256:{}", sum(&config)));
        fs::remove_dir_all(f).unwrap();
    }
    #[test]
    fn what_cannot_run_here_is_said() {
        let f = folder("bad");
        let e = keep(&new_form("amd64").0[..], &f, "arm64").unwrap_err();
        assert!(e.text.contains("linux/amd64") && e.fix.contains("--platform linux/arm64"), "{e:?}");
        assert!(keep(&tar_of(&[("x", vec![1])])[..], &f, "arm64").unwrap_err().text.contains("no image"));
        let cut = new_form("arm64").0;
        assert!(keep(&cut[..700], &f, "arm64").is_err());
        assert!(
            !fs::read_dir(&f).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("new-"))
        );
        fs::remove_dir_all(f).unwrap();
    }
}
