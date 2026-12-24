//! `kermanich backup`, as root on a member: everything that an installation needs to rise again on empty
//! machines, in one encrypted file. A timer runs it on every member, and only the one whose core leads
//! does something.
//!
//! What is inside: the store first and OpenBao after it, so that every secret that the store names exists;
//! the keys that the members share; and the settings in `/etc/kermanich`. Data in volumes and databases is
//! not: they have backups of their own.
//!
//! Prior art: etcd (`etcdctl snapshot save`, with a hash that is checked at the restore), Velero, and the
//! backup chapter of OpenBao's raft storage. None of them proves a backup when it is made. Here the store is
//! restored once into an empty folder, and the finished file is read back from where it lies.
use crate::{Done, ETC, LOGIN, SEAL, SOCKET, fault, files::*, member};
use kermanich_backup::{
    Config, Found, Login, clock,
    file::{Head, Writer},
    name_of, newest, old,
};
use kermanich_courier::{bao::Bao, bootstrap, login::LoginKey};
use kermanich_proto::{
    Fault,
    client::{Reply, Request},
    cluster::{BackupView, ClusterReply, ClusterRequest},
    wire,
};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const CONFIG: &str = "/etc/kermanich/backup.yaml";
/// The same about the place from before, which is only read: after a restore, and after a move to another place.
pub const OLD: &str = "/etc/kermanich/backup-old.yaml";
const WORK: &str = "/var/lib/kermanich-backup";
/// How the last try on this machine ended, for `doctor`.
const LAST: &str = "/var/lib/kermanich-backup.last";
/// There since this machine made a backup with the secrets of the active OpenBao. A release before took what its own
/// OpenBao had, which could be behind, and such a backup looks as good as any. So the first one is made anew.
const WHOLE: &str = "/var/lib/kermanich-backup.whole";
/// Owner, group and mode of each file in `etc/`.
pub(crate) const MODES: &str = "etc.modes";
/// Only in backups of an installation for tests: a file with that word.
pub(crate) const MODE: &str = "mode";
const CORE: &str = "/run/kermanich/client.sock";
pub(crate) const LOCK: &str = "/run/kermanich-backup.lock";
/// Also without any change, so that somebody who looks at the age sees that it works.
const DAILY_MS: u64 = 24 * 3_600_000;
/// Names inside the file. The restore puts them back.
pub(crate) const STORE: &str = "store.snap";
pub(crate) const SECRETS: &str = "openbao.snap";
pub(crate) const KEYS: [(&str, &str); 5] = [
    ("keys/seal.key", SEAL),
    ("keys/login.key", LOGIN),
    ("keys/members.pem", member::CERTIFICATE),
    ("keys/members.key", member::KEY),
    ("keys/state.key", member::STATE),
];
/// They belong to one machine, or must not leave it.
const NOT: [&str; 7] =
    ["installation.yaml", "member.yaml", "node.yaml", "join", "recovery", "backup.yaml", "backup-old.yaml"];

pub(crate) fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}
pub fn config() -> Result<Option<Config>, Fault> {
    read(CONFIG)
}
/// The place from before.
pub fn before() -> Result<Option<Config>, Fault> {
    read(OLD)
}
fn read(path: &str) -> Result<Option<Config>, Fault> {
    read_if_there(Path::new(path))?.map(|t| Config::read(path, &t)).transpose()
}
/// What the new place makes of those that are there: the one that is kept to be read, if anything has to be written.
fn kept(new: &str, now: Option<Config>, old: Option<Config>) -> Result<Option<Config>, Fault> {
    let bucket = |c: &Config| c.to.starts_with("s3://");
    let same = now.as_ref().is_some_and(|n| n.is_at(new));
    // Whoever wrote there may be alive after a restore, and old backups would be taken away under it.
    if !same && old.as_ref().is_some_and(|o| o.is_at(new)) {
        return Err(fault(format!(
            "{new} is only read here, because another installation may still write its backups there"
        ))
        .fix("choose another place. Only if that installation is gone for good: kermanich backup forget-old, and then this command again"));
    }
    match (now.filter(|c| c.to != new && bucket(c)), old) {
        (Some(n), Some(o)) if bucket(&o) && o.to != n.to && o.to != new => Err(fault(format!(
            "backups are read from {} as well, and only one place from before can be kept",
            o.to
        ))
        .fix("kermanich backup forget-old says who still needs it")),
        (n, _) => Ok(n),
    }
}
/// Whether new backups may go there. Asked before anybody writes down a new key for it.
pub fn free(to: &str) -> Done {
    root()?;
    kept(to, config()?, before()?).map(drop)
}
/// The login for the place from before goes, and what lies there cannot be brought back any more.
pub async fn forget_old() -> Done {
    root()?;
    match fs::remove_file(OLD) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(fault(format!("{OLD}: {e}"))),
        _ => {}
    }
    login().await
}
fn root() -> Done {
    if rustix::process::geteuid().is_root() {
        return Ok(());
    }
    Err(fault("backups need root, because they hold the keys of the installation")
        .fix("sudo kermanich backup …"))
}
/// Looks at the place first, so that a wrong address is not written down.
pub async fn configure(c: &Config, same_disk: bool) -> Done {
    root()?;
    let disk = |p: &str| fs::metadata(p).map(|m| m.dev()).map_err(|e| fault(format!("{p}: {e}")));
    if !c.to.starts_with("s3://") && !same_disk && disk(&c.to)? == disk("/var/lib")? {
        return Err(fault(format!(
            "{} is on the same disk as the installation, and would be lost with it",
            c.to
        ))
        .fix("mount a disk of another machine there. For a test: --same-disk"));
    }
    c.place(&member::installation()?.0)?.list().await?;
    // First: cut off in between, the same place stands in both, and nothing is lost.
    if let Some(o) = kept(&c.to, config()?, before()?)? {
        write(Path::new(OLD), o.text().as_bytes(), "root", "root", 0o600)?;
    }
    write(Path::new(CONFIG), c.text().as_bytes(), "root", "root", 0o600).map(|_| ())
}

/// Gives the courier the place and the login, and nothing else from `backup.yaml`. A timer does it every five minutes,
/// because the login of a machine in AWS runs out after hours.
pub async fn login() -> Done {
    root()?;
    let new = give(config()?, Path::new("/run/kermanich-backup/login")).await;
    // Each for itself: the old place may be gone for good, and new backups go on.
    let old = give(before()?, Path::new("/run/kermanich-backup/old-login")).await;
    new.and(old)
}
async fn give(place: Option<Config>, to: &Path) -> Done {
    let login = match place {
        Some(c) => Login::of(&c).await?,
        None => None,
    };
    let Some(l) = login else {
        // No backup is set up here any more, or it goes into a folder. If the settings or the login cannot be read,
        // the function has ended above, and the file stays.
        return match fs::remove_file(to) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(fault(format!("{}: {e}", to.display()))),
            _ => Ok(()),
        };
    };
    let text = zeroize::Zeroizing::new(serde_json::to_vec(&l).map_err(|e| fault(e.to_string()))?);
    write(to, &text, "root", "kermanich-secrets", 0o640).map(drop)
}
pub(crate) async fn core(q: ClusterRequest) -> Result<ClusterReply, Fault> {
    let q = Request::Cluster(q);
    let ask = wire::call::<_, Reply>(Path::new(CORE), &q);
    match tokio::time::timeout(Duration::from_secs(600), ask).await {
        Ok(Ok(Reply::Cluster(r))) => Ok(r),
        Ok(Ok(_)) => Err(fault("the core gave an answer of another kind")),
        Ok(Err(f)) => Err(f),
        Err(_) => Err(fault("the core did not answer within ten minutes")),
    }
}
/// Every file below, as a path from there. Links are not followed.
pub(crate) fn below(dir: &Path, from: &str, out: &mut Vec<String>) -> Done {
    let at = |e: io::Error| fault(format!("{}: {e}", dir.display()));
    for e in fs::read_dir(dir.join(from)).map_err(at)? {
        let e = e.map_err(at)?;
        let Ok(name) = e.file_name().into_string() else { continue };
        let path = if from.is_empty() { name } else { format!("{from}/{name}") };
        if NOT.contains(&path.as_str()) {
            continue;
        }
        let t = e.file_type().map_err(at)?;
        if t.is_dir() {
            below(dir, &path, out)?;
        } else if t.is_file() {
            out.push(path);
        }
    }
    Ok(())
}
/// Passes everything on and keeps the sum.
struct Summed<W>(W, ring::digest::Context);
impl<W: io::Write> io::Write for Summed<W> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let n = self.0.write(b)?;
        self.1.update(&b[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}
fn summed<W>(w: W) -> Summed<W> {
    Summed(w, ring::digest::Context::new(&ring::digest::SHA256))
}

/// `None`, with the reason in words: there was nothing to do.
pub async fn now(force: bool, say: &mut (dyn FnMut(String) + Send)) -> Result<Option<BackupView>, Fault> {
    let mut why = String::new();
    let r = attempt(force, &mut |l| {
        why.clone_from(&l);
        say(l);
    })
    .await;
    let text = match &r {
        Ok(Some(b)) => format!("ok {} {}", now_ms(), b.name),
        Ok(None) => format!("ok {} {why}", now_ms()),
        Err(f) => format!("failed {} {}", now_ms(), f.text.replace('\n', " ")),
    };
    // Without it `doctor` knows less, and the backup is as good as before.
    let _ = write(Path::new(LAST), text.as_bytes(), "root", "root", 0o644);
    r
}
async fn attempt(force: bool, say: &mut (dyn FnMut(String) + Send)) -> Result<Option<BackupView>, Fault> {
    root()?;
    let c =
        config()?.ok_or_else(|| fault("no backup is set up here").fix("kermanich backup setup --to …"))?;
    let lock = fs::File::create(LOCK).map_err(|e| fault(e.to_string()))?;
    if rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive).is_err() {
        return Err(fault("another backup is running").fix("wait until it ends"));
    }
    let saved = match core(ClusterRequest::SaveStore).await {
        Err(f) if f.code == "NotLeader" => {
            say(f.text);
            return Ok(None);
        }
        r => r?,
    };
    let ClusterReply::Saved { path, revision, changed, last } = saved else {
        return Err(fault("the core gave an answer of another kind"));
    };
    let time = now_ms();
    let whole = read_if_there(Path::new(WHOLE))?.is_some();
    if !force
        && whole
        && !changed
        && last.is_some_and(|l| l.to == c.to && time.saturating_sub(l.time) < DAILY_MS)
    {
        say("nothing has changed since the last backup".into());
        return Ok(None);
    }
    let work = Work::new()?;
    let r = make(&c, &work.0, Path::new(&path), revision, time, say).await?;
    core(ClusterRequest::BackedUp(r.clone())).await?;
    // Without it the next one is made too early, and nothing is lost.
    let _ = write(Path::new(WHOLE), r.name.as_bytes(), "root", "root", 0o644);
    Ok(Some(r))
}
/// So old may the last backup be when an upgrade begins.
const FRESH_MS: u64 = 3_600_000;
/// Until a new leader is there.
const NEXT: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 5_000 });

/// What one member says about a backup before an upgrade.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Ready {
    /// This member made it with a program that takes the secrets from the active OpenBao, it is the newest at its
    /// place, and it is young enough.
    Good { name: String, time: u64 },
    /// Made just now.
    Made { name: String, time: u64 },
    /// One has to be made first, and this is why.
    Needed(String),
    /// Only the member that leads makes one, and this one does not.
    DoesNotLead,
}
fn judge(newest: Option<(&str, u64)>, whole: &str, now: u64) -> Ready {
    let need = |t: &str| Ready::Needed(t.into());
    match newest {
        None => need("there is no backup yet"),
        Some((_, time)) if time > now => need("the last backup is from the future, so a clock is wrong"),
        Some((_, time)) if now - time > FRESH_MS => {
            Ready::Needed(format!("the last backup is {} minutes old", (now - time) / 60_000))
        }
        Some((name, _)) if name != whole.trim() => {
            need("the last backup is from another member, or from a release whose backups could lack secrets")
        }
        Some((name, time)) => Ready::Good { name: name.into(), time },
    }
}
/// On one member. `make`: if there is no good one, make it. Without it nothing is changed. For `kermanich upgrade`,
/// which runs the program of the new release for this, because the old one may have the fault that `WHOLE` tells of.
pub async fn ready_for_upgrade(make: bool, say: &mut (dyn FnMut(String) + Send)) -> Result<Ready, Fault> {
    root()?;
    let c = config()?.ok_or_else(|| {
        fault("no backup of this installation is set up").fix("kermanich backup setup --to …")
    })?;
    let all = c.place(&member::installation()?.0)?.list().await?;
    let newest = all.iter().max_by_key(|f| f.time).map(|f| (f.name.as_str(), f.time));
    let whole = read_if_there(Path::new(WHOLE))?.unwrap_or_default();
    let is = judge(newest, &String::from_utf8_lossy(&whole), now_ms());
    if !make || matches!(is, Ready::Good { .. }) {
        return Ok(is);
    }
    Ok(match now(true, say).await? {
        Some(b) => Ready::Made { name: b.name, time: b.time },
        None => Ready::DoesNotLead,
    })
}
/// The same over all members, from the machine where `kermanich upgrade` runs. `ask` runs `ready_for_upgrade` on one of
/// them, with or without `make`. `leads` names the one that leads now. The answer is never `DoesNotLead`.
pub async fn before_upgrade(
    members: &[String],
    make: bool,
    leads: impl AsyncFn() -> Result<String, Fault>,
    ask: impl AsyncFn(&str, bool) -> Result<Ready, Fault>,
) -> Result<Ready, Fault> {
    for m in members {
        // Whoever cannot answer has no good one. The member that leads says it again below.
        if let Ok(good @ Ready::Good { .. }) = ask(m, false).await {
            return Ok(good);
        }
    }
    if !make {
        return ask(&leads().await?, false).await;
    }
    for round in 0..3 {
        if round > 0 {
            tokio::time::sleep(NEXT).await;
        }
        match ask(&leads().await?, true).await? {
            Ready::DoesNotLead => {}
            Ready::Needed(why) => {
                return Err(fault(format!("no backup was made: {why}")).fix("kermanich backup now"));
            }
            made => return Ok(made),
        }
    }
    Err(fault("no backup was made: the lead of the core moved three times in between")
        .fix("wait until `kermanich member list` names the same leader for a minute, then repeat it"))
}
/// Is empty again afterwards, whatever happens.
struct Work(PathBuf);
impl Work {
    fn new() -> Result<Work, Fault> {
        let _ = fs::remove_dir_all(WORK);
        make_folder(Path::new(WORK), "root", "root", 0o700)?;
        Ok(Work(WORK.into()))
    }
}
impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Where OpenBao may be active when it is not here. Empty for a machine that stands alone.
async fn other_members() -> Result<Vec<Bao>, Fault> {
    let Some(here) = member::Here::read()? else { return Ok(vec![]) };
    let file = |p: &str| fs::read(p).map(zeroize::Zeroizing::new).map_err(|e| fault(format!("{p}: {e}")));
    let (certificate, key) = (file(member::CERTIFICATE)?, file(member::KEY)?);
    let all = member::all(Path::new(CORE)).await?;
    all.iter()
        .filter(|m| m.name != here.name)
        .filter_map(|m| m.address.parse::<std::net::SocketAddr>().ok())
        .map(|a| Bao::at((a.ip(), crate::BAO_PORT).into(), &certificate, &key))
        .collect()
}
/// OpenBao packs it with `gzip`, whose end holds length and sum. One that was cut off, or is empty, is no backup.
fn is_whole(p: &Path) -> Done {
    let cut = |f: Fault| {
        fault(format!("the snapshot of OpenBao is not whole: {}", f.text)).fix("kermanich backup now")
    };
    command(Command::new("gzip").arg("-t").arg("-S").arg(".snap").arg(p)).map(drop).map_err(cut)
}

async fn make(
    c: &Config,
    work: &Path,
    store: &Path,
    revision: u64,
    time: u64,
    say: &mut (dyn FnMut(String) + Send),
) -> Result<BackupView, Fault> {
    let at = |p: &Path| {
        let p = p.display().to_string();
        move |e: io::Error| fault(format!("{p}: {e}"))
    };
    // The same disk as the store in most cases, and a full one would stop the core.
    let f = rustix::fs::statvfs(work).map_err(|e| fault(format!("{}: {e}", work.display())))?;
    let secrets = fs::metadata("/var/lib/openbao/raft/vault.db").map_or(0, |m| m.len());
    let size = fs::metadata(store).map_err(at(store))?.len();
    let (free, need) = (f.f_bavail * f.f_frsize, size * 4 + secrets * 2 + f.f_blocks * f.f_frsize / 20);
    if free < need {
        let (a, b) = (free >> 20, need >> 20);
        return Err(fault(format!("a backup needs {b} MiB of free space for a moment, and there are {a}")));
    }
    let (snapshot, trial) = (work.join(STORE), work.join("trial"));
    fs::copy(store, &snapshot).map_err(at(store))?;
    let (s2, t2) = (snapshot.clone(), trial.clone());
    let proven = tokio::task::spawn_blocking(move || kermanich_store::prove(&s2, &t2)).await;
    let proven = proven.map_err(|e| fault(e.to_string()))?;
    let (is, rows) = proven.map_err(|e| fault(format!("a trial restore of the store failed: {e}")))?;
    if is != revision {
        return Err(fault(format!("the snapshot of the store holds revision {is}, not {revision}")));
    }
    let _ = fs::remove_dir_all(&trial);
    say(format!("the store: {rows} rows at revision {revision}, restored once for trial"));

    let secrets = work.join(SECRETS);
    let mut f = fs::File::create(&secrets).map_err(at(&secrets))?;
    let key = LoginKey::load(Path::new(LOGIN)).map_err(at(Path::new(LOGIN)))?;
    bootstrap::save(&Bao::new(SOCKET), &other_members().await?, &key, &mut f).await?;
    is_whole(&secrets)?;

    let (installation, name) = member::installation()?;
    let head = Head {
        installation: installation.clone(),
        member: name.clone(),
        revision,
        time,
        version: kermanich_proto::version::NAME.into(),
        key: c.key.to.text(),
    };
    let file = work.join("new");
    let mut out =
        fs::File::options().read(true).write(true).create_new(true).open(&file).map_err(at(&file))?;
    let mut w = Writer::new(summed(&mut out), &head, &c.key)?;
    let mut add = |name: &str, path: &Path| {
        let f = fs::File::open(path).map_err(at(path))?;
        w.add(name, f.metadata().map_err(at(path))?.len(), f)
    };
    add(STORE, &snapshot)?;
    add(SECRETS, &secrets)?;
    for (name, path) in KEYS {
        // A machine that stands alone has no certificate for members. The other two are always there.
        match fs::symlink_metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound && ![SEAL, LOGIN].contains(&path) => {}
            Err(e) => return Err(at(Path::new(path))(e)),
            Ok(_) => add(name, Path::new(path))?,
        }
    }
    let mut settings = vec![];
    below(Path::new(ETC), "", &mut settings)?;
    let mut modes = BTreeMap::new();
    for p in settings {
        let path = Path::new(ETC).join(&p);
        modes.insert(p.clone(), modes_of(&path)?);
        add(&format!("etc/{p}"), &path)?;
    }
    let list = work.join(MODES);
    fs::write(&list, serde_json::to_vec(&modes).map_err(|e| fault(e.to_string()))?).map_err(at(&list))?;
    add(MODES, &list)?;
    if member::mode()?.is_test() {
        let word = work.join(MODE);
        fs::write(&word, kermanich_proto::mode::TEST).map_err(at(&word))?;
        add(MODE, &word)?;
    }
    let sum = w.end()?.1.finish();
    out.sync_all().map_err(at(&file))?;

    let place = c.place(&installation)?;
    let called = name_of(time, revision);
    // Before the new one, because otherwise a full disk would stay full.
    prune(&place, time, say).await?;
    place.put(&called, &out).await?;
    let all = place.list().await?;
    let there = all.iter().find(|f| f.name == called);
    let there = there.ok_or_else(|| fault(format!("{called} was written, but is not in {}", c.to)))?;
    let mut back = summed(io::sink());
    place.get(there, &mut back).await?;
    if back.1.finish().as_ref() != sum.as_ref() {
        return Err(fault(format!("{called} in {} is not what was written", c.to)));
    }
    say(format!("{called}, {} KiB in {}, read back and equal", there.size >> 10, c.to));
    Ok(BackupView { name: called, to: c.to.clone(), member: name, time, revision, size: there.size })
}

/// A clock that jumped ahead makes every backup look old. So nothing goes unless the machine's clock is
/// known to be right and fits to the newest backup, and never more than a few go at once.
async fn prune(place: &kermanich_backup::Place, time: u64, say: &mut (dyn FnMut(String) + Send)) -> Done {
    const AT_ONCE: usize = 8;
    let all = place.list().await?;
    let go = old(&all, time);
    if go.is_empty() {
        return Ok(());
    }
    let synced = Command::new("timedatectl").args(["show", "-p", "NTPSynchronized", "--value"]).output();
    let synced = synced.is_ok_and(|o| o.stdout.trim_ascii() == b"yes");
    let fits = all.last().is_some_and(|f| f.time.abs_diff(time) < 2 * DAILY_MS);
    if !synced || !fits {
        say(format!("{} old backups stay, because the clock of this machine may be wrong", go.len()));
        return Ok(());
    }
    for f in go.into_iter().take(AT_ONCE) {
        // Credentials that cannot delete are a good idea, so this is no failure.
        if let Err(e) = place.remove(f).await {
            say(format!("old backups stay: {}", e.text));
            break;
        }
    }
    Ok(())
}
fn modes_of(p: &Path) -> Result<(String, String, u32), Fault> {
    let o = Command::new("stat").args(["-c", "%U %G %a"]).arg(p).output();
    let o = o.map_err(|e| fault(format!("stat: {e}")))?;
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    let mut w = text.split_whitespace();
    let (u, g, m) = (w.next(), w.next(), w.next().and_then(|m| u32::from_str_radix(m, 8).ok()));
    match (u, g, m) {
        (Some(u), Some(g), Some(m)) => Ok((u.into(), g.into(), m)),
        _ => Err(fault(format!("the owner of {} cannot be read", p.display()))),
    }
}
/// What the file says about itself is proven by its key. The name is not, and anybody can change it.
pub(crate) fn same(f: &Found, head: &Head, installation: &str) -> Done {
    if head.installation != installation {
        return Err(fault(format!("this is a backup of `{}`, not of `{installation}`", head.installation)));
    }
    if name_of(head.time, head.revision) != f.name {
        let is = name_of(head.time, head.revision);
        return Err(fault(format!("{} is really {is}: somebody renamed it", f.name))
            .fix("choose another one, and look who can write to this place"));
    }
    Ok(())
}

/// For a person with the recovery key: whether a backup opens, and what is in it. Changes nothing.
pub async fn check(
    c: &Config,
    installation: &str,
    name: Option<&str>,
    key: &kermanich_backup::file::RecoveryKey,
    dir: &Path,
) -> Result<String, Fault> {
    let at = |e: io::Error| fault(format!("{}: {e}", dir.display()));
    let place = c.place(installation)?;
    let all = place.list().await?;
    let f = choose(&all, name)?;
    let s = rustix::fs::statvfs(dir).map_err(|e| at(e.into()))?;
    if s.f_bavail * s.f_frsize < f.size * 4 {
        return Err(fault(format!("a check needs {} MiB of free space for a moment", f.size >> 18)));
    }
    let path = dir.join("backup");
    place.get(f, &mut fs::File::create(&path).map_err(at)?).await?;
    let (mut rows, mut names) = (None, vec![]);
    let file = io::BufReader::new(fs::File::open(&path).map_err(at)?);
    let head = kermanich_backup::file::open(file, key, &mut |n: &str, size, r: &mut dyn Read| {
        names.push(format!("  {n}, {size} bytes"));
        if n == STORE {
            let to = dir.join(STORE);
            io::copy(r, &mut fs::File::create(&to).map_err(at)?).map_err(at)?;
            let trial = kermanich_store::prove(&to, &dir.join("trial"));
            rows = Some(trial.map_err(|e| fault(format!("the store in it cannot be restored: {e}")))?);
        }
        Ok(())
    })?;
    same(f, &head, installation)?;
    let (revision, rows) = rows.ok_or_else(|| fault("there is no store in it"))?;
    for need in [SECRETS, KEYS[0].0, KEYS[1].0] {
        if !names.iter().any(|n| n.starts_with(&format!("  {need},"))) {
            return Err(fault(format!("{need} is missing in it")));
        }
    }
    Ok(format!(
        "{} opens. From {} at {}, {rows} rows at revision {revision}\n{}\n",
        f.name,
        head.member,
        clock(head.time),
        names.join("\n")
    ))
}
pub(crate) fn choose<'a>(all: &'a [Found], name: Option<&str>) -> Result<&'a Found, Fault> {
    let found = match name {
        Some(n) => all.iter().find(|f| f.name == n),
        None => newest(all)?,
    };
    found.ok_or_else(|| {
        let what =
            name.map_or("there is no backup of this installation".into(), |n| format!("there is no {n}"));
        fault(what).fix("look at the place and at the name of the installation")
    })
}
/// `Err`: it is set up and does not work.
pub fn doctor() -> Result<Option<String>, Fault> {
    if !Path::new(CONFIG).exists() {
        return Ok(None);
    }
    let last = read_if_there(Path::new(LAST))?.map(|t| String::from_utf8_lossy(&t).into_owned());
    let journal = "journalctl -u kermanich-backup -n 50";
    let Some(last) = last else {
        return Err(fault("it is set up, and has never run here").fix(journal));
    };
    let mut w = last.splitn(3, ' ');
    let (how, when) = (w.next(), w.next().and_then(|t| t.parse().ok()).unwrap_or(0));
    let text = format!("{}: {}", clock(when), w.next().unwrap_or(""));
    if how != Some("ok") {
        return Err(fault(format!("the last one failed at {text}")).fix(journal));
    }
    if now_ms().saturating_sub(when) > 3_600_000 {
        return Err(
            fault(format!("nothing has tried since {text}")).fix("systemctl status kermanich-backup.timer")
        );
    }
    Ok(Some(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_place_from_before_is_not_written_to_by_mistake() {
        let at = |to: &str| Config {
            to: to.into(),
            region: String::new(),
            endpoint: None,
            ca: None,
            credentials: kermanich_backup::Credentials::Machine,
            reader: None,
            key: kermanich_backup::file::RecoveryKey::fresh().unwrap().writer(),
            mark: None,
        };
        let (a, b, c) = ("s3://example-backup/a", "s3://example-backup/b", "s3://example-backup/c");
        let kept = |new: &str, now: Option<&str>, old: Option<&str>| {
            super::kept(new, now.map(at), old.map(at)).map(|c| c.map(|c| c.to)).map_err(|f| f.text)
        };
        // After a restore from it, and after a move away from it.
        for now in [None, Some(b)] {
            let no = kept(a, now, Some(a)).unwrap_err();
            assert!(no.contains("another installation may still write"), "{no}");
            assert_eq!(kept(a, now, None).unwrap().as_deref(), now, "after `forget-old`");
        }
        assert!(kept("s3://example-backup/a/", None, Some(a)).is_err());
        // Another place, another login for the same one, and a move that was cut off.
        assert_eq!(kept(b, None, Some(a)), Ok(None));
        assert_eq!(kept(b, Some(b), Some(a)), Ok(None));
        assert_eq!(kept(a, Some(a), Some(a)), Ok(None));
        assert_eq!(kept(b, Some(a), Some(a)).unwrap().as_deref(), Some(a));
        assert!(kept(c, Some(b), Some(a)).unwrap_err().contains("only one place"));
        // A folder that the installation came back from. Nothing is read there later, so it is in nobody's way.
        let d = "/mnt/backup";
        assert!(kept(d, None, Some(d)).is_err() && kept(d, Some(b), Some(d)).is_err());
        assert_eq!(kept(b, None, Some(d)), Ok(None));
        assert_eq!(kept(c, Some(b), Some(d)).unwrap().as_deref(), Some(b));
    }

    #[test]
    fn a_good_backup_is_young_the_newest_and_from_a_repaired_program() {
        let now = 10 * FRESH_MS;
        let needed = |r: Ready, part: &str| matches!(r, Ready::Needed(w) if w.contains(part));
        assert!(needed(judge(None, "a", now), "no backup yet"));
        assert_eq!(
            judge(Some(("a", now - FRESH_MS)), "a\n", now),
            Ready::Good { name: "a".into(), time: now - FRESH_MS }
        );
        assert!(needed(judge(Some(("a", now - FRESH_MS - 1)), "a", now), "60 minutes old"));
        assert!(needed(judge(Some(("a", now + 1)), "a", now), "clock"));
        for other in ["", "b"] {
            assert!(needed(judge(Some(("a", now)), other, now), "could lack secrets"));
        }
    }

    #[tokio::test]
    async fn an_upgrade_begins_only_with_a_backup() {
        use std::cell::RefCell;
        let all = ["a", "b", "c"].map(str::to_owned);
        let good = |n: &str| Ready::Good { name: n.into(), time: 1 };
        let made = Ready::Made { name: "new".into(), time: 2 };
        // Who was asked, and with a star if it was to make one.
        let asked = RefCell::new(String::new());
        let note =
            |m: &str, make: bool| *asked.borrow_mut() += &format!("{m}{} ", if make { "*" } else { "" });
        let old = || Ok(Ready::Needed("old".into()));
        let leads = async || Ok("b".to_owned());

        // The good one was made by a member that does not lead any more, and another one is away.
        let ask = async |m: &str, make| {
            note(m, make);
            if m == "c" { Ok(good("x")) } else { Err(fault("away")) }
        };
        assert_eq!(before_upgrade(&all, true, leads, ask).await.unwrap(), good("x"));
        assert_eq!(asked.take(), "a b c ");

        // The plan makes none, and says why one is needed.
        let ask = async |m: &str, make| {
            note(m, make);
            if make { Ok(made.clone()) } else { old() }
        };
        assert_eq!(before_upgrade(&all, false, leads, ask).await.unwrap(), Ready::Needed("old".into()));
        assert_eq!(asked.take(), "a b c b ");
        assert_eq!(before_upgrade(&all, true, leads, ask).await.unwrap(), made);
        assert_eq!(asked.take(), "a b c b* ");

        // The lead moves twice. The third time it stays.
        let turns = RefCell::new(vec!["c", "a", "b"]);
        let moving = async || Ok(turns.borrow_mut().pop().unwrap_or("b").to_owned());
        let ask = async |m: &str, make| {
            note(m, make);
            match (make, m) {
                (true, "c") => Ok(made.clone()),
                (true, _) => Ok(Ready::DoesNotLead),
                _ => old(),
            }
        };
        assert_eq!(before_upgrade(&all, true, moving, ask).await.unwrap(), made);
        assert_eq!(asked.take(), "a b c b* a* c* ");
        // It never stays: no success.
        let f = before_upgrade(&all, true, moving, ask).await.unwrap_err();
        assert!(f.text.contains("three times"), "{f:?}");

        // It fails, and is not tried on another one.
        let ask = async |m: &str, make| {
            note(m, make);
            if make { Err(fault("the disk is full")) } else { old() }
        };
        asked.take();
        assert_eq!(before_upgrade(&all, true, leads, ask).await.unwrap_err().text, "the disk is full");
        assert_eq!(asked.take(), "a b c b* ");
    }

    #[test]
    fn a_snapshot_that_was_cut_off_is_no_backup() {
        let dir = std::env::temp_dir().join(format!("kermanich-whole-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (plain, p) = (dir.join("plain"), dir.join("x.snap"));
        fs::write(&plain, (0..100_000u32).flat_map(u32::to_le_bytes).collect::<Vec<u8>>()).unwrap();
        let packed = Command::new("gzip").arg("-c").arg(&plain).output().unwrap().stdout;
        for (n, good) in
            [(packed.len(), true), (packed.len() - 1, false), (packed.len() / 2, false), (0, false)]
        {
            fs::write(&p, &packed[..n]).unwrap();
            assert_eq!(is_whole(&p).is_ok(), good, "{n} of {} bytes", packed.len());
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
