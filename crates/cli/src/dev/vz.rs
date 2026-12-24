//! The VM on macOS: Apple's Virtualization framework, called from our own process.
//!
//! The framework wants every call on one queue. So each function here goes there first, and what it finishes later
//! comes back over a channel.
use super::{Settings, door, fault};
use crate::files::at;
use block2::{DynBlock, RcBlock};
use dispatch2::{DispatchQueue, DispatchRetained};
use kermanich_proto::Fault;
use objc2::{
    AnyThread,
    rc::Retained,
    runtime::{AnyClass, NSObjectProtocol},
    sel,
};
use objc2_foundation::{NSArray, NSData, NSError, NSString, NSURL};
use objc2_virtualization::*;
use sha2::{Digest, Sha512};
use std::{
    fs, io,
    os::fd::{BorrowedFd, OwnedFd},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
};
use tokio::{net::UnixStream, sync::oneshot};

/// Name of the copy with the signature.
pub const COPY: &str = "kermanich-vm";
const ENTITLEMENTS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>com.apple.security.virtualization</key><true/></dict></plist>
"#;

/// What is missing on this Mac.
pub fn missing() -> Option<Fault> {
    // Looked up by name, because an older macOS does not have the class at all.
    if AnyClass::get(c"VZEFIBootLoader").is_none() {
        return Some(fault("`kermanich dev` needs macOS 13 or later").fix("a server: kermanich setup"));
    }
    // SAFETY: asks for one constant of the class, from any thread.
    if !unsafe { VZVirtualMachine::isSupported() } {
        return Some(
            fault("this Mac cannot run a VM")
                .fix("inside another VM this is so. Use a Mac itself, or a server"),
        );
    }
    None
}

/// macOS lets only programs with a certain signature make VMs. So a copy of this one gets it, in the folder of the
/// VM. The program that somebody installed stays as it is.
pub fn signed(own: &Path, folder: &Path) -> Result<PathBuf, Fault> {
    let (to, new, list) =
        (folder.join(COPY), folder.join("kermanich-vm.new"), folder.join("entitlements.plist"));
    // A new file each time: macOS remembers the signature of a file that it has seen.
    match fs::remove_file(&new) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(at(&new)(e)),
        _ => {}
    }
    fs::copy(own, &new).map_err(at(&new))?;
    fs::write(&list, ENTITLEMENTS).map_err(at(&list))?;
    let mut c = Command::new("/usr/bin/codesign");
    c.args(["--force", "--sign", "-", "--identifier", COPY, "--entitlements"]).arg(&list).arg(&new);
    let o = c.stdin(Stdio::null()).output().map_err(|e| fault(format!("codesign: {e}")))?;
    if !o.status.success() {
        let why = String::from_utf8_lossy(&o.stderr).trim().to_owned();
        return Err(fault(format!("macOS did not sign the program for the VM: {why}")));
    }
    fs::rename(&new, &to).map_err(at(&to))?;
    Ok(to)
}

fn text(e: &NSError) -> String {
    let (what, more) = (e.localizedDescription().to_string(), e.localizedFailureReason());
    // The reason is often a part of it already.
    match more.map(|m| m.to_string()).filter(|m| !what.contains(m.as_str())) {
        Some(m) => format!("{what} {m}"),
        None => what,
    }
}
fn no(what: &str) -> impl Fn(Retained<NSError>) -> Fault {
    move |e| fault(format!("macOS refuses {what}: {}", text(&e)))
}
fn url(p: &Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&p.display().to_string()))
}
/// An address for the network card that stays, and that differs between two VMs on one Mac.
fn card(word: &str) -> String {
    let h = Sha512::digest(format!("card {word}"));
    // The first byte says: made up here, and for one card.
    format!("0a:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", h[0], h[1], h[2], h[3], h[4])
}

/// The same description each time: a state from the disk only fits the machine that it came from.
fn describe(
    folder: &Path,
    s: &Settings,
    fresh: bool,
) -> Result<Retained<VZVirtualMachineConfiguration>, Fault> {
    let word = fs::read_to_string(folder.join("word")).map_err(at(&folder.join("word")))?;
    // SAFETY: plain objects that nobody else has yet. Each setter gets the type that it declares and keeps a
    // reference of its own, and every class is there since macOS 13, which `missing` has looked at.
    unsafe {
        let c = VZVirtualMachineConfiguration::new();
        let cpus = (s.cpus as usize).clamp(
            VZVirtualMachineConfiguration::minimumAllowedCPUCount(),
            VZVirtualMachineConfiguration::maximumAllowedCPUCount(),
        );
        c.setCPUCount(cpus);
        c.setMemorySize(s.memory >> 20 << 20);

        let platform = VZGenericPlatformConfiguration::new();
        let p = folder.join("machine.id");
        let old = fs::read(&p).ok().and_then(|b| {
            VZGenericMachineIdentifier::initWithDataRepresentation(
                VZGenericMachineIdentifier::alloc(),
                &NSData::with_bytes(&b),
            )
        });
        let id = match old {
            Some(id) => id,
            None => {
                let id = VZGenericMachineIdentifier::new();
                fs::write(&p, id.dataRepresentation().to_vec()).map_err(at(&p))?;
                id
            }
        };
        platform.setMachineIdentifier(&id);
        c.setPlatform(&platform);

        // Made anew at each start, so it cannot be broken by a loss of power. Debian also starts without it.
        let vars = folder.join("efi.vars");
        let store = if fresh {
            VZEFIVariableStore::initCreatingVariableStoreAtURL_options_error(
                VZEFIVariableStore::alloc(),
                &url(&vars),
                VZEFIVariableStoreInitializationOptions::AllowOverwrite,
            )
            .map_err(no("the memory of the firmware"))?
        } else {
            VZEFIVariableStore::initWithURL(VZEFIVariableStore::alloc(), &url(&vars))
        };
        let loader = VZEFIBootLoader::new();
        loader.setVariableStore(Some(&store));
        c.setBootLoader(Some(&loader));

        let mut disks: Vec<Retained<VZStorageDeviceConfiguration>> = vec![];
        for (name, fixed) in [("system", false), ("cache", false), ("parcel", true), ("seed", true)] {
            let p = folder.join(format!("{name}.raw"));
            // `Cached`: Lima saw broken file systems on ARM with the automatic choice
            // (lima-vm/lima@42be58e6cdec, pkg/driver/vz/vm_darwin.go).
            let file = VZDiskImageStorageDeviceAttachment::initWithURL_readOnly_cachingMode_synchronizationMode_error(
                VZDiskImageStorageDeviceAttachment::alloc(),
                &url(&p),
                fixed,
                VZDiskImageCachingMode::Cached,
                VZDiskImageSynchronizationMode::Fsync,
            )
            .map_err(no(&p.display().to_string()))?;
            let d = VZVirtioBlockDeviceConfiguration::initWithAttachment(
                VZVirtioBlockDeviceConfiguration::alloc(),
                &file,
            );
            d.setBlockDeviceIdentifier(&NSString::from_str(name));
            disks.push(Retained::into_super(d));
        }
        c.setStorageDevices(&NSArray::from_retained_slice(&disks));

        let net = VZVirtioNetworkDeviceConfiguration::new();
        net.setAttachment(Some(&VZNATNetworkDeviceAttachment::new()));
        let mac =
            VZMACAddress::initWithString(VZMACAddress::alloc(), &NSString::from_str(&card(word.trim())));
        let mac = mac.ok_or_else(|| fault("no address for the network card"))?;
        net.setMACAddress(&mac);
        c.setNetworkDevices(&NSArray::from_retained_slice(&[Retained::into_super(net)]));

        let console = VZVirtioConsoleDeviceSerialPortConfiguration::new();
        let log = VZFileSerialPortAttachment::initWithURL_append_error(
            VZFileSerialPortAttachment::alloc(),
            &url(&folder.join("console.log")),
            !fresh,
        )
        .map_err(no("the log of the console"))?;
        console.setAttachment(Some(&log));
        c.setSerialPorts(&NSArray::from_retained_slice(&[Retained::into_super(console)]));

        c.setSocketDevices(&NSArray::from_retained_slice(&[Retained::into_super(
            VZVirtioSocketDeviceConfiguration::new(),
        )]));
        c.setEntropyDevices(&NSArray::from_retained_slice(&[Retained::into_super(
            VZVirtioEntropyDeviceConfiguration::new(),
        )]));
        c.setMemoryBalloonDevices(&NSArray::from_retained_slice(&[Retained::into_super(
            VZVirtioTraditionalMemoryBalloonDeviceConfiguration::new(),
        )]));
        c.validateWithError().map_err(no("this VM"))?;
        Ok(c)
    }
}
/// Why its state cannot go to the disk. `None`: it can.
fn cannot_sleep(c: &VZVirtualMachineConfiguration) -> Option<String> {
    if !c.respondsToSelector(sel!(validateSaveRestoreSupportWithError:)) {
        return Some("only macOS 14 and later can put a VM on the disk".into());
    }
    // SAFETY: only reads the description, and the method exists.
    unsafe { c.validateSaveRestoreSupportWithError() }.err().map(|e| format!("macOS says: {}", text(&e)))
}
/// Everything up to the start, without the start. Says why the VM could not sleep.
pub fn check(folder: &Path, s: &Settings) -> Result<Option<String>, Fault> {
    if let Some(f) = missing() {
        return Err(f);
    }
    describe(folder, s, true).map(|c| cannot_sleep(&c))
}

struct Machine {
    vm: Retained<VZVirtualMachine>,
    queue: DispatchRetained<DispatchQueue>,
}
// SAFETY: the framework allows its use on the queue that it was made with. `on` is the only place that touches
// `vm`, and goes there. References are counted in a way that any thread may do.
unsafe impl Send for Machine {}
unsafe impl Sync for Machine {}

impl Machine {
    fn new(c: &VZVirtualMachineConfiguration) -> Machine {
        let queue = DispatchQueue::new("kermanich.dev", None);
        // SAFETY: a checked description, and a queue that does one thing after another.
        let vm =
            unsafe { VZVirtualMachine::initWithConfiguration_queue(VZVirtualMachine::alloc(), c, &queue) };
        Machine { vm, queue }
    }
    fn on<T: Send>(&self, work: impl FnOnce(&VZVirtualMachine) -> T + Send) -> io::Result<T> {
        let mut out = None;
        // The whole of it and not the field, because only the whole may go to another thread.
        let all = self;
        self.queue.exec_sync(|| {
            let all: &Machine = all;
            out = Some(work(&all.vm));
        });
        out.ok_or_else(|| io::Error::other("the queue of the VM is gone"))
    }
    /// Starts something that says later how it ended.
    async fn finish(
        &self,
        work: impl FnOnce(&VZVirtualMachine, &DynBlock<dyn Fn(*mut NSError)>) + Send,
    ) -> io::Result<()> {
        let (to, from) = oneshot::channel();
        self.on(|vm| {
            let to = Mutex::new(Some(to));
            let end = RcBlock::new(move |e: *mut NSError| {
                // SAFETY: null, or an error that lives at least as long as this call.
                let end = unsafe { e.as_ref() }.map_or(Ok(()), |e| Err(io::Error::other(text(e))));
                if let Some(to) = to.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = to.send(end);
                }
            });
            work(vm, &end);
        })?;
        from.await.unwrap_or_else(|_| Err(io::Error::other("the VM did not say how it ended")))
    }
    async fn dial(&self) -> io::Result<OwnedFd> {
        let (to, from) = oneshot::channel();
        self.on(|vm| {
            // SAFETY: on the queue of the VM.
            let device = unsafe { vm.socketDevices() }.firstObject();
            let Some(d) = device.and_then(|d| d.downcast::<VZVirtioSocketDevice>().ok()) else { return };
            let to = Mutex::new(Some(to));
            let end = RcBlock::new(move |c: *mut VZVirtioSocketConnection, e: *mut NSError| {
                // SAFETY: one of the two is there, and lives at least as long as this call. The framework closes
                // its descriptor with the connection, so we take a second one while it is open.
                let end = match unsafe { (c.as_ref(), e.as_ref()) } {
                    (Some(c), _) => {
                        unsafe { BorrowedFd::borrow_raw(c.fileDescriptor()) }.try_clone_to_owned()
                    }
                    (None, Some(e)) => Err(io::Error::other(text(e))),
                    (None, None) => Err(io::ErrorKind::NotConnected.into()),
                };
                if let Some(to) = to.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = to.send(end);
                }
            });
            // SAFETY: on the queue of the VM. The framework keeps the block until it has called it.
            unsafe { d.connectToPort_completionHandler(door::PORT, &end) };
        })?;
        from.await.unwrap_or_else(|_| Err(io::ErrorKind::NotConnected.into()))
    }
    async fn pause(&self) -> io::Result<()> {
        // SAFETY: here and below: `work` runs on the queue of the VM, and the framework keeps the block.
        self.finish(|vm, end| unsafe { vm.pauseWithCompletionHandler(end) }).await
    }
    async fn resume(&self) -> io::Result<()> {
        self.finish(|vm, end| unsafe { vm.resumeWithCompletionHandler(end) }).await
    }
    async fn stop(&self) -> io::Result<()> {
        self.finish(|vm, end| unsafe { vm.stopWithCompletionHandler(end) }).await
    }
}

pub struct Vm {
    /// None while it sleeps.
    machine: Option<Machine>,
    folder: PathBuf,
    settings: Settings,
    /// Why it cannot sleep.
    pub sleepless: Option<String>,
}
impl Vm {
    pub async fn start(folder: &Path, s: &Settings) -> Result<Vm, Fault> {
        if let Some(f) = missing() {
            return Err(f);
        }
        let mut vm = Vm { machine: None, folder: folder.into(), settings: s.clone(), sleepless: None };
        // From a process that is gone. The disks may have changed since then, so it must never be used.
        super::remove_file(&vm.state())?;
        vm.cold().await?;
        Ok(vm)
    }
    fn state(&self) -> PathBuf {
        self.folder.join("asleep.state")
    }
    async fn cold(&mut self) -> Result<(), Fault> {
        let m = {
            let c = describe(&self.folder, &self.settings, true)?;
            self.sleepless = cannot_sleep(&c);
            Machine::new(&c)
        };
        // SAFETY: on the queue of the VM, and the framework keeps the block.
        let end = m.finish(|vm, end| unsafe { vm.startWithCompletionHandler(end) }).await;
        end.map_err(|e| fault(format!("the VM did not start: {e}")))?;
        self.machine = Some(m);
        Ok(())
    }
    pub fn asleep(&self) -> bool {
        self.machine.is_none()
    }
    pub fn ended(&self) -> bool {
        let Some(m) = &self.machine else { return false };
        // SAFETY: on the queue of the VM.
        let state = m.on(|vm| unsafe { vm.state() });
        state.is_ok_and(|s| s == VZVirtualMachineState::Stopped || s == VZVirtualMachineState::Error)
    }
    fn awake(&self) -> io::Result<&Machine> {
        self.machine.as_ref().ok_or_else(|| io::Error::other("the VM is asleep"))
    }
    /// To the door in the VM.
    pub async fn dial(&self) -> io::Result<UnixStream> {
        door::stream(self.awake()?.dial().await?)
    }
    pub async fn pause(&self) -> io::Result<()> {
        self.awake()?.pause().await
    }
    pub async fn resume(&self) -> io::Result<()> {
        self.awake()?.resume().await
    }
    /// Puts everything in its memory on the disk, and gives the memory back.
    pub async fn sleep(&mut self) -> io::Result<()> {
        let (to, m) = (self.state(), self.awake()?);
        m.pause().await?;
        // SAFETY: `sleepless` has said that the method exists. The rest as above.
        let saved =
            m.finish(|vm, end| unsafe { vm.saveMachineStateToURL_completionHandler(&url(&to), end) }).await;
        if let Err(e) = saved {
            let _ = fs::remove_file(&to);
            m.resume().await?;
            return Err(e);
        }
        // It may contain what programs had in their memory.
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o600);
        let _ = fs::set_permissions(&to, mode);
        if let Err(e) = m.stop().await {
            // It goes on, and then the saved state is worth nothing.
            fs::remove_file(&to)?;
            m.resume().await?;
            return Err(e);
        }
        self.machine = None;
        Ok(())
    }
    /// `false`: its state could not be used, and it started like after a loss of power.
    pub async fn wake(&mut self) -> Result<bool, Fault> {
        if self.machine.is_some() {
            return Ok(true);
        }
        let from = self.state();
        let back = async {
            let m = {
                let c = describe(&self.folder, &self.settings, false);
                let c = c.map_err(|f| io::Error::other(f.text))?;
                Machine::new(&c)
            };
            // SAFETY: as in `sleep`.
            m.finish(|vm, end| unsafe { vm.restoreMachineStateFromURL_completionHandler(&url(&from), end) })
                .await?;
            // Gone before the first write to a disk: with it, the state does not fit them any more.
            fs::remove_file(&from)?;
            if let Err(e) = m.resume().await {
                // Two of them must never have the same disks.
                let _ = m.stop().await;
                return Err(e);
            }
            Ok::<_, io::Error>(m)
        };
        match back.await {
            Ok(m) => {
                self.machine = Some(m);
                Ok(true)
            }
            Err(e) => {
                eprintln!("{} its state cannot be used: {e}", jiff::Timestamp::now());
                super::remove_file(&from)?;
                self.cold().await?;
                Ok(false)
            }
        }
    }
    /// Like pulling the plug.
    pub async fn kill(&mut self) {
        if let Some(m) = &self.machine {
            let _ = m.stop().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_address_of_the_card_stays_and_differs() {
        let (a, b) = (card("one"), card("two"));
        assert_eq!(a, card("one"));
        assert_ne!(a, b);
        // For one card, and not one of a maker.
        assert_eq!(u8::from_str_radix(&a[..2], 16).unwrap() & 3, 2);
        assert_eq!(a.split(':').count(), 6);
    }
}
