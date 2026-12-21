//! Files with an owner, replaced in one step and only when they differ.
use crate::fault;
use kermanich_proto::Fault;
use rustix::{
    fs::{AtFlags, FileType, Mode, OFlags},
    io::Errno,
};
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::{fd::OwnedFd, unix::fs::fchown};
use std::path::{Component, Path};
use std::process::{Command, Stdio};

pub fn sha256(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|b| format!("{b:02x}")).collect()
}
/// Number of a user or group from `/etc/passwd` or `/etc/group`.
pub fn id_of(file: &str, name: &str) -> Option<u32> {
    let text = fs::read_to_string(file).ok()?;
    text.lines().find_map(|l| {
        let mut w = l.split(':');
        (w.next()? == name).then(|| w.nth(1)?.parse().ok()).flatten()
    })
}
fn ids(user: &str, group: &str) -> Result<(u32, u32), Fault> {
    let no = |n: &str| fault(format!("there is no user or group `{n}`"));
    let u = id_of("/etc/passwd", user).ok_or_else(|| no(user))?;
    Ok((u, id_of("/etc/group", group).ok_or_else(|| no(group))?))
}
/// Opens a folder step by step. Services own some of the folders above, and one that was taken over
/// could put a link there, so that root gives it any folder of the machine. Only links of root count.
fn folder(p: &Path, make: bool) -> Result<OwnedFd, Fault> {
    let at = |e: Errno| fault(format!("{}: {e}", p.display()));
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let start = if p.is_absolute() { "/" } else { "." };
    let mut now = rustix::fs::open(start, flags, Mode::empty()).map_err(at)?;
    for c in p.components() {
        let Component::Normal(c) = c else { continue };
        let mut next = rustix::fs::openat(&now, c, flags | OFlags::NOFOLLOW, Mode::empty());
        if next.as_ref().is_err_and(|e| make && *e == Errno::NOENT) {
            match rustix::fs::mkdirat(&now, c, Mode::from_raw_mode(0o755)) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(e) => return Err(at(e)),
            }
            next = rustix::fs::openat(&now, c, flags | OFlags::NOFOLLOW, Mode::empty());
        }
        now = match next {
            Ok(n) => n,
            Err(e) => {
                let s = rustix::fs::statat(&now, c, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| at(e))?;
                if !FileType::from_raw_mode(s.st_mode).is_symlink() {
                    return Err(at(e));
                }
                if s.st_uid != 0 {
                    return Err(link(p, s.st_uid));
                }
                rustix::fs::openat(&now, c, flags, Mode::empty()).map_err(at)?
            }
        };
    }
    Ok(now)
}
fn link(p: &Path, by: u32) -> Fault {
    fault(format!("{} goes through a link that the user {by} has made", p.display()))
        .fix("no program of kermanich makes links there. Look who did that before you remove it")
}
fn own_open(f: &OwnedFd, p: &Path, user: &str, group: &str, mode: u32) -> Result<bool, Fault> {
    let at = |e: std::io::Error| fault(format!("{}: {e}", p.display()));
    let (u, g) = ids(user, group)?;
    let s = rustix::fs::fstat(f).map_err(|e| at(e.into()))?;
    if FileType::from_raw_mode(s.st_mode).is_file() && s.st_nlink > 1 {
        return Err(fault(format!("{} is also a file somewhere else", p.display())));
    }
    let same =
        s.st_uid == u && s.st_gid == g && Mode::from_raw_mode(s.st_mode) == Mode::from_raw_mode(mode as _);
    if !same {
        fchown(f, Some(u), Some(g)).map_err(at)?;
        rustix::fs::fchmod(f, Mode::from_raw_mode(mode as _)).map_err(|e| at(e.into()))?;
    }
    Ok(!same)
}
fn place(p: &Path) -> Result<(OwnedFd, &OsStr), Fault> {
    let name = p.file_name().ok_or_else(|| fault(format!("{} is no file", p.display())))?;
    Ok((folder(p.parent().unwrap_or(Path::new("/")), false)?, name))
}
/// Returns whether something was different.
pub fn own(p: &Path, user: &str, group: &str, mode: u32) -> Result<bool, Fault> {
    let (parent, name) = place(p)?;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let f = rustix::fs::openat(&parent, name, flags, Mode::empty());
    own_open(&f.map_err(|e| fault(format!("{}: {e}", p.display())))?, p, user, group, mode)
}
pub fn make_folder(p: &Path, user: &str, group: &str, mode: u32) -> Result<bool, Fault> {
    own_open(&folder(p, true)?, p, user, group, mode)
}
/// `None` only when the file really does not exist.
pub fn read_if_there(p: &Path) -> Result<Option<Vec<u8>>, Fault> {
    match fs::read(p) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(fault(format!("cannot read {}: {e}", p.display()))),
    }
}
/// Returns whether the file changed. A reader sees the old content or the new one, never a part.
pub fn write(p: &Path, content: &[u8], user: &str, group: &str, mode: u32) -> Result<bool, Fault> {
    if read_if_there(p)?.is_some_and(|old| old == content) {
        own(p, user, group, mode)?;
        return Ok(false);
    }
    let at = |e: std::io::Error| fault(format!("{}: {e}", p.display()));
    let (parent, name) = place(p)?;
    let tmp = format!(".{}.new", name.to_string_lossy());
    let _ = rustix::fs::unlinkat(&parent, &tmp, AtFlags::empty());
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let f = rustix::fs::openat(&parent, &tmp, flags, Mode::from_raw_mode(0o600)).map_err(|e| at(e.into()))?;
    let mut f = fs::File::from(f);
    f.write_all(content).map_err(at)?;
    let f = OwnedFd::from(f);
    own_open(&f, p, user, group, mode)?;
    rustix::fs::fsync(&f).map_err(|e| at(e.into()))?;
    rustix::fs::renameat(&parent, &tmp, &parent, name).map_err(|e| at(e.into()))?;
    rustix::fs::fsync(&parent).map_err(|e| at(e.into()))?;
    Ok(true)
}
/// Runs a program. Its last lines become the error.
pub fn command(c: &mut Command) -> Result<(), Fault> {
    let name = c.get_program().to_string_lossy().into_owned();
    let o = c.stdin(Stdio::null()).output().map_err(|e| fault(format!("cannot start {name}: {e}")))?;
    if o.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&o.stderr);
    let lines: Vec<&str> = text.lines().collect();
    Err(fault(format!("{name} failed: {}", lines[lines.len().saturating_sub(5)..].join(" | "))))
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The tests do not run as root, so every link counts as one that a service has made.
    #[test]
    fn links_of_others_lead_nowhere() {
        let d = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("kermanich-own-{}", std::process::id()));
        let (real, trap) = (d.join("real"), d.join("courier/nodes"));
        fs::create_dir_all(&real).unwrap();
        fs::create_dir_all(d.join("courier")).unwrap();
        std::os::unix::fs::symlink(&real, &trap).unwrap();
        if !rustix::process::geteuid().is_root() {
            for p in [trap.clone(), trap.join("inside")] {
                assert!(folder(&p, true).unwrap_err().text.contains("link"), "{}", p.display());
            }
            assert!(!real.join("inside").exists());
        }
        folder(&d.join("a/b"), true).unwrap();
        assert!(d.join("a/b").is_dir());
        fs::remove_dir_all(&d).unwrap();
    }
}
