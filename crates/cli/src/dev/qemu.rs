//! The VM on Linux: QEMU from the distribution, with KVM.
use super::{Settings, door, fault, parts};
use crate::files::at;
use kermanich_proto::Fault;
use std::{
    fs::File,
    io,
    net::{Ipv4Addr, TcpListener},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpStream, UnixStream},
    process::{Child, Command},
};

const EFI: &str = "/usr/share/qemu-efi-aarch64/QEMU_EFI.fd";

fn program() -> &'static str {
    if parts::cpu() == "arm64" { "qemu-system-aarch64" } else { "qemu-system-x86_64" }
}
/// What is missing on this laptop, all of it at once.
pub fn missing() -> Option<Fault> {
    let has = |p: &str| {
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&path).any(|d| d.join(p).is_file())
    };
    let arm = parts::cpu() == "arm64";
    let mut wants = vec![];
    for (there, debian) in [
        (has(program()), if arm { "qemu-system-arm" } else { "qemu-system-x86" }),
        (!arm || Path::new(EFI).exists(), "qemu-efi-aarch64"),
        (has("curl"), "curl"),
        (has("xz"), "xz-utils"),
    ] {
        if !there {
            wants.push(debian);
        }
    }
    if !wants.is_empty() {
        let fix = format!("sudo apt install {} (names of Debian and Ubuntu)", wants.join(" "));
        return Some(fault("programs for a VM are missing").fix(fix));
    }
    match File::options().read(true).write(true).open("/dev/kvm") {
        Ok(_) => None,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            Some(fault("this computer has no /dev/kvm").fix(
                "switch on virtualization in its firmware (VT-x, AMD-V). In a VM: allow VMs inside of it",
            ))
        }
        Err(_) => Some(
            fault("you may not use /dev/kvm")
                .fix("sudo usermod -aG kvm $USER, and then sign out and in again"),
        ),
    }
}
/// Everything after the name of the program.
fn arguments(folder: &Path, s: &Settings, port: u16, arm: bool) -> Vec<String> {
    let file = |n: &str| folder.join(n).display().to_string().replace(',', ",,");
    let mut a: Vec<String> = [
        "-nodefaults",
        "-display",
        "none",
        "-accel",
        "kvm",
        "-cpu",
        "host",
        // A mistake in QEMU then leads to less.
        "-sandbox",
        "on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny",
        // It gives memory back to the laptop that nobody in the VM uses.
        "-device",
        "virtio-balloon-pci,free-page-reporting=on",
        "-device",
        "virtio-rng-pci",
        "-machine",
        if arm { "virt" } else { "q35" },
    ]
    .map(str::to_owned)
    .into();
    // A system that dies early would start again and again, and nobody would hear of it. See `came_up`.
    a.push("-no-reboot".into());
    match arm {
        true => a.extend(["-bios".into(), EFI.into()]),
        // Nobody looks at it. But without a graphics card the kernel of Debian's cloud image dies before its first
        // line when SeaBIOS starts it.
        false => a.extend(["-device".into(), "VGA".into()]),
    }
    a.extend(["-smp".into(), s.cpus.to_string(), "-m".into(), format!("{}M", s.memory >> 20)]);
    a.extend(["-serial".into(), format!("file:{}", file("console.log"))]);
    a.extend(["-qmp".into(), format!("unix:{},server=on,wait=off", file("run/qmp.sock"))]);
    for (n, (disk, more)) in [
        ("system", ",discard=unmap"),
        ("cache", ",discard=unmap"),
        ("parcel", ",readonly=on"),
        ("seed", ",readonly=on"),
    ]
    .into_iter()
    .enumerate()
    {
        let f = file(&format!("{disk}.raw"));
        a.extend(["-drive".into(), format!("if=none,id={disk},format=raw,file={f}{more}")]);
        a.extend(["-device".into(), format!("virtio-blk-pci,drive={disk},serial={disk},bootindex={n}")]);
    }
    a.extend(["-netdev".into(), format!("user,id=n,hostfwd=tcp:127.0.0.1:{port}-:{}", door::PORT)]);
    a.extend(["-device".into(), "virtio-net-pci,netdev=n".into()]);
    a
}

pub struct Vm {
    child: Child,
    port: u16,
    qmp: PathBuf,
}
impl Vm {
    pub async fn start(folder: &Path, s: &Settings) -> Result<Vm, Fault> {
        let qmp = folder.join("run/qmp.sock");
        let _ = std::fs::remove_file(&qmp);
        // Free now, and maybe taken a moment later: then QEMU says so and ends.
        let free = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).and_then(|l| l.local_addr());
        let port = free.map_err(|e| fault(format!("no free port: {e}")))?.port();
        let log = folder.join("machine.log");
        let log = File::options().append(true).create(true).open(&log).map_err(at(&log))?;
        let mut c = Command::new(program());
        c.args(arguments(folder, s, port, parts::cpu() == "arm64"));
        c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(log).kill_on_drop(true);
        let child = c.spawn().map_err(|e| fault(format!("{}: {e}", program())))?;
        let mut vm = Vm { child, port, qmp };
        for _ in 0..100 {
            if vm.ended() {
                return Err(fault("QEMU did not start").fix(format!("see {}/machine.log", folder.display())));
            }
            if vm.qmp.exists() {
                return Ok(vm);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Err(fault("QEMU does not answer").fix(format!("see {}/machine.log", folder.display())))
    }
    pub fn ended(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }
    /// To the door in the VM.
    pub async fn dial(&self) -> io::Result<UnixStream> {
        door::stream(TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).await?.into_std()?)
    }
    /// A command of QMP, and its arguments in JSON.
    async fn command(&self, what: &str, with: &str) -> io::Result<()> {
        let work = async {
            let mut s = BufReader::new(UnixStream::connect(&self.qmp).await?);
            let mut l = String::new();
            s.read_line(&mut l).await?;
            for (c, with) in [("qmp_capabilities", "{}"), (what, with)] {
                s.write_all(format!("{{\"execute\":\"{c}\",\"arguments\":{with}}}\n").as_bytes()).await?;
                loop {
                    l.clear();
                    if s.read_line(&mut l).await? == 0 {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                    let j: serde_json::Value = serde_json::from_str(&l)?;
                    if j.get("error").is_some() {
                        return Err(io::Error::other(l.trim().to_owned()));
                    }
                    // Between them come events.
                    if j.get("return").is_some() {
                        break;
                    }
                }
            }
            Ok(())
        };
        tokio::time::timeout(Duration::from_secs(5), work).await.map_err(|_| io::ErrorKind::TimedOut)?
    }
    pub async fn pause(&self) -> io::Result<()> {
        self.command("stop", "{}").await
    }
    /// Something in it has answered. From now on it may start anew when it wants to.
    pub async fn came_up(&self) -> io::Result<()> {
        self.command("set-action", "{\"reboot\":\"reset\"}").await
    }
    pub async fn resume(&self) -> io::Result<()> {
        self.command("cont", "{}").await
    }
    /// Like pulling the plug. Only if the system in the VM does not stop by itself.
    pub async fn kill(&mut self) {
        let _ = self.child.kill().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_comma_in_a_path_is_no_option() {
        let s = Settings { cpus: 4, memory: 4 << 30, ..Default::default() };
        let a = arguments(Path::new("/home/kim/a,format=qcow2"), &s, 4000, false);
        assert!(a.contains(&"4096M".to_owned()), "{a:?}");
        assert!(a.contains(&"user,id=n,hostfwd=tcp:127.0.0.1:4000-:14650".to_owned()), "{a:?}");
        let paths: Vec<_> = a.iter().filter(|x| x.contains("/home/kim")).collect();
        assert!(paths.len() == 6 && paths.iter().all(|x| x.contains("a,,format=qcow2/")), "{a:?}");
        for d in ["parcel", "seed"] {
            assert!(a.iter().any(|x| x.ends_with(&format!("/{d}.raw,readonly=on"))), "{a:?}");
        }
        let arm = arguments(Path::new("/x"), &s, 1, true);
        assert!(arm.contains(&EFI.to_owned()) && !arm.contains(&"VGA".to_owned()));
        assert!([&a, &arm].iter().all(|a| a.contains(&"-no-reboot".to_owned())));
        assert!(a.contains(&"VGA".to_owned()), "the kernel dies without it: {a:?}");
    }
    #[tokio::test]
    async fn it_talks_to_qemu_as_qemu_expects() {
        let d = std::env::temp_dir().join(format!("kq-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let l = tokio::net::UnixListener::bind(d.join("q")).unwrap();
        let far = tokio::spawn(async move {
            let mut s = BufReader::new(l.accept().await.unwrap().0);
            s.write_all(b"{\"QMP\":{}}\n").await.unwrap();
            let mut all = vec![];
            for _ in 0..2 {
                let mut l = String::new();
                s.read_line(&mut l).await.unwrap();
                all.push(l);
                s.write_all(b"{\"event\":\"STOP\"}\n{\"return\":{}}\n").await.unwrap();
            }
            all
        });
        let child = Command::new("sleep").arg("5").kill_on_drop(true).spawn().unwrap();
        let mut vm = Vm { child, port: 1, qmp: d.join("q") };
        vm.pause().await.unwrap();
        let said: Vec<serde_json::Value> =
            far.await.unwrap().iter().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(said[0]["execute"], "qmp_capabilities");
        assert_eq!(said[1], serde_json::json!({"execute": "stop", "arguments": {}}));
        assert!(!vm.ended());
        vm.kill().await;
        assert!(vm.ended());
        std::fs::remove_dir_all(d).unwrap();
    }
}
