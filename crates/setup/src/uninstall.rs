//! `kermanich uninstall`: takes kermanich off a machine, and leaves the machine usable.
//!
//! Three questions come before anything is touched, and a missing answer to one of them is a no: does the installation
//! still count on this machine, is there a volume on its disks, and does somebody run a setup. What only this machine
//! has, the store and the secrets, stays unless an approver has signed that it may go.
//!
//! Prior art: `k3s-uninstall.sh` (k3s `cff990fc3923`, `install.sh:906-1010`) deletes the data without a question.
//! `kubeadm reset` (Kubernetes `v1.33.0`, `cmd/kubeadm/app/cmd/phases/reset/removeetcdmember.go:52-95`) only warns when
//! the member cannot be taken out of etcd, deletes its data all the same, and leaves rules of the network behind
//! (`reset.go:50`). Here the others have to know first, data needs a signature, and nothing of the network stays.
use crate::{
    BIRTH, Done, ETC, GROUPS, LIB, STORE, UNITS, USERS, alone, disk, fault, files::*, has_store, is_active,
    member::alone_without_address, units,
};
use kermanich_proto::{
    Fault,
    approval::{Content, Lost, NAMESPACE},
    client::{Reply, Request},
    cluster::{ClusterReply, ClusterRequest, MemberView},
    wire,
};
use std::{fs, io::Write, os::unix::fs::MetadataExt, path::Path, process::Command, time::Duration};

pub const LOG: &str = "/var/log/kermanich-uninstall.log";
const NODE: &str = "/var/lib/kermanich-node";
const CORE: &str = "/var/lib/kermanich";
/// What only this machine has when it is the last one.
const PRECIOUS: [&str; 6] =
    [CORE, "/var/lib/kermanich-courier", "/var/lib/openbao", "/var/log/openbao", "/etc/openbao", ETC];
/// What another setup, or a download, makes again.
const OTHERS: [&str; 9] = [
    NODE,
    "/var/lib/kermanich-ui",
    "/var/cache/kermanich",
    "/var/lib/kermanich-releases",
    "/run/kermanich",
    "/run/kermanich-node",
    "/run/kermanich-backup",
    crate::backup::LOCK,
    "/run/openbao",
];
const LINKS: [&str; 2] = ["/usr/local/bin/kermanich", "/usr/local/bin/kerm"];
const TMPFILES: &str = "/etc/tmpfiles.d/kermanich.conf";
/// Written before the first file goes. With it, a run after a cut knows that all questions were answered.
pub(crate) const BEGUN: &str = "/var/lib/kermanich-uninstall";
/// What stands in it. Anything else, such as half of a word, means that the store stays.
const ELSEWHERE: &str = "removed elsewhere";
const GOES: &str = "everything goes";
const STAYS: &str = "the store stays";

#[derive(Clone, Debug, Default)]
pub struct Wish {
    /// A person states that no other machine belongs to this installation. Only counts when nobody can tell.
    pub last_machine: bool,
    pub with_store: bool,
}
/// Whether the installation counts on this machine.
#[derive(Clone, Debug, PartialEq)]
pub enum Known {
    /// Other machines are there, and one of them says that this one does not belong to them.
    No,
    /// In words, as what.
    Yes(String),
    /// This machine is the whole installation.
    Alone,
    Unclear(String),
}
/// What there is on this machine. Reading it changes nothing.
#[derive(Clone, Debug)]
pub struct Found {
    pub installation: String,
    pub machine: String,
    pub known: Known,
    pub volumes: Result<Vec<String>, String>,
    /// A store or secrets lie here.
    pub precious: bool,
    /// Accounts of AWS that this installation may use, or why nobody can tell.
    pub accounts: Result<Vec<String>, String>,
    /// The questions were answered before a cut.
    pub begun: Option<String>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Steps {
    pub store_goes: bool,
    pub store_stays: bool,
}

/// Decides, and does nothing.
pub fn judge(f: &Found, w: &Wish) -> Result<Steps, Fault> {
    let no = |t: String| Fault::new("StillInUse", t);
    // A store of which others have a copy is worth nothing here.
    let mut alone = false;
    match &f.known {
        _ if f.begun.is_some() => {}
        Known::No => {}
        Known::Alone => alone = true,
        Known::Yes(what) => {
            let m = &f.machine;
            return Err(no(format!("the installation {} still counts on this machine: {what}", f.installation)).fix(
                format!(
                    "on another machine: kermanich node drain {m} --why \"it goes away\", then kermanich member retire {m} if it is a member, then kermanich node remove {m}"
                ),
            ));
        }
        Known::Unclear(why) if !w.last_machine => {
            return Err(no(format!(
                "nobody can tell whether the installation {} still counts on this machine: {why}",
                f.installation
            ))
            .fix("start it: systemctl start kermanich-core kermanich-node. If there is no other machine at all: --last-machine"));
        }
        Known::Unclear(_) => alone = true,
    }
    // After a cut, what was allowed then counts, no more and no less. The core that knows approvers is off by now, and
    // the agent looks at the volumes once more.
    if let Some(b) = &f.begun {
        if w.with_store && b != GOES {
            return Err(no(
                "this machine is half taken apart, and nobody has signed that the store may go".into()
            )
            .fix("the same without --with-store"));
        }
        return Ok(Steps { store_goes: b == GOES, store_stays: b != GOES && b != ELSEWHERE });
    }
    match &f.volumes {
        Err(e) => {
            return Err(no(format!("nobody can tell whether there are volumes on this machine: {e}"))
                .fix("kermanich setup repairs the programs, if they are missing or do not run"));
        }
        // A signature for everything names them too: `signed`.
        Ok(v) if !v.is_empty() && !(w.with_store && alone && f.precious) => {
            let one_by_one = "kermanich get Volume shows whose they are. Take them out of Git, and approve that their data goes. A deleted one stays for its time to undo";
            return Err(no(format!("{} volumes lie on this machine: {}", v.len(), v.join(", "))).fix(
                match alone {
                    true => format!("{one_by_one}. Or everything at once: --with-store"),
                    false => one_by_one.into(),
                },
            ));
        }
        Ok(_) => {}
    }
    let precious = f.precious && alone;
    if w.with_store && !precious {
        return Err(no("--with-store is for the last machine, and nothing here is the only copy".into())
            .fix("the same without --with-store: files here go anyway"));
    }
    Ok(Steps { store_goes: precious && w.with_store, store_stays: precious && !w.with_store })
}

/// What an approver signs before the only copy of everything goes.
pub fn consent(f: &Found, revision: i64, backup: &str, now: u64) -> Vec<u8> {
    let what = format!("the store at revision {revision}, all secrets and their keys. Backup: {backup}");
    let lost = |kind: &str, name: &str, what: String| Lost {
        object: kermanich_model::Id::from_parts(0, 0),
        namespace: "/".into(),
        kind: kind.into(),
        name: name.into(),
        what,
    };
    let volumes = f.volumes.iter().flatten().map(|v| lost(VOLUME, v, "all data on it".into()));
    let lost = std::iter::once(lost("Installation", &f.installation, what)).chain(volumes).collect();
    Content {
        installation: f.installation.clone(),
        operation: operation(f),
        plan_hash: String::new(),
        lost,
        not_before: now.saturating_sub(300_000),
        not_after: now + 3_600_000,
    }
    .encode()
}
const VOLUME: &str = "Volume";
fn operation(f: &Found) -> String {
    format!("uninstall-{}", f.machine)
}
/// `approvers`: those whom the core knows.
pub fn signed(
    f: &Found,
    content: &[u8],
    signature: &str,
    approvers: &[kermanich_proto::approval::Approver],
    now: u64,
) -> Done {
    let no = |t: &str| Fault::new("NotAllowed", format!("{t}. Nothing was removed"));
    let c = Content::decode(content).map_err(|e| no(&e))?;
    if c.installation != f.installation || c.operation != operation(f) {
        return Err(no("this was signed for another machine"));
    }
    if !(c.not_before..=c.not_after).contains(&now) || c.not_after > now + 3_600_000 {
        return Err(no("this was signed for another time").fix("begin again with --with-store alone"));
    }
    let named = |v: &String| c.lost.iter().any(|l| l.kind == VOLUME && l.name == *v);
    if let Some(v) = f.volumes.iter().flatten().find(|v| !named(v)) {
        return Err(no(&format!("the volume {v} is not in what was signed"))
            .fix("begin again with --with-store alone"));
    }
    let key = kermanich_sign::verify(content, NAMESPACE, signature).map_err(|e| no(&e))?;
    let line = key.line();
    let same = |k: &str| kermanich_sign::Public::parse(k).is_ok_and(|p| p.line() == line);
    match approvers.iter().any(|a| a.namespaces.iter().any(|n| n == "/") && same(&a.key)) {
        true => Ok(()),
        false => {
            Err(no("this key belongs to nobody who may let everything go").fix("kermanich approver list"))
        }
    }
}

/// Revision of the store and who may approve, from the core here.
pub async fn asked() -> Result<(i64, Vec<kermanich_proto::approval::Approver>), Fault> {
    let no = |e: String| {
        fault(format!("the core has to say who may approve this: {e}"))
            .fix("systemctl start kermanich-core. If it is broken for good: the same without --with-store, and then delete by hand what stays")
    };
    let Reply::Status(v) = ask(Request::Status).await.map_err(no)? else {
        return Err(no("no status".into()));
    };
    let Reply::Approvers(a) = ask(Request::Approvers).await.map_err(no)? else {
        return Err(no("no list".into()));
    };
    Ok((v.get("revision").and_then(kermanich_model::Value::as_int).unwrap_or(0), a))
}
async fn ask(q: Request) -> Result<Reply, String> {
    let call = wire::call::<_, Reply>(Path::new("/run/kermanich/client.sock"), &q);
    match tokio::time::timeout(Duration::from_secs(20), call).await {
        Ok(r) => r.map_err(|f| f.text),
        Err(_) => Err("the core on this machine does not answer".into()),
    }
}
/// What the core here says about others. Its word counts only while it leads, which it says by answering.
async fn others(me: &str) -> Result<Vec<String>, String> {
    let q = |q| ask(Request::Cluster(q));
    let Reply::Cluster(ClusterReply::Members(m)) = q(ClusterRequest::Members).await? else {
        return Err("an answer of another kind".into());
    };
    let Reply::Cluster(ClusterReply::Nodes(n)) = q(ClusterRequest::Nodes).await? else {
        return Err("an answer of another kind".into());
    };
    besides(me, m, n.into_iter().map(|n| n.name).collect())
}
/// All names that are not of this machine.
fn besides(me: &str, m: Vec<MemberView>, nodes: Vec<String>) -> Result<Vec<String>, String> {
    if !m.is_empty() && !m.iter().any(|m| m.leads) {
        return Err("no core leads".into());
    }
    let mut all = nodes;
    // Without an address no other core can reach it. So that member is the one here, which has just answered, and it calls
    // itself `local` until `kermanich setup --address`.
    if !alone_without_address(&m) {
        all.extend(m.into_iter().map(|m| m.name));
    }
    all.retain(|n| n != me);
    all.sort();
    all.dedup();
    Ok(all)
}
fn agent() -> std::path::PathBuf {
    crate::upgrade::agent_folder().join("kermanich-node")
}
fn node(args: &[&str]) -> Result<String, String> {
    let program = agent();
    let o = Command::new(&program).args(args).output().map_err(|e| format!("{}: {e}", program.display()))?;
    match o.status.success() {
        true => Ok(String::from_utf8_lossy(&o.stdout).trim().to_owned()),
        false => Err(String::from_utf8_lossy(&o.stderr).trim().to_owned()),
    }
}
async fn known(machine: &str) -> Known {
    let core = Path::new(CORE).join("member.key");
    let core = core.exists().then(|| core.display().to_string());
    let args: Vec<&str> = std::iter::once("known").chain(core.as_deref()).collect();
    let by_others = node(&args);
    let here = if by_others.is_err() { Some(others(machine).await) } else { None };
    weigh(by_others, here)
}
/// What `kermanich-node known` says when it has heard of no core but the one here.
const NO_OTHER: &str = "it knows no other core";
/// `here`: which others the core on this machine knows. It is only asked if no other one has answered.
fn weigh(by_others: Result<String, String>, here: Option<Result<Vec<String>, String>>) -> Known {
    let e = match by_others {
        Ok(t) if t == "unknown" => return Known::No,
        Ok(t) => {
            return match t.strip_prefix("known ") {
                Some(what) => Known::Yes(what.into()),
                None => Known::Unclear("an answer of another kind".into()),
            };
        }
        Err(e) => e,
    };
    match here {
        Some(Ok(o)) if !o.is_empty() => Known::Yes(format!("{} belong to it too", o.join(", "))),
        Some(Ok(_)) if e.contains(NO_OTHER) => Known::Alone,
        Some(Err(h)) if e.contains(NO_OTHER) => Known::Unclear(h),
        _ => Known::Unclear(e),
    }
}
pub async fn look() -> Result<Found, Fault> {
    let begun = read_if_there(Path::new(BEGUN))?.map(|b| String::from_utf8_lossy(&b).trim().to_owned());
    let joined = node(&["name"]).ok();
    let joined = joined.and_then(|t| t.split_once(' ').map(|(a, b)| (a.to_owned(), b.to_owned())));
    let names = crate::member::installation().ok().or(joined);
    let traces = [LIB, NODE, CORE, ETC, "/var/lib/openbao"].iter().any(|p| Path::new(p).exists());
    if !traces && begun.is_none() {
        return Err(fault("kermanich is not on this machine"));
    }
    let (installation, machine) = names.unwrap_or_else(|| ("without a name".into(), "this-machine".into()));
    let program = agent().exists();
    Ok(Found {
        known: if begun.is_some() { Known::No } else { known(&machine).await },
        // After the first step the agent has looked, and has removed what it made.
        volumes: if begun.is_some() && !program { Ok(vec![]) } else { volumes() },
        precious: has_store(Path::new(CORE))
            || Path::new(ETC).join(STORE).exists()
            || Path::new(BIRTH).exists()
            || Path::new("/etc/openbao/seal.key").exists(),
        accounts: crate::accounts::known().map_err(|f| f.text),
        installation,
        machine,
        begun,
    })
}
fn volumes() -> Result<Vec<String>, String> {
    // A setup that was cut off early: the agent has never run, so there is nothing of it.
    if !Path::new(NODE).exists() {
        return Ok(vec![]);
    }
    node(&["volumes"]).map(|t| t.lines().map(str::to_owned).collect())
}

/// For people, before they say yes.
pub fn words(f: &Found, s: &Steps) -> String {
    let there = |l: &[&str]| {
        let l: Vec<&str> = l.iter().copied().filter(|p| Path::new(p).exists()).collect();
        l.iter().map(|p| format!("  {p}\n")).collect::<String>()
    };
    let mut t = format!(
        "This takes kermanich off {}, which is part of the installation {}.\n\n",
        f.machine, f.installation
    );
    t += "It ends, in this order: the programs of kermanich and all copies that still run here.\n\nIt removes:\n";
    t += "  the units, the network links and rules, the control groups and the users of kermanich\n";
    t += &there(&[&[LIB, TMPFILES][..], &LINKS].concat());
    t += &there(&OTHERS);
    if !s.store_stays {
        t += &there(&PRECIOUS);
    }
    f.volumes.iter().flatten().for_each(|v| t += &format!("  the volume {v}, with all data on it\n"));
    t += "\nIt leaves:\n";
    if s.store_stays {
        t += &there(&PRECIOUS);
        t += "    The store, the secrets and their keys. This is the only copy here. With them, `kermanich setup` on this\n    machine goes on with the same installation. To let them go too: --with-store\n";
    }
    if Path::new(disk::RECORD).exists() {
        t += "  the disk of the store, with an empty file system\n";
    }
    // Elsewhere others go on with them.
    if s.store_stays || s.store_goes {
        t += &in_cloud(&f.accounts);
    }
    t += "  the Debian packages that setup has installed, because something else may use them by now\n";
    t += "  settings of the kernel such as IP forwarding, until the machine starts again\n";
    t + &format!("\nWhat it does is written to {LOG}.\n")
}

fn in_cloud(accounts: &Result<Vec<String>, String>) -> String {
    let what = match accounts {
        Ok(a) if a.is_empty() => return String::new(),
        Ok(a) => format!("the account {} of AWS", a.join(", ")),
        Err(e) => format!("accounts of AWS, if there are some, because nobody can tell: {e}"),
    };
    format!(
        "  {what}\n    Nothing in it changes, so what kermanich made there goes on and costs money. To end its rights too, do\n    this first, and it says how: kermanich cloud disconnect aws --account <account> --region <region>\n"
    )
}

struct Work<'a> {
    say: &'a mut (dyn FnMut(String) + Send),
    log: fs::File,
}
impl Work<'_> {
    fn note(&mut self, t: impl Into<String>) {
        let t = t.into();
        let _ = writeln!(self.log, "{t}").and_then(|()| self.log.sync_data());
        (self.say)(t);
    }
    fn remove(&mut self, p: &str) -> Done {
        let path = Path::new(p);
        let at = |e: std::io::Error| fault(format!("{p}: {e}"));
        let Ok(m) = fs::symlink_metadata(path) else { return Ok(()) };
        match m.is_dir() {
            // What is mounted there is somebody else's, or not empty for a reason.
            true => one_file_system(path).and_then(|()| fs::remove_dir_all(path).map_err(at))?,
            false => fs::remove_file(path).map_err(at)?,
        }
        self.note(format!("  removed {p}"));
        Ok(())
    }
}
/// Nothing is mounted below. At the folder itself something may be: the disk of the store.
fn one_file_system(p: &Path) -> Done {
    let t = fs::read_to_string("/proc/self/mountinfo").map_err(|e| fault(format!("mountinfo: {e}")))?;
    let below = mounted_below(&t, p);
    match below.first() {
        None => Ok(()),
        Some(m) => Err(fault(format!("{m} is mounted there, so nothing in {} was removed", p.display()))
            .fix(format!("umount {m}, and go on"))),
    }
}
fn mounted_below(mountinfo: &str, p: &Path) -> Vec<String> {
    let points = mountinfo.lines().filter_map(|l| l.split(' ').nth(4)).map(|m| m.replace("\\040", " "));
    points.filter(|m| Path::new(m).starts_with(p)).collect()
}

/// Everything that `judge` has allowed. Can be cut off and repeated.
pub async fn run(f: &Found, s: &Steps, say: &mut (dyn FnMut(String) + Send)) -> Done {
    let _lock = alone()?;
    let log = fs::OpenOptions::new().create(true).append(true).open(LOG);
    let mut w = Work { say, log: log.map_err(|e| fault(format!("{LOG}: {e}")))? };
    w.note(format!("Taking kermanich off {}, installation {}", f.machine, f.installation));
    // From here on the cores cannot be asked any more, so what they said is kept.
    if f.begun.is_none() {
        let what = match (s.store_goes, s.store_stays) {
            (true, _) => GOES,
            (_, true) => STAYS,
            _ => ELSEWHERE,
        };
        write(Path::new(BEGUN), what.as_bytes(), "root", "root", 0o600)?;
    }
    let all = units::all();
    // Whoever could start something again goes first.
    let names = [
        "kermanich-audit.timer",
        "kermanich-backup-login.timer",
        "kermanich-backup-login",
        "kermanich-backup.timer",
        "kermanich-volume-backups.timer",
        "kermanich-volume-backups",
    ]
    .into_iter()
    .chain([
        "kermanich-ui",
        "kermanich-node",
        "kermanich-engine-postgres",
        "kermanich-courier",
        "kermanich-core",
    ])
    .chain(all.iter().map(|u| u.name));
    for u in names {
        let there = is_active(u);
        let _ = Command::new("systemctl").args(["disable", "--quiet", "--now", u]).output();
        if is_active(u) {
            return Err(fault(format!("{u} does not end")).fix(format!("journalctl -u {u} -n 50")));
        }
        if there {
            w.note(format!("  stopped {u}"));
        }
    }
    if agent().exists() && Path::new(NODE).exists() {
        let how: &[&str] = if s.store_goes { &["leave", "with-volumes"] } else { &["leave"] };
        node(how).map_err(|e| fault(e).fix("the same command again goes on"))?;
        w.note("  ended all copies, and removed their network and their files");
    }
    // It must not be stopped by hand, because its end is the end of all copies. They have ended.
    let copies = units::copies().0;
    let _ = Command::new("systemctl").args(["disable", "--quiet", copies]).output();
    let mut files: Vec<String> = all.iter().map(|u| format!("{}.service", u.name)).collect();
    files.extend(units::timer().into_iter().map(|t| t.0.to_owned()));
    files.extend([copies.to_owned(), units::SLICE.0.to_owned()]);
    for f in &files {
        w.remove(&format!("{UNITS}/{f}"))?;
        // Changes that a person has made with `systemctl edit`.
        w.remove(&format!("{UNITS}/{f}.d"))?;
    }
    w.remove(TMPFILES)?;
    command(Command::new("systemctl").arg("daemon-reload"))?;
    // Without its file nothing forbids that any more, and nothing is left to run at its end.
    for u in [copies, units::SLICE.0] {
        let _ = Command::new("systemctl").args(["stop", u]).output();
        if is_active(u) {
            w.note(format!("  {u} is empty, and goes when the machine starts again"));
        }
    }
    let _ = Command::new("systemctl").args(["reset-failed", "kermanich*", "openbao*"]).output();
    for p in OTHERS {
        w.remove(p)?;
    }
    if !s.store_stays {
        disk::empty(&mut |t| w.note(t))?;
        for p in PRECIOUS {
            w.remove(p)?;
        }
    }
    for p in LINKS {
        // Another program of this name is not ours.
        if fs::read_link(p).is_ok_and(|to| to.starts_with(LIB)) {
            w.remove(p)?;
        }
    }
    // Where a machine that is only a node had them.
    w.remove("/usr/local/bin/kermanich-hold")?;
    w.remove("/usr/local/bin/kermanich-node")?;
    w.remove(LIB)?;
    if !s.store_stays {
        users(&mut w)?;
    }
    w.remove(BEGUN)?;
    w.remove(crate::LOCK)?;
    let left = left(s);
    if !left.is_empty() {
        return Err(
            fault(format!("still there: {}", left.join(", "))).fix(format!("see {LOG}, and run it again"))
        );
    }
    w.note(match s.store_stays {
        true => "Done. The store and the secrets are where they were",
        false => "Done. Nothing of kermanich is left but the log of this",
    });
    Ok(())
}
/// Only those to whom nothing belongs any more: the next user with this number would own it.
fn users(w: &mut Work) -> Done {
    for u in USERS {
        let Some(id) = id_of("/etc/passwd", u) else { continue };
        let own = |p: &str| {
            fs::read_dir(p).into_iter().flatten().flatten().any(|e| e.metadata().is_ok_and(|m| m.uid() == id))
        };
        if let Some(p) =
            ["/var/lib", "/var/log", "/etc", "/run", "/srv", "/home"].into_iter().find(|p| own(p))
        {
            w.note(format!("  the user {u} stays, because something in {p} belongs to it"));
            continue;
        }
        command(Command::new("userdel").arg(u))?;
        w.note(format!("  removed the user {u}"));
    }
    for g in GROUPS {
        if id_of("/etc/group", g).is_some() {
            command(Command::new("groupdel").arg(g))?;
            w.note(format!("  removed the group {g}"));
        }
    }
    Ok(())
}
fn left(s: &Steps) -> Vec<String> {
    let mut all: Vec<&str> = OTHERS.into_iter().chain([LIB, TMPFILES]).collect();
    if !s.store_stays {
        all.extend(PRECIOUS);
    }
    all.into_iter().filter(|p| Path::new(p).exists()).map(str::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kermanich_proto::approval::Approver;

    fn found(known: Known) -> Found {
        Found {
            installation: "prod".into(),
            machine: "m1".into(),
            known,
            volumes: Ok(vec![]),
            precious: true,
            accounts: Ok(vec![]),
            begun: None,
        }
    }
    #[test]
    fn no_answer_is_a_no() {
        let w = Wish::default();
        let why = |f: &Found, w: &Wish| judge(f, w).unwrap_err();
        let f = why(&found(Known::Yes("node m1".into())), &w);
        assert!(f.text.contains("still counts") && f.fix.contains("node remove m1"), "{f:?}");
        // Nobody can state that away: others were asked, and they know it.
        let last = Wish { last_machine: true, ..w.clone() };
        assert!(why(&found(Known::Yes("member".into())), &last).text.contains("still counts"));
        let silent = found(Known::Unclear("192.0.2.1:14610 does not answer".into()));
        assert!(why(&silent, &w).fix.contains("--last-machine"));
        assert_eq!(judge(&silent, &last).unwrap(), Steps { store_goes: false, store_stays: true });
        // All data may go with a signature, but only from the last machine, and never unseen.
        let all = Wish { with_store: true, ..Wish::default() };
        let vol = |known| Found { volumes: Ok(vec!["vol-1".into()]), ..found(known) };
        assert!(judge(&vol(Known::Alone), &all).unwrap().store_goes);
        assert_eq!(why(&vol(Known::No), &all).code, "StillInUse");
        assert!(why(&vol(Known::Alone), &w).fix.contains("--with-store"));
        assert!(why(&Found { volumes: Err("vgs".into()), ..found(Known::Alone) }, &all).text.contains("vgs"));
        // Volumes, or that nobody can see whether there are some.
        for volumes in [Ok(vec!["vol-1".to_owned()]), Err("vgs does not end".to_owned())] {
            for known in [Known::No, Known::Alone] {
                assert_eq!(
                    why(&Found { volumes: volumes.clone(), ..found(known) }, &last).code,
                    "StillInUse"
                );
            }
        }
    }
    #[test]
    fn the_last_machine_names_what_stays_in_the_cloud() {
        let last = Steps { store_goes: true, store_stays: false };
        let with = |accounts| Found { accounts, ..found(Known::Alone) };
        let two = with(Ok(vec!["111122223333".into(), "444455556666".into()]));
        let t = words(&two, &last);
        assert!(t.contains("111122223333, 444455556666") && t.contains("cloud disconnect aws"), "{t}");
        assert!(words(&with(Err("line 3".into())), &last).contains("nobody can tell: line 3"));
        // Without an account nobody reads about AWS, and other machines go on with theirs.
        assert!(!words(&with(Ok(vec![])), &last).contains("AWS"));
        assert!(!words(&two, &Steps { store_goes: false, store_stays: false }).contains("AWS"));
    }
    #[test]
    fn a_core_without_an_address_is_the_one_here() {
        let at = |name: &str, address: &str| MemberView {
            name: name.into(),
            id: 1,
            address: address.into(),
            leads: true,
            votes: true,
            applied: None,
            program: None,
            secrets: None,
        };
        let is = |m: Vec<MemberView>, n: &[&str]| besides("m1", m, n.iter().map(|n| n.to_string()).collect());
        assert_eq!(is(vec![at("local", "local")], &["m1"]), Ok(vec![]));
        assert_eq!(is(vec![at("local", "local")], &["m1", "m2"]), Ok(vec!["m2".into()]));
        assert_eq!(is(vec![at("m1", "192.0.2.1:14611")], &["m1"]), Ok(vec![]));
        // A machine with an address may be called that.
        assert_eq!(is(vec![at("local", "192.0.2.2:14611")], &["m1"]), Ok(vec!["local".into()]));
        let two = vec![at("m1", "192.0.2.1:14611"), at("m2", "192.0.2.2:14611")];
        assert_eq!(is(two, &["m1", "m2"]), Ok(vec!["m2".into()]));
        let silent = MemberView { leads: false, ..at("local", "local") };
        assert!(is(vec![silent], &["m1"]).is_err());
    }
    #[test]
    fn silence_is_never_taken_for_a_no() {
        let silent = || Err(NO_OTHER.to_owned());
        assert_eq!(weigh(Ok("unknown".into()), None), Known::No);
        assert_eq!(weigh(Ok("known node m1".into()), None), Known::Yes("node m1".into()));
        assert_eq!(weigh(silent(), Some(Ok(vec![]))), Known::Alone);
        assert!(matches!(weigh(silent(), Some(Ok(vec!["m2".into()]))), Known::Yes(_)));
        for odd in [Ok(String::new()), Ok("panic".into()), Err("192.0.2.1 does not answer".into())] {
            assert!(matches!(weigh(odd, None), Known::Unclear(_)));
        }
        assert!(matches!(weigh(silent(), Some(Err("no core leads".into()))), Known::Unclear(_)));
        // There is another core, and it is silent. What the one here knows can only make it worse.
        let away = || Err("192.0.2.1 does not answer".to_owned());
        assert!(matches!(weigh(away(), Some(Ok(vec!["m2".into()]))), Known::Yes(_)));
        assert!(matches!(weigh(away(), Some(Ok(vec![]))), Known::Unclear(_)));
    }
    #[test]
    fn the_only_copy_stays() {
        let (w, all) = (Wish::default(), Wish { with_store: true, ..Wish::default() });
        assert_eq!(judge(&found(Known::Alone), &w).unwrap(), Steps { store_goes: false, store_stays: true });
        assert_eq!(
            judge(&found(Known::Alone), &all).unwrap(),
            Steps { store_goes: true, store_stays: false }
        );
        // Others have it.
        assert_eq!(judge(&found(Known::No), &w).unwrap(), Steps { store_goes: false, store_stays: false });
        assert!(judge(&found(Known::No), &all).is_err());
        // After a cut the first answer counts, and nobody has to be asked again.
        let begun = |t: &str| Found { begun: Some(t.into()), ..found(Known::No) };
        let steps = |t: &str| judge(&begun(t), &w).unwrap();
        assert!(steps(STAYS).store_stays && steps(GOES).store_goes && !steps(ELSEWHERE).store_stays);
        for cut in ["", "every", "removed"] {
            assert_eq!(steps(cut), Steps { store_goes: false, store_stays: true }, "{cut}");
        }
        // No way around the signature.
        for t in [STAYS, ELSEWHERE, ""] {
            assert!(judge(&begun(t), &all).is_err(), "{t}");
        }
    }
    #[test]
    fn everything_goes_only_with_a_signature_for_this_moment() {
        let f = found(Known::Alone);
        let key = |n: u8| ed25519_dalek::SigningKey::from_bytes(&[n; 32]);
        let may = |n: u8, place: &str| Approver {
            name: "ann".into(),
            key: kermanich_sign::Public::from_key(&key(n)).line(),
            namespaces: vec![place.into()],
            hardware: false,
        };
        let now = 1_000_000_000_000;
        let c = consent(&f, 7, "none", now);
        let by = |n| kermanich_sign::sign(&c, NAMESPACE, &key(n));
        let all = [may(1, "/"), may(2, "/shop")];
        signed(&f, &c, &by(1), &all, now).unwrap();
        let no = |r: Done| r.unwrap_err().text;
        assert!(no(signed(&f, &c, &by(2), &all, now)).contains("belongs to nobody"));
        assert!(no(signed(&f, &c, &by(3), &all, now)).contains("belongs to nobody"));
        assert!(no(signed(&f, &c, &by(1), &all, now + 3_700_000)).contains("another time"));
        assert!(no(signed(&f, &c, &by(1), &all, now - 600_000)).contains("another time"));
        let other = Found { machine: "m2".into(), ..f.clone() };
        assert!(no(signed(&other, &c, &by(1), &all, now)).contains("another machine"));
        let other = Found { installation: "dev".into(), ..f.clone() };
        assert!(no(signed(&other, &c, &by(1), &all, now)).contains("another machine"));
        // One that came meanwhile.
        let more = Found { volumes: Ok(vec!["vol-1".into()]), ..f.clone() };
        assert!(no(signed(&more, &c, &by(1), &all, now)).contains("vol-1"));
        let c2 = consent(&more, 7, "none", now);
        signed(&more, &c2, &kermanich_sign::sign(&c2, NAMESPACE, &key(1)), &all, now).unwrap();
        let purpose = kermanich_sign::sign(&c, "something else", &key(1));
        assert!(signed(&f, &c, &purpose, &all, now).is_err());
    }
    /// Every backup leaves its lock, and `uninstall` did not know it.
    #[test]
    fn everything_in_run_is_known_here() {
        // The first two belong to a backup server, which stays, and to a disk that is only mounted while it is prepared.
        let mut known = vec!["/run/kermanich-backup-server.lock", "/run/kermanich-store-disk", crate::LOCK];
        known.extend(OTHERS);
        let mut dirs = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
        let mut found = 0;
        // In two parts, or it would find itself.
        let word = ["/run/", "kerm"].concat();
        while let Some(d) = dirs.pop() {
            for f in fs::read_dir(d).unwrap().map(|e| e.unwrap().path()) {
                if f.is_dir() {
                    dirs.push(f);
                    continue;
                }
                for part in fs::read_to_string(&f).unwrap().split(&format!("\"{word}")).skip(1) {
                    let p = format!("{word}{}", part.split(['"', '{']).next().unwrap());
                    let it = known.iter().any(|k| p == *k || p.starts_with(&format!("{k}/")));
                    assert!(it, "{}: uninstall does not take {p} away", f.display());
                    found += 1;
                }
            }
        }
        assert!(found > 5, "{found}");
    }
    #[test]
    fn nothing_that_is_mounted_is_deleted() {
        let t = "36 35 98:0 / /var/lib/openbao rw - ext4 /dev/sdb rw\n\
                 37 35 98:0 / /var/lib/kermanich-node/a\\040b rw - ext4 /dev/sdc rw\n";
        assert_eq!(mounted_below(t, Path::new(NODE)), ["/var/lib/kermanich-node/a b"]);
        assert_eq!(mounted_below(t, Path::new("/var/lib/kermanich")), Vec::<String>::new());
        assert_eq!(mounted_below(t, Path::new("/var/lib/openbao")).len(), 1);
    }
}
