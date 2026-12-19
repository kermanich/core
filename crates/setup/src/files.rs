//! Files with an owner, replaced in one step and only when they differ.
use crate::fault;
use kermanich_proto::Fault;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, chown};
use std::path::Path;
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
pub fn own_mode(p: &Path, mode: u32) -> Result<(), Fault> {
    fs::set_permissions(p, fs::Permissions::from_mode(mode))
        .map_err(|e| fault(format!("{}: {e}", p.display())))
}
/// Returns whether something was different.
pub fn own(p: &Path, user: &str, group: &str, mode: u32) -> Result<bool, Fault> {
    let at = |e: std::io::Error| fault(format!("{}: {e}", p.display()));
    let (u, g) = ids(user, group)?;
    let m = fs::metadata(p).map_err(at)?;
    let same = m.uid() == u && m.gid() == g && m.mode() & 0o7777 == mode;
    if !same {
        chown(p, Some(u), Some(g)).map_err(at)?;
        own_mode(p, mode)?;
    }
    Ok(!same)
}
pub fn make_folder(p: &Path, user: &str, group: &str, mode: u32) -> Result<bool, Fault> {
    fs::create_dir_all(p).map_err(|e| fault(format!("{}: {e}", p.display())))?;
    own(p, user, group, mode)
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
    let folder = p.parent().unwrap_or(Path::new("/"));
    let name = p.file_name().unwrap_or_default().to_string_lossy();
    let tmp = folder.join(format!(".{name}.new"));
    let _ = fs::remove_file(&tmp);
    let (u, g) = ids(user, group)?;
    let mut f = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp).map_err(at)?;
    f.write_all(content).map_err(at)?;
    chown(&tmp, Some(u), Some(g)).map_err(at)?;
    own_mode(&tmp, mode)?;
    f.sync_all().map_err(at)?;
    fs::rename(&tmp, p).map_err(at)?;
    fs::File::open(folder).and_then(|f| f.sync_all()).map_err(at)?;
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
