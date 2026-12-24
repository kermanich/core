//! A disk of its own for the store: programs that write much can then neither fill it nor make it slow.
//!
//! The store, OpenBao and its audit files lie in three folders of one file system, and each is mounted at
//! its usual place. `/etc/kermanich/store-disk.yaml` is written before the disk is touched and says which
//! file system is ours. The file `READY` switches the mounts on, all at once, after everything was copied.
use crate::{Done, ETC, Setup, fault, files::*};
use kermanich_model::Value;
use kermanich_proto::Fault;
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Seek, SeekFrom},
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) const RECORD: &str = "/etc/kermanich/store-disk.yaml";
const READY: &str = "/etc/kermanich/store-disk.ready";
const AT: &str = "/var/lib/kermanich.disk";
const LEAST: u64 = 4 << 30;
/// Folder on the disk, usual place, unit that mounts it there.
const PARTS: [(&str, &str, &str); 3] = [
    ("core", "/var/lib/kermanich", "var-lib-kermanich.mount"),
    ("openbao", "/var/lib/openbao", "var-lib-openbao.mount"),
    ("audit", "/var/log/openbao", "var-log-openbao.mount"),
];
const DISK: &str = "var-lib-kermanich.disk.mount";
/// Everything that may write to the three folders.
const WRITERS: [&str; 5] =
    ["kermanich-audit.timer", "kermanich-ui", "kermanich-core", "kermanich-courier", "openbao"];
/// What is at the beginning of a disk that nobody has used. Data without a known mark is data too.
const LOOK: u64 = 4 << 20;

fn output(program: &str, args: &[&str]) -> Result<(Option<i32>, String), Fault> {
    let o = Command::new(program).args(args).output();
    let o = o.map_err(|e| fault(format!("cannot start {program}: {e}")))?;
    Ok((o.status.code(), String::from_utf8_lossy(&o.stdout).trim().to_owned()))
}
/// What `blkid` finds by looking at the disk itself. `None`: it found nothing. Anything unclear is an error.
fn signature(device: &str) -> Result<Option<String>, Fault> {
    match output("blkid", &["-p", "-o", "export", device])? {
        (Some(2), _) => Ok(None),
        (Some(0), t) if !t.is_empty() => Ok(Some(t)),
        (c, _) => Err(fault(format!("{device}: blkid cannot say what is on it (exit code {c:?})"))),
    }
}
fn value<'a>(export: &'a str, key: &str) -> Option<&'a str> {
    export.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
}
/// Refuses every disk that may hold something.
fn must_be_empty(device: &str) -> Done {
    let at = |e: std::io::Error| fault(format!("{device}: {e}"));
    let no = |what: String| {
        Err(fault(format!("{device} {what}. Nothing was changed"))
            .fix("give an empty disk. If nothing on this one is needed: sudo blkdiscard --zeroout <device>"))
    };
    if !fs::metadata(device).map_err(at)?.file_type().is_block_device() {
        return no("is not a disk".into());
    }
    if let Some(found) = signature(device)? {
        let what = value(&found, "TYPE").or(value(&found, "PTTYPE")).unwrap_or("something").to_owned();
        return no(format!("already holds `{what}`"));
    }
    let (code, marks) = output("wipefs", &["--no-act", "--parsable", device])?;
    if code != Some(0) || marks.lines().any(|l| !l.starts_with('#')) {
        return no(format!("has marks of something else: {}", marks.replace('\n', " ")));
    }
    // Partitions, volumes and everything else that the kernel has built on it.
    let (code, tree) = output("lsblk", &["--noheadings", "--raw", "--output", "NAME", device])?;
    if code != Some(0) || tree.lines().count() != 1 {
        return no("has partitions or is part of something else".into());
    }
    // The kernel gives a disk exclusively only while nobody uses it.
    let flags = rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::EXCL | rustix::fs::OFlags::CLOEXEC;
    let f = rustix::fs::open(device, flags, rustix::fs::Mode::empty()).map_err(|e| at(e.into()))?;
    let mut f = fs::File::from(f);
    let size = f.seek(SeekFrom::End(0)).map_err(at)?;
    if size < LEAST {
        return no(format!("has {} MiB, and {} are needed", size >> 20, LEAST >> 20));
    }
    for from in [0, size - LOOK] {
        f.seek(SeekFrom::Start(from)).map_err(at)?;
        let mut b = vec![0; LOOK as usize];
        f.read_exact(&mut b).map_err(at)?;
        if b.iter().any(|b| *b != 0) {
            return no("has no known mark, but it is not empty".into());
        }
    }
    Ok(())
}
struct Record {
    device: String,
    uuid: String,
    /// Names such as `/dev/sdb` may mean another disk after a restart.
    identity: String,
}
/// Size, serial number and worldwide name, as far as the disk has them.
fn identity(device: &str) -> Result<String, Fault> {
    let what = ["--noheadings", "--nodeps", "--bytes", "--raw", "--output", "SIZE,SERIAL,WWN", device];
    match output("lsblk", &what)? {
        // Only what can stand in a file without quotes of its own.
        (Some(0), t) if !t.is_empty() => {
            Ok(t.chars().filter(|c| c.is_ascii_alphanumeric() || " ._:-".contains(*c)).collect())
        }
        _ => Err(fault(format!("{device}: lsblk cannot say which disk this is"))),
    }
}
fn record() -> Result<Option<Record>, Fault> {
    let Some(text) = read_if_there(Path::new(RECORD))? else { return Ok(None) };
    let docs = kermanich_file::parse(RECORD, &text).map_err(|e| fault(e.to_string()))?;
    let get = |k: &str| {
        let found = docs.first().and_then(|d| d.value.get(k)).and_then(Value::as_text);
        found.map(str::to_owned).ok_or_else(|| fault(format!("{RECORD}: `{k}` is missing")))
    };
    Ok(Some(Record { device: get("device")?, uuid: get("uuid")?, identity: get("identity")? }))
}
fn mounted(at: &str) -> Result<bool, Fault> {
    let t = fs::read_to_string("/proc/self/mountinfo").map_err(|e| fault(e.to_string()))?;
    Ok(t.lines().any(|l| l.split(' ').nth(4) == Some(at)))
}
fn units(uuid: &str) -> Vec<(&'static str, String)> {
    let unit = |about: &str, more: &str, what: &str, at: &str, kind: &str| {
        format!(
            "# Written by `kermanich setup --store-disk`.
[Unit]
Description={about}
ConditionPathExists={READY}
{more}
[Mount]
What={what}
Where={at}
{kind}
[Install]
WantedBy=multi-user.target
"
        )
    };
    let what = format!("/dev/disk/by-uuid/{uuid}");
    let disk =
        unit("The disk of the store", "", &what, AT, "Type=ext4\nOptions=noatime,nosuid,nodev,noexec\n");
    let part = |(folder, at, name): (&str, &str, &'static str)| {
        // Without the disk these fail, and then the programs do not start. An empty folder in its place
        // would look like an installation without anything in it.
        let after = format!("BindsTo={DISK}\nAfter={DISK}\n");
        let text = unit(
            &format!("{at} on the disk of the store"),
            &after,
            &format!("{AT}/{folder}"),
            at,
            "Type=none\nOptions=bind\n",
        );
        (name, text)
    };
    std::iter::once((DISK, disk)).chain(PARTS.map(part)).collect()
}

/// The name of the file system on the disk of a backup server. ext4 takes 16 signs.
const BACKUPS: &str = "kermanich-backup";
const FSTAB: &str = "/etc/fstab";
/// Without `nofail` a dead disk would keep the whole machine from starting, and nobody could log in.
const OPTIONS: &str = "ext4 noatime,nosuid,nodev,noexec,nofail 0 2";

/// For `backup-server setup --disk`: an empty disk gets a file system, and one that such a server has made before
/// is only mounted. Anything else is refused.
pub(crate) fn for_backups(device: &str, at: &Path, new_disk: bool) -> Result<Option<String>, Fault> {
    let path = at.to_str().unwrap_or("");
    let plain = |c: char| c.is_ascii_alphanumeric() || "/-_.".contains(c);
    if !path.starts_with('/') || path.len() < 2 || path.ends_with('/') || !path.chars().all(plain) {
        return Err(fault(format!("{path}: --at has to be a full path of letters, digits and - _ .")));
    }
    let ours = |d: &str| -> Result<Option<String>, Fault> {
        let Some(found) = signature(d)? else { return Ok(None) };
        let is = value(&found, "TYPE") == Some("ext4") && value(&found, "LABEL") == Some(BACKUPS);
        Ok(value(&found, "UUID").filter(|_| is).map(str::to_owned))
    };
    let old = ours(device)?;
    if mounted(path)? {
        let (_, from) = output("findmnt", &["--noheadings", "--output", "UUID", "--mountpoint", path])?;
        return match old {
            Some(id) if id == from => Ok(None),
            _ => Err(fault(format!("another disk is mounted at {path}. Nothing was changed"))),
        };
    }
    // What lies there now would be hidden behind the disk.
    make_folder(at, "root", "root", 0o755)?;
    if fs::read_dir(at).map_err(|e| fault(format!("{path}: {e}")))?.next().is_some() {
        return Err(fault(format!("{path} is not empty, and the disk would hide what is in it"))
            .fix("take another folder"));
    }
    let mut table = String::from_utf8(read_if_there(Path::new(FSTAB))?.unwrap_or_default())
        .map_err(|_| fault(format!("{FSTAB} is no text")))?;
    let same = |l: &str| l.split_whitespace().nth(1) == Some(path) && !l.trim_start().starts_with('#');
    // The disk before this one. Its line would mount nothing, or the wrong one. Said before the new one gets a
    // file system, because after that it would look like one with backups.
    if let Some(l) = table.lines().find(|l| same(l))
        && !new_disk
        && !old.as_ref().is_some_and(|id| l.contains(id.as_str()))
    {
        return Err(fault(format!("{FSTAB} names another disk for {path}: {l}. Nothing was changed"))
            .fix("mount that one. If it is lost and this one shall take its place, add --new-disk"));
    }
    let new = old.is_none();
    let id = match old {
        Some(id) => id,
        None => {
            must_be_empty(device)?;
            command(Command::new("mkfs.ext4").args(["-q", "-L", BACKUPS, device]))?;
            ours(device)?.ok_or_else(|| fault(format!("{device}: the new file system cannot be found")))?
        }
    };
    match table.lines().find(|l| same(l)) {
        Some(l) if l.contains(&id) => {}
        Some(l) => {
            let new = format!("UUID={id} {path} {OPTIONS}");
            let text = table.replace(l, &new);
            write(Path::new(FSTAB), text.as_bytes(), "root", "root", 0o644)?;
        }
        None => {
            if !table.is_empty() && !table.ends_with('\n') {
                table.push('\n');
            }
            table += &format!("UUID={id} {path} {OPTIONS}\n");
            write(Path::new(FSTAB), table.as_bytes(), "root", "root", 0o644)?;
        }
    }
    command(Command::new("systemctl").arg("daemon-reload"))?;
    command(Command::new("mount").arg(path))?;
    Ok(Some(match new {
        true => format!("{device} was empty and got a file system. It is mounted at {path}"),
        false => format!(
            "{device} has backups from before. It is mounted at {path}, and nothing on it was changed"
        ),
    }))
}

/// For `uninstall`: the store goes from its disk, and the disk is free again. Its file system stays.
pub(crate) fn empty(say: &mut dyn FnMut(String)) -> Done {
    let Some(r) = record()? else { return Ok(()) };
    let stop = |unit: &str| command(Command::new("systemctl").args(["disable", "--quiet", "--now", unit]));
    for (_, at, unit) in PARTS {
        stop(unit)?;
        if mounted(at)? {
            return Err(fault(format!(
                "{at} is still in use, so nothing on the disk of the store was removed"
            )));
        }
    }
    if mounted(AT)? {
        for (folder, ..) in PARTS {
            let p = Path::new(AT).join(folder);
            if p.exists() {
                fs::remove_dir_all(&p).map_err(|e| fault(format!("{}: {e}", p.display())))?;
            }
        }
        stop(DISK)?;
        say(format!("  removed the store from {}, which has an empty file system now", r.device));
    }
    for (name, _) in units(&r.uuid) {
        let file = Path::new("/etc/systemd/system").join(name);
        if file.exists() {
            fs::remove_file(&file).map_err(|e| fault(format!("{}: {e}", file.display())))?;
        }
    }
    // Only an empty folder, never what may be mounted there after all.
    let _ = fs::remove_dir(AT);
    command(Command::new("systemctl").arg("daemon-reload"))
}

impl Setup<'_> {
    pub(crate) fn store_disk(&mut self) -> Done {
        let known = record()?;
        let device = match (&self.o.store_disk, &known) {
            (None, None) => return Ok(()),
            (Some(d), _) => {
                let p = fs::canonicalize(d).map_err(|e| fault(format!("{}: {e}", d.display())))?;
                p.display().to_string()
            }
            (None, Some(r)) => r.device.clone(),
        };
        let r = match known {
            Some(r) => r,
            None => {
                must_be_empty(&device)?;
                let uuid = fs::read_to_string("/proc/sys/kernel/random/uuid");
                let uuid = uuid.map_err(|e| fault(e.to_string()))?.trim().to_owned();
                let identity = identity(&device)?;
                let text = format!(
                    "# Written by `kermanich setup --store-disk`. The file system with this UUID holds the store.\n\
                     device: \"{device}\"\nuuid: \"{uuid}\"\nidentity: \"{identity}\"\n"
                );
                write(Path::new(RECORD), text.as_bytes(), "root", "root", 0o644)?;
                Record { device: device.clone(), uuid, identity }
            }
        };
        let by_uuid = format!("/dev/disk/by-uuid/{}", r.uuid);
        if Path::new(READY).exists() {
            if self.o.store_disk.is_some()
                && fs::canonicalize(&by_uuid).ok().as_deref() != Some(Path::new(&device))
            {
                return Err(fault(format!("the store has its own disk already: {RECORD}")));
            }
            return self.switch_on(&r.uuid);
        }
        if !Path::new(&by_uuid).exists() {
            // Cut off before or while it was formatted. Only the disk that was empty then is ever touched.
            let there = signature(&r.device)?;
            let strange = there.as_deref().is_some_and(|t| value(t, "UUID") != Some(&r.uuid));
            if strange || identity(&r.device)? != r.identity {
                return Err(fault(format!("{} is not the empty disk that it was", r.device))
                    .fix(format!("look what is on it. To choose another disk: sudo rm {RECORD}")));
            }
            let options = ["-q", "-F", "-m", "0", "-L", "kermanich-store", "-U", &r.uuid, &r.device];
            command(Command::new("mkfs.ext4").args(options))?;
            command(Command::new("udevadm").args(["settle", "--timeout=30"]))?;
            self.changed(format!("{} is formatted for the store", r.device));
        }
        self.copy_over(&by_uuid)?;
        self.switch_on(&r.uuid)
    }
    /// With all writers stopped, and from the beginning each time: they may have run since the last attempt.
    fn copy_over(&mut self, by_uuid: &str) -> Done {
        for u in WRITERS.iter().filter(|u| crate::is_active(u)) {
            command(Command::new("systemctl").args(["stop", u]))?;
        }
        let tmp = "/run/kermanich-store-disk";
        make_folder(Path::new(tmp), "root", "root", 0o700)?;
        if !mounted(tmp)? {
            command(Command::new("mount").args(["-o", "noatime", by_uuid, tmp]))?;
        }
        for (folder, from, _) in PARTS {
            let to = Path::new(tmp).join(folder);
            match fs::remove_dir_all(&to) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(fault(format!("{}: {e}", to.display())));
                }
                _ => {}
            }
            // With numbers of users, times and all other properties. A missing folder is a new installation.
            match Path::new(from).is_dir() {
                true => {
                    command(Command::new("cp").args(["--archive", "--no-target-directory", from]).arg(&to))?
                }
                false => _ = make_folder(&to, "root", "root", 0o700)?,
            }
        }
        command(Command::new("sync").args(["--file-system", tmp]))?;
        command(Command::new("umount").arg(tmp))
    }
    fn switch_on(&mut self, uuid: &str) -> Done {
        let mut reload = false;
        for (name, text) in units(uuid) {
            let file = Path::new("/etc/systemd/system").join(name);
            reload |= write(&file, text.as_bytes(), "root", "root", 0o644)?;
        }
        if reload {
            command(Command::new("systemctl").arg("daemon-reload"))?;
        }
        let names: Vec<&str> = units(uuid).iter().map(|u| u.0).collect();
        command(Command::new("systemctl").args(["enable", "--quiet"]).args(&names))?;
        // From here on, also after a power cut, the copy is the store.
        if write(Path::new(READY), b"", "root", "root", 0o644)? {
            self.changed("the store is on its own disk");
        }
        for (_, at, unit) in PARTS {
            if mounted(at)? {
                continue;
            }
            for u in WRITERS.iter().filter(|u| crate::is_active(u)) {
                command(Command::new("systemctl").args(["stop", u]))?;
            }
            if fs::read_dir(at).is_ok_and(|mut d| d.next().is_some()) {
                let old = format!("{at}.before-{}", kermanich_model::Id::fresh());
                fs::rename(at, &old).map_err(|e| fault(format!("{old}: {e}")))?;
                (self.say)(format!("The old files are in {old}. Delete them when all is well"));
            }
            fs::create_dir_all(at).map_err(|e| fault(format!("{at}: {e}")))?;
            command(Command::new("systemctl").args(["start", unit]))?;
            if !mounted(at)? {
                return Err(fault(format!("{at} is not mounted")).fix(format!("systemctl status {unit}")));
            }
        }
        Ok(())
    }
    /// For a machine that no core has seen yet. Later only people decide.
    pub(crate) fn without_programs(&mut self) -> Done {
        if !self.o.no_programs {
            return Ok(());
        }
        let path = Path::new(ETC).join("node.yaml");
        let old = read_if_there(&path)?.unwrap_or_default();
        let text = String::from_utf8(old).map_err(|_| fault("node.yaml is not text"))?;
        if text.lines().any(|l| l.starts_with("programs:")) {
            return Ok(());
        }
        if Path::new("/var/lib/kermanich-node/copies").exists() {
            return Err(fault("this machine is known already, so `--no-programs` would change nothing")
                .fix("kermanich node close <name> --why <reason>"));
        }
        let end = if text.is_empty() || text.ends_with('\n') { "" } else { "\n" };
        let text = format!(
            "{text}{end}# Counts when the machine joins. Later: kermanich node open\nprograms: false\n"
        );
        write(&path, text.as_bytes(), "root", "root", 0o644)?;
        self.changed(format!("{}: no programs here", path.display()));
        Ok(())
    }
}

/// Names of the disks under a folder: a partition leads to its disk, a volume to the disks of its group, and
/// a file that is used as a disk to the one on which it lies.
fn disks_of(p: &Path) -> BTreeSet<String> {
    fn below(dev: PathBuf, out: &mut BTreeSet<String>, depth: u8) {
        if depth > 8 {
            return;
        }
        let parts: Vec<PathBuf> =
            fs::read_dir(dev.join("slaves")).into_iter().flatten().flatten().map(|e| e.path()).collect();
        let file = fs::read_to_string(dev.join("loop/backing_file"));
        if !parts.is_empty() {
            parts.into_iter().filter_map(|p| p.canonicalize().ok()).for_each(|p| below(p, out, depth + 1));
        } else if let Ok(f) = file {
            under(Path::new(f.trim()), out, depth + 1);
        } else if dev.join("partition").exists() {
            dev.parent().into_iter().for_each(|d| below(d.to_owned(), out, depth + 1));
        } else if let Some(n) = dev.file_name() {
            out.insert(n.to_string_lossy().into_owned());
        }
    }
    fn under(p: &Path, out: &mut BTreeSet<String>, depth: u8) {
        let Ok(m) = fs::metadata(p) else { return };
        let (major, minor) = (rustix::fs::major(m.dev() as _), rustix::fs::minor(m.dev() as _));
        if let Ok(d) = fs::canonicalize(format!("/sys/dev/block/{major}:{minor}")) {
            below(d, out, depth);
        }
    }
    let mut out = BTreeSet::new();
    under(p, &mut out, 0);
    out
}
/// Disks that the store shares with programs, or why nobody can tell.
pub fn shared() -> Result<Vec<String>, String> {
    let (store, programs) = (Path::new("/var/lib/kermanich"), Path::new("/var/lib/kermanich-node"));
    let mut of_programs = disks_of(programs);
    let of_store = disks_of(store);
    if of_store.is_empty() || of_programs.is_empty() {
        return Err("cannot find out on which disks the store and the programs are".into());
    }
    // Volumes may lie in a group of their own.
    let mapped = fs::read_dir("/sys/class/block").into_iter().flatten().flatten();
    for d in mapped.filter_map(|e| e.path().canonicalize().ok()) {
        let name = fs::read_to_string(d.join("dm/name")).unwrap_or_default();
        if name.contains("-vol--") || name.trim().ends_with("-pool") {
            for s in fs::read_dir(d.join("slaves")).into_iter().flatten().flatten() {
                if let Ok(dev) = fs::read_to_string(s.path().join("dev"))
                    && let Ok(p) = fs::canonicalize(format!("/sys/dev/block/{}", dev.trim()))
                {
                    of_programs.extend(p.file_name().map(|n| n.to_string_lossy().into_owned()));
                }
            }
        }
    }
    Ok(of_store.intersection(&of_programs).cloned().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn units_hang_together() {
        let all = units("1234");
        assert_eq!(all.len(), 4);
        for (name, text) in &all {
            let at = text.lines().find_map(|l| l.strip_prefix("Where=/")).unwrap();
            assert_eq!(*name, format!("{}.mount", at.replace('/', "-")));
            assert!(text.contains(&format!("ConditionPathExists={READY}")));
            assert_eq!(text.contains(&format!("BindsTo={DISK}")), *name != DISK);
        }
        // Whoever writes to one of the folders starts after it is mounted, or not at all.
        for u in crate::units::all().iter().filter(|u| ["openbao", "kermanich-core"].contains(&u.name)) {
            assert!(u.text.contains("RequiresMountsFor=/var/lib/"), "{}", u.name);
        }
    }
    #[test]
    fn only_a_disk_is_taken() {
        let e = must_be_empty("/etc/hosts").unwrap_err();
        assert!(e.text.contains("is not a disk"), "{}", e.text);
    }
}
