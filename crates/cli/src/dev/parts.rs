//! What a VM is made of: the image of Debian, the disks, and what it is told at its first start.
use super::fault;
use crate::files::at;
use kermanich_proto::Fault;
use sha2::{Digest, Sha512};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    process::{Command, Stdio},
};

/// Date and number of the image. The addresses with a date stay for more than a year.
const BUILD: &str = "20261217-2695";
const SUMS: [(&str, &str, &str); 2] = [
    (
        "aarch64",
        "arm64",
        "01c43b2d68fdf077706b2bb8fff92a47937314d2f862cecfd1d7eab9cba7fe40d58c2bcc80cbe04bb77c2d0876b6448cc5ba23384ea2749af40c1b632c1ef094",
    ),
    (
        "x86_64",
        "amd64",
        "fa99a94c20404b39599616709aecb30b5fdc44097d140d81f1d69073b9d17dbf5ecc7118fbf546c5e9237e5f0a1626cd96ef8a4efbb07757393e8b35d0f6197e",
    ),
];

/// `arm64` or `amd64`, as Debian and our releases call it. A VM has the processor of its laptop.
pub fn cpu() -> &'static str {
    SUMS.iter().find(|s| s.0 == std::env::consts::ARCH).map_or("amd64", |s| s.1)
}
/// The image in this folder, checked. It is downloaded only if it is not there.
pub fn debian(folder: &Path, say: &mut dyn FnMut(String)) -> Result<std::path::PathBuf, Fault> {
    let (_, cpu, sum) = SUMS
        .iter()
        .find(|s| s.0 == std::env::consts::ARCH)
        .ok_or_else(|| fault(format!("there is no VM for the processor {}", std::env::consts::ARCH)))?;
    let name = format!("debian-13-genericcloud-{cpu}-{BUILD}.tar.xz");
    let to = folder.join(&name);
    if to.is_file() && sum_of(&to)? == *sum {
        return Ok(to);
    }
    let url = format!("https://cloud.debian.org/images/cloud/trixie/{BUILD}/{name}");
    say(format!("Downloading Debian 13 (about 220 MB) from {url}"));
    let part = folder.join(format!("{name}.part"));
    // A second try goes on where the first one stopped. If that does not fit together, from the beginning.
    for fresh in [!part.exists(), true] {
        if fresh {
            let _ = fs::remove_file(&part);
        }
        let mut c = Command::new("curl");
        c.args(["-q", "-fL", "--proto", "=https", "--proto-redir", "=https", "--retry", "3"]);
        c.args(["--connect-timeout", "20", "--speed-limit", "1000", "--speed-time", "60"]);
        c.args(["--max-filesize", "1000000000", "--progress-bar", "-C", "-", "-o"]).arg(&part).arg(&url);
        let ok = c.stdin(Stdio::null()).status().map_err(|e| fault(format!("curl: {e}")))?.success();
        if !ok && fresh {
            return Err(fault(format!("cannot download {url}"))
                .fix("only the first start needs the internet. What was downloaded is kept"));
        }
        if ok && sum_of(&part)? == *sum {
            fs::rename(&part, &to).map_err(at(&to))?;
            return Ok(to);
        }
    }
    let _ = fs::remove_file(&part);
    Err(fault(format!("{url} is not the file that this program expects, so it was deleted"))
        .fix("try again. If it stays like this, somebody changes what you download"))
}
fn sum_of(p: &Path) -> Result<String, Fault> {
    let (mut f, mut h, mut b) = (File::open(p).map_err(at(p))?, Sha512::new(), vec![0; 1 << 20]);
    loop {
        match f.read(&mut b).map_err(at(p))? {
            0 => return Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect()),
            n => h.update(&b[..n]),
        }
    }
}

/// Writes only what is not zero, so that a disk takes no more than its content.
fn sparse(from: &mut dyn Read, to: &mut File) -> std::io::Result<u64> {
    let (mut b, mut size) = (vec![0u8; 1 << 16], 0u64);
    loop {
        let mut n = 0;
        while n < b.len() {
            match from.read(&mut b[n..])? {
                0 => break,
                m => n += m,
            }
        }
        if n == 0 {
            to.set_len(size)?;
            return to.sync_all().map(|()| size);
        }
        if b[..n].iter().all(|x| *x == 0) {
            to.seek(SeekFrom::Current(n as i64))?;
        } else {
            to.write_all(&b[..n])?;
        }
        size += n as u64;
    }
}
/// The disk of the system from the image. It appears under its name only when it is complete.
pub fn system(image: &Path, to: &Path, bytes: u64) -> Result<(), Fault> {
    let new = to.with_extension("new");
    let mut out = File::create(&new).map_err(at(&new))?;
    let mut c = Command::new("tar");
    c.arg("-xJOf").arg(image).arg("disk.raw").stdin(Stdio::null()).stdout(Stdio::piped());
    let mut p = c.spawn().map_err(|e| fault(format!("tar: {e}")))?;
    let mut from = p.stdout.take().ok_or_else(|| fault("tar gives nothing"))?;
    let size = sparse(&mut from, &mut out).map_err(at(&new))?;
    if !p.wait().is_ok_and(|s| s.success()) || size < 1 << 30 {
        let _ = fs::remove_file(&new);
        return Err(
            fault("the image of Debian cannot be unpacked").fix("is `xz` installed? apt install xz-utils")
        );
    }
    out.set_len(size.max(bytes)).map_err(at(&new))?;
    fs::rename(&new, to).map_err(at(to))
}
/// An empty disk. Never makes one smaller, because that would cut off data.
pub fn at_least(p: &Path, bytes: u64) -> Result<(), Fault> {
    let f = File::options().create(true).append(true).open(p).map_err(at(p))?;
    if f.metadata().map_err(at(p))?.len() < bytes { f.set_len(bytes).map_err(at(p)) } else { Ok(()) }
}
/// A copy that shares its content with the first one where the file system can do that.
pub fn copy(from: &Path, to: &Path) -> Result<(), Fault> {
    let new = to.with_extension("new");
    let _ = fs::remove_file(&new);
    let ways: [&[&str]; 2] = match cfg!(target_os = "macos") {
        true => [&["-c"], &[]],
        false => [&["--reflink=auto", "--sparse=always"], &[]],
    };
    let one = |w: &[&str]| {
        let mut c = Command::new("cp");
        c.args(w)
            .arg(from)
            .arg(&new)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    if !ways.iter().any(|w| one(w)) {
        let _ = fs::remove_file(&new);
        return Err(fault(format!("cannot copy {}", from.display())).fix("is there room on the disk?"));
    }
    fs::rename(&new, to).map_err(at(to))
}
/// Whoever builds the programs points to a folder with gigabytes of other things in it.
fn belongs(name: &str) -> bool {
    name == kermanich_types::AWS
        || name == kermanich_setup::bundle::MANIFEST
        || name == kermanich_setup::IMAGES
        || name.starts_with("kermanich") && !name.contains('.')
}
/// The programs as one tar, which the VM reads from a disk without a file system.
pub fn parcel(programs: &Path, to: &Path) -> Result<(), Fault> {
    let new = to.with_extension("new");
    let all = fs::read_dir(programs).map_err(at(programs))?;
    let names = all.flatten().filter(|e| e.path().is_file()).filter_map(|e| e.file_name().into_string().ok());
    // With `./`, because the first start takes one of them out by this name.
    let mut names: Vec<String> = names.filter(|n| belongs(n)).map(|n| format!("./{n}")).collect();
    names.sort();
    if !names.iter().any(|n| n == "./kermanich") {
        return Err(fault(format!("{} has no program `kermanich` for Linux", programs.display())));
    }
    let mut c = Command::new("tar");
    // macOS would add a file of its own beside each one.
    c.env("COPYFILE_DISABLE", "1")
        .args(["--format", "ustar", "-cf"])
        .arg(&new)
        .arg("-C")
        .arg(programs)
        .args(&names);
    if !c.stdin(Stdio::null()).status().is_ok_and(|s| s.success()) {
        return Err(fault(format!("cannot pack the programs in {}", programs.display())));
    }
    fs::rename(&new, to).map_err(at(to))
}

/// What the VM is told at its first start.
pub struct Told<'a> {
    pub installation: &'a str,
    /// Opens the door.
    pub word: &'a str,
    /// Public key of whoever approves losses here.
    pub approver: &'a str,
    /// Where systemd listens: `vsock::14650`, or a port.
    pub listen: &'a str,
}
const CONSOLE: &str = "[Journal]\nForwardToConsole=yes\nTTYPath=/dev/hvc0\nMaxLevelConsole=notice\n";
/// Settings for cloud-init. JSON is also YAML.
pub fn user_data(t: &Told) -> String {
    let file = |path: &str, mode: &str, content: &str| serde_json::json!({"path": path, "permissions": mode, "owner": "root:root", "content": content});
    let socket = format!(
        "[Unit]\nDescription=Door of kermanich dev\n[Socket]\nListenStream={}\n[Install]\nWantedBy=sockets.target\n",
        t.listen
    );
    let settings = format!("INSTALLATION={}\n", t.installation);
    let console = if t.listen.starts_with("vsock") { CONSOLE } else { "" };
    let c = serde_json::json!({
        "hostname": "kermanich-dev",
        "ssh_pwauth": false,
        "disable_root": true,
        "users": [],
        "package_update": false,
        "growpart": {"mode": "auto", "devices": ["/"]},
        "write_files": [
            file("/etc/kermanich-dev/word", "0600", t.word),
            file("/etc/kermanich-dev/approver.pub", "0644", t.approver),
            file("/etc/kermanich-dev/settings", "0644", &settings),
            file("/etc/kermanich/node.yaml", "0644", "plainHttpRegistries: [\"127.0.0.1:5000\"]\n"),
            file("/etc/systemd/journald.conf.d/console.conf", "0644", console),
            file("/etc/systemd/system/kermanich-door.socket", "0644", &socket),
            file("/etc/systemd/system/kermanich-door.service", "0644", include_str!("inside/door.service")),
            file("/etc/systemd/system/kermanich-first.service", "0644", include_str!("inside/first.service")),
            file("/etc/systemd/system/kermanich-images.service", "0644", include_str!("inside/images.service")),
            file("/usr/local/lib/kermanich-dev/first.sh", "0755", include_str!("inside/first.sh")),
        ],
        "runcmd": [
            ["tar", "-xf", "/dev/disk/by-id/virtio-parcel", "-C", "/usr/local/lib/kermanich-dev", "--no-same-owner", "./kermanich"],
            ["systemctl", "daemon-reload"],
            // The console of a Mac is `hvc0`, and Debian writes nothing there by itself.
            ["sh", "-c", "[ ! -e /dev/hvc0 ] || systemctl restart systemd-journald"],
            ["systemctl", "enable", "--now", "kermanich-door.socket"],
            ["systemctl", "enable", "--now", "--no-block", "kermanich-first.service"],
        ],
    });
    format!("#cloud-config\n{c:#}\n")
}

/// A small FAT disk with the label `CIDATA`, where cloud-init looks for its settings.
pub fn seed(to: &Path, told: &Told, id: &str) -> Result<(), Fault> {
    let meta = format!("instance-id: {id}\nlocal-hostname: kermanich-dev\n");
    let disk = fat(&[("meta-data", meta.as_bytes()), ("user-data", user_data(told).as_bytes())])
        .ok_or_else(|| fault("the settings for the first start are too large"))?;
    let mut o = File::options();
    // It holds the word.
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.write(true).create(true).truncate(true).open(to).map_err(at(to))?;
    f.write_all(&disk).map_err(at(to))
}
/// FAT12 like a floppy disk of 1.44 MB: 512 bytes in a sector and in a cluster, 9 sectors for each of 2 tables,
/// 224 places in the only folder.
fn fat(files: &[(&str, &[u8])]) -> Option<Vec<u8>> {
    const S: usize = 512;
    let mut d = vec![0u8; 2880 * S];
    let boot: [&[u8]; 14] = [
        &[0xEB, 0x3C, 0x90],
        b"KERMANIC",
        &[0, 2, 1, 1, 0, 2, 224, 0],
        &2880u16.to_le_bytes(),
        &[0xF0, 9, 0, 18, 0, 2, 0],
        &[0; 4],
        &[0; 4],
        &[0, 0, 0x29],
        &[0x4B, 0x45, 0x52, 0x4D],
        b"CIDATA     ",
        b"FAT12   ",
        &[],
        &[],
        &[],
    ];
    let boot = boot.concat();
    d[..boot.len()].copy_from_slice(&boot);
    (d[510], d[511]) = (0x55, 0xAA);
    let (tables, folder, data) = ([S, 10 * S], 19 * S, 33 * S);
    let mut table = vec![0u8; 9 * S];
    let mut link = |n: usize, to: usize| {
        let i = n * 3 / 2;
        if n.is_multiple_of(2) {
            table[i] = to as u8;
            table[i + 1] = table[i + 1] & 0xF0 | (to >> 8) as u8;
        } else {
            table[i] = table[i] & 0x0F | (to << 4) as u8;
            table[i + 1] = (to >> 4) as u8;
        }
    };
    link(0, 0xFF0);
    link(1, 0xFFF);
    let mut entry = folder;
    let mut put = |d: &mut Vec<u8>, e: &[u8; 32]| {
        d[entry..entry + 32].copy_from_slice(e);
        entry += 32;
    };
    let mut label = [0u8; 32];
    label[..11].copy_from_slice(b"CIDATA     ");
    label[11] = 8;
    put(&mut d, &label);
    let mut next = 2;
    for (i, (name, content)) in files.iter().enumerate() {
        let short = format!("FILE{i}      ");
        let short = &short.as_bytes()[..11];
        // The real name stands before the short one, in UTF-16, 13 letters in a place.
        let sum = short.iter().fold(0u8, |s, c| s.rotate_right(1).wrapping_add(*c));
        let mut letters: Vec<u16> = name.encode_utf16().chain([0]).collect();
        if letters.len() > 13 {
            return None;
        }
        letters.resize(13, 0xFFFF);
        let mut long = [0u8; 32];
        (long[0], long[11], long[13]) = (0x41, 0x0F, sum);
        let places = (1..11).step_by(2).chain((14..26).step_by(2)).chain((28..32).step_by(2));
        for (at, l) in places.zip(&letters) {
            long[at..at + 2].copy_from_slice(&l.to_le_bytes());
        }
        put(&mut d, &long);
        let clusters = content.len().div_ceil(S);
        if next + clusters > 2847 || content.is_empty() {
            return None;
        }
        let mut e = [0u8; 32];
        e[..11].copy_from_slice(short);
        e[26..28].copy_from_slice(&(next as u16).to_le_bytes());
        e[28..32].copy_from_slice(&(content.len() as u32).to_le_bytes());
        put(&mut d, &e);
        for c in 0..clusters {
            link(next + c, if c + 1 == clusters { 0xFFF } else { next + c + 1 });
        }
        let from = data + (next - 2) * S;
        d[from..from + content.len()].copy_from_slice(content);
        next += clusters;
    }
    for t in tables {
        d[t..t + table.len()].copy_from_slice(&table);
    }
    Some(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told() -> Told<'static> {
        Told { installation: "laptop", word: "w", approver: "ssh-ed25519 AAAA a", listen: "14650" }
    }
    #[test]
    fn settings_are_what_cloud_init_reads() {
        let t = user_data(&told());
        let j: serde_json::Value = serde_json::from_str(t.strip_prefix("#cloud-config\n").unwrap()).unwrap();
        let files = j["write_files"].as_array().unwrap();
        let of = |p: &str| files.iter().find(|f| f["path"] == p).unwrap();
        assert_eq!(of("/etc/kermanich-dev/word")["permissions"], "0600");
        assert!(
            of("/etc/systemd/system/kermanich-door.socket")["content"]
                .as_str()
                .unwrap()
                .contains("ListenStream=14650\n")
        );
        assert!(
            of("/etc/kermanich-dev/settings")["content"].as_str().unwrap().contains("INSTALLATION=laptop\n")
        );
    }
    /// `cargo` leaves much more beside the programs, and none of it goes into the VM.
    #[test]
    fn only_programs_are_packed() {
        let d = std::env::temp_dir().join(format!("kerm-parcel-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("p/deps")).unwrap();
        let no = parcel(&d.join("p"), &d.join("parcel.raw")).unwrap_err();
        assert!(no.text.contains("no program `kermanich`"), "{no:?}");
        for f in [
            "kermanich",
            "kermanich-node",
            "aws.types",
            "images.tar",
            "manifest.json",
            "kermanich.d",
            "libx.rlib",
            "deps/big",
        ] {
            fs::write(d.join("p").join(f), "x").unwrap();
        }
        parcel(&d.join("p"), &d.join("parcel.raw")).unwrap();
        let mut tar = tar::Archive::new(File::open(d.join("parcel.raw")).unwrap());
        let names: Vec<_> =
            tar.entries().unwrap().map(|e| e.unwrap().path().unwrap().display().to_string()).collect();
        assert_eq!(
            names,
            ["./aws.types", "./images.tar", "./kermanich", "./kermanich-node", "./manifest.json"]
        );
        let _ = fs::remove_dir_all(d);
    }
    /// The system's own program for FAT finds no mistake, and the files are in it.
    #[test]
    fn the_seed_is_a_real_file_system() {
        let p = std::env::temp_dir().join(format!("kerm-seed-{}", std::process::id()));
        seed(&p, &told(), "one").unwrap();
        for (program, args) in [("/sbin/fsck_msdos", ["-n"]), ("fsck.vfat", ["-n"])] {
            match Command::new(program).args(args).arg(&p).output() {
                Ok(o) => {
                    let said = String::from_utf8_lossy(&o.stdout).into_owned();
                    assert!(o.status.success(), "{program}: {said}{}", String::from_utf8_lossy(&o.stderr));
                    eprintln!("{program}: {said}");
                }
                Err(_) => eprintln!("NOT CHECKED: {program} is not here"),
            }
        }
        fs::remove_file(&p).unwrap();
        assert!(fat(&[("a-name-that-is-long", b"x")]).is_none());
        assert!(fat(&[("a", &[1; 2_000_000])]).is_none());
    }
    #[test]
    fn a_disk_takes_only_its_content() {
        use std::os::unix::fs::MetadataExt;
        let p = std::env::temp_dir().join(format!("kerm-sparse-{}", std::process::id()));
        let mut content = vec![0u8; 80 << 20];
        // APFS makes no holes below 16 MiB.
        content[50 << 20] = 7;
        sparse(&mut &content[..], &mut File::create(&p).unwrap()).unwrap();
        assert!(fs::read(&p).unwrap() == content);
        let m = fs::metadata(&p).unwrap();
        assert!(m.len() == 80 << 20 && m.blocks() * 512 < 20 << 20, "{} blocks", m.blocks());
        at_least(&p, 1).unwrap();
        assert_eq!(fs::metadata(&p).unwrap().len(), 80 << 20);
        let q = p.with_extension("copy");
        copy(&p, &q).unwrap();
        assert!(fs::read(&q).unwrap() == content);
        fs::remove_file(p).unwrap();
        fs::remove_file(q).unwrap();
    }
}
