# Spec 11: `kermanich dev`, an installation in a small VM

**Goal:** somebody with a laptop types one command and has a real installation: the same programs, the same files, the same words as in production. It is one VM, because that is the decision of the owner, and because everything below (nftables, WireGuard, LVM, crun, systemd) needs a Linux of its own.

What has run and what has not stands in section 9. As long as it says "planned" there, no guide may promise it.

## 1. The ways, compared on 2026-12-22

| Way | Licence | What has to be installed | Size | What speaks against it |
|---|---|---|---|---|
| **A. Apple's framework from our own program** (`objc2-virtualization` 0.3.2) | Zlib, Apache-2.0 or MIT | nothing: it is a part of macOS 13 and later | about 300 lines of ours | `unsafe` calls. macOS only |
| B. vfkit 0.6.4 (`crc-org/vfkit@6bc44b317b2c`) | Apache-2.0 | one signed program | 66 MB | macOS only. Its own forwarding of ports wants a second program (gvisor-tap-vsock) |
| C. Lima 2.3.1 (`lima-vm/lima@ef7cfad3b86f`) | Apache-2.0 | a package of about 50 MB, on Linux also QEMU | 53 MB | a second tool with files, names and upgrades of its own, which people see and change. We use a small part of it |
| D. QEMU on both | GPL-2.0, as a program of its own | on macOS about 40 packages from Homebrew | hundreds of MB on a Mac | on a Mac slower to start than A, and nobody has it there |
| **E. QEMU of the distribution, on Linux** | GPL-2.0, not shipped by us | one package: `qemu-system-x86` or `qemu-system-arm` | from the distribution | has to be installed once |
| F. cloud-hypervisor 55 (`cloud-hypervisor/cloud-hypervisor@64e7611b00e6`), Firecracker 1.19 (`firecracker-microvm/firecracker@102366d22f68`) | Apache-2.0 | a program that no distribution has | a few MB | a network needs root (a tap device) or one more program (passt) |
| G. libkrun 2 (`containers/libkrun@04d1f05277f7`) | Apache-2.0 | a library, and its own kernel | tens of MB | its own kernel is not the one of Debian 13, so what works there says little about production |
| H. A VMM of our own from rust-vmm | Apache-2.0 | nothing | thousands of lines | we would maintain a hypervisor |

**Choice: A on macOS and E on Linux**, behind one small interface (`dev/machine`): start, stop, pause, a connection into the VM. Everything else is the same on both.

- Nobody installs a program on a Mac. On Linux it is one package that every distribution has, and `dev up` names the command.
- Compared by what matters every day:

| | A and E |
|---|---|
| Watching files | We watch the folder on the laptop and send the files through the API, as `kermanich apply` does. No folder is shared with the VM, so the well-known trouble of shared folders (events that do not arrive, wrong owners, slowness) does not exist |
| Ports | our own program listens on the laptop and passes connections on, over vsock (macOS) or over QEMU's user network (Linux). Neither needs root or an address of the VM, so a VPN does not disturb it |
| Speed | the processor's own virtualization on both. Numbers: section 9, only measured ones |
| Sleep | the clock of a VM stands still while a laptop sleeps (vfkit writes the same). We notice the jump and set it |

### The signature on macOS

The framework only works for a program whose signature has the entitlement `com.apple.security.virtualization`. `dev up` makes a **copy** of itself in its own folder and signs that copy with `/usr/bin/codesign`, which is a part of macOS. The program that somebody downloaded is never touched.

Tried on 2026-12-22 on macOS 27.2.1 (arm64), with a small program that builds a configuration and asks the framework whether it would take it (`validateWithError`). No VM was started:

| Signature | Answer of the framework |
|---|---|
| as the linker leaves it (ad hoc, no entitlement) | refused: "The process doesn't have the com.apple.security.virtualization entitlement" |
| copy, `codesign -s - --entitlements …` | accepted |
| the same with the hardened runtime | accepted |
| signed again over another signature | accepted |

- **By `curl`:** nothing marks the file as downloaded, so macOS asks nothing. **By Homebrew** as a formula: the same. `limactl` from Homebrew on that Mac has just such an ad hoc signature with this entitlement.
- **By a browser:** macOS marks the file, and without notarisation it refuses to start it until the person allows it in the system settings. That is about `kermanich` as a whole, not about `dev`. So the guide names `curl` and Homebrew.
- **With a Developer ID and notarisation** (a paid account of the owner, planned if they want it): the browser's way works without a warning, and people see a name. For `dev` nothing changes: the entitlement needs no permission of Apple, and the copy is signed ad hoc as before.
- **Equal builds:** the released bytes do not depend on any of this, because only the copy is signed. A Developer ID would change them, and `release` would then have to compare before signing.
- **In our program** (2026-12-22, `cli/src/dev/vz.rs`): `kermanich __machine --check` makes the copy, signs it and asks macOS about the real description of the VM: firmware, four disks, network, console, socket, balloon. Accepted, and its state could be saved. A test repeats this on every Mac (`cli/tests/mac.rs`). It starts nothing.
- Not tried yet: that a VM starts with it, and a Mac with Intel.

## 2. What is in the VM

Debian 13, the image `genericcloud` of the Debian project (205 to 218 MB to download), pinned in the code. Then the ordinary `kermanich setup --from`. There is no second way to install, so whatever works here says something about production.

**The image.** `https://cloud.debian.org/images/cloud/trixie/20261217-2695/debian-13-genericcloud-{amd64,arm64}-20261217-2695.tar.xz`. Address, size and SHA-512 stand in the code. The laptop computes the sum of the whole file before anything is unpacked, and a wrong one is deleted. So neither the server nor the way to it has to be trusted, only our release. The file stays, so `reset --all` works offline too. Debian keeps dated images for more than a year (on 2026-12-22 the oldest is from August 2025). Each of our releases pins the newest one, and a test compares the address with what Debian has. An installation that exists keeps its image, and gets security updates like any other machine (`kermanich updates`).

Three disks, all of them files in the folder of `dev`:

| Disk | What | On `reset` |
|---|---|---|
| `system.raw` | Debian, our programs, the store, volumes | goes back to the state right after the installation (`base.raw`), a clone where the file system can do that |
| `cache.raw` | images of programs, and the certificate authority once a person has asked for it with `dev trust` | stays, so that a reset also works without the internet |
| `parcel.raw` | the programs of this release as a plain tar, without a file system | written anew |

Settings for the first start go in with cloud-init (`NoCloud`, a small FAT disk with the label `CIDATA`), which we write ourselves.

Limits: half of the processors, but 2 to 4, a quarter of the memory, but at most 8 GiB, and two disks of at most 40 GiB each. The disks are sparse and take what is used. `--cpus`, `--memory`, `--disk` at `dev up` change them; a disk only grows.

**Memory** is what a laptop lacks first, so there are three rules:
1. **Never more than a quarter of the memory of the laptop**, unless `--memory` says so, and then at most half. With 16 GiB that is 4 GiB. Below 12 GiB it does not start by itself, because less than 3 GiB is not tested, and says so.
2. **It looks before it starts.** If less than the memory of the VM and 1 GiB more is free, it does not start and names both numbers.
3. **It gives memory back.** Linux: the balloon with free page reporting: what the VM frees goes back to the laptop at once. macOS cannot do that ("only partial support", apple/container): what a VM has touched stays taken. So there it **goes to sleep**: after 30 minutes in which nobody asked for anything, its state goes to the disk and the VM ends. That gives back everything. The small process on the laptop keeps the ports, and the next command or request wakes it up. Jobs with a schedule do not run meanwhile; `--awake` turns sleep off, `--awake=false` on again.
   - **Sooner if memory is short:** while macOS reports pressure (`kern.memorystatus_vm_pressure_level`), 2 minutes are enough.
   - **An open connection keeps it awake,** such as `logs --follow` or `connect`. `dev status` does not, and does not wake it.
   - **It looks before it wakes up**, like before a start. If too little is free, the command hears that, and the VM goes on sleeping.
   - **The state is used once.** It is deleted before the VM goes on, because after the first write it does not fit the disks any more. One that cannot be used is thrown away, and the VM starts like after a loss of power. The same after a restart of the Mac.
   - It needs macOS 14, and room on the disk for the memory of the VM and 2 GiB more. Without them it stays awake.

## 3. One door

Inside, systemd listens on one port and starts `kermanich __inside door`, which answers all connections. The first line is a word that only this laptop and this VM know (32 random bytes, file mode 0600), then one of these:

| Line | What |
|---|---|
| `core` | on to the socket of the core |
| `outside <n>` | the port of the laptop that leads to 443, so that redirects from http lead there. The agent starts anew if it is another one than before |
| `port <n>` | on to a port of the machine: 80 and 443 of the proxies |
| `time <ms>` | set the clock |
| `ui` | on to the socket where `kermanich ui` gets its login |
| `image` | an image as `docker save` writes it follows. The answer is its digest |
| `upgrade` | a tar with programs follows |
| `first` | what the first start has said so far, and then more until it ends |
| `facts` | memory, disks, version, and whether there is a way to the internet |
| `stop` | shut down properly |
| `authority` | the certificate of the proxies' own authority |

The word is needed: on Linux the port is one on `127.0.0.1`, and every user of the laptop could connect there. Behind the door is root of the VM. Whoever does not know the word gets no answer at all.

What is sent as a whole goes in pieces with their length, and an empty one at the end. So a connection that breaks is never taken for the end of an image.

On the laptop, one process for each VM (`kermanich __machine`) holds the VM, the ports and a socket `client.sock` in a folder that only this user can open. All other commands use that socket like one of a real machine. So **`kermanich get`, `why`, `logs`, `exec` and all others work unchanged**.

Which installation a command asks:
1. `--dev`, or `KERMANICH_DEV=1`: the VM. Never another one, and an error if it does not run.
2. An installation on this machine, or a key to one elsewhere (`key use`): that one, as before.
3. Neither of them, and the VM runs: the VM.

So starting or stopping the VM never changes where a command goes for somebody who has a key to a real installation.

**Everybody sees where a command goes.** The first line of `status` says it: this machine, the VM, or the address behind the key. Each command that changes something in the VM or through a key first says to standard error which one it is. A prompt that asks for a yes names it too.

## 4. Commands

| Command | What it does |
|---|---|
| `dev up [folder]` | Makes the VM or starts it. With a folder: applies this target. The name of the installation is that in its `target.yaml` |
| `dev up <folder> --follow` | Stays, and applies again after each change. A mistake is shown with file and line and changes nothing |
| `dev up <folder> --image registry.example.com/shop=shop:dev` | Instead of this image, the one that Docker or Podman has here under this name |
| `dev status` | State, addresses, what it takes of memory and disk, what is wrong |
| `dev trust` | After a question: the system trusts certificates of this VM. `--remove` takes it back |
| `dev reset` | Back to the state after the installation. `--all`: also without images |
| `dev upgrade` | The programs of this release into the VM |
| `dev down` | Stops it properly. Everything stays |
| `dev remove` | Deletes the VM, its disks, its folder and the trust. Leaves nothing behind |

**Files.** The same as in production. What differs stands in the target: `targets/dev` takes the same `packages` and says, for example, `class: dev` for a `Postgres` that is `external` in production. `--image` changes files only on their way to the VM: every place that names this repository gets the digest of the image from here. The parts of the image lie in the VM, each under its sum, and a small registry on `127.0.0.1:5000` in the VM reads them to the agent. It only reads, and nobody outside of the VM reaches it. This function (`sdk/crates/file`, `swap`) is meant for `patch` for test engineers too, which needs the same.

**Names.** Everything below `.localhost` leads to the laptop itself in Chrome, Edge and Firefox (RFC 6761), and in `curl`. So a target for development uses `shop.localhost`, and no file of the system is changed. For another name, `dev status` shows the line for `/etc/hosts`. It never writes it.

**Certificates.** The proxies sign with an authority of their own, whose key is made in the VM and never leaves it. `dev trust` asks first, and says what a yes means: whoever has root in this VM could then show this laptop a false certificate for any name. macOS: into the login keychain, where the system asks for the password. Linux: the command for the distribution is shown, since it needs root, and Firefox and Chrome have lists of their own there.

**Ports.** 80 and 443 on the laptop. macOS lets everybody have them only on all addresses, so connections that do not come from the laptop itself are closed at once. On Linux they need a setting (`net.ipv4.ip_unprivileged_port_start`). If they cannot be had, 8080 and 8443, and `dev status` says so.

## 5. What exists as a class for a laptop

| Wanted | With `dev` |
|---|---|
| Database | `Postgres` with `class: dev`: yes |
| Disk | `Volume` without a class: yes |
| Bucket | **no.** `Bucket` has only the class `aws`. A local class is missing |
| Queue | **no.** There is no kind for a queue at all, not for production either |
| Public name | `Route`, `Entry`: yes. `Domain` with a class publishes on Route 53, so not here |
| Certificate of a public authority | no, and it is not needed: see "Certificates" |
| Objects of AWS | no. `check` and `plan` look at them, nothing makes them |

`dev up` says which objects of a folder cannot work here, before it applies. Bucket and queue are planned as classes of their own. `dev` gets them then without a change here.

## 6. When something goes wrong

- **Sleep.** `__machine` compares the clock with one that stands still during sleep. After a jump of more than 2 s it sends `time`. Certificates, leases and logins see a machine that was away for a while, which they have to survive in production as well.
- **Another network, or a VPN.** The door does not use the network of the laptop, so all commands and the ports go on. What goes out of the VM: on Linux QEMU makes ordinary connections of the laptop, so they take the way of the VPN. On macOS the system translates addresses, and a VPN that takes all traffic can stop that. Programs that run already do not need it. `dev status` tries the way out and says when it is closed. Inside, 100.64.0.0/10 belongs to the installation, so a program in the VM cannot reach machines of a VPN that uses this range (Tailscale does). The laptop itself still can.
- **The disk of the laptop is full.** Below 1 GiB free the VM is paused, before a write of it can fail, and goes on above 2 GiB. `dev status` says it, and so does every command that wants something from the core. A write that fails inside would damage more than a pause.
- **The disk of the VM is full.** As in production: an alert, and `dev reset` or `--disk`.
- **The laptop loses power.** The VM starts like a machine that lost power, which the core and the agent are tested for.
- **`up` was cut off.** Each step looks first. The base image is renamed to its name only after its sum was right, `base.raw` only after the installation is complete.
- **Without the internet.** After the first complete `up` nothing has to be fetched, except images of programs that never ran here.
- **Another program has the port.** It is named if the system says it, and the next ports are used.

**Known limits:**
- A package that is pinned to a commit cannot be applied: the VM has no repository. `dev up` says so.
- On Linux a program in the VM reaches services of the laptop that listen on `127.0.0.1`, under the address 10.0.2.2. That is how QEMU's network for ordinary users works, and it has no switch to stop it. Run only programs in it that you would also run on the laptop.
- An approval of a loss in the VM is signed by a key that lies in its folder. Nothing in there is worth more.

**How QEMU starts it.** With a graphics card that nobody looks at (`VGA`), because without one the kernel of Debian's cloud image dies under SeaBIOS before its first line. And with `-no-reboot` until something in the VM has answered: a system that dies early ends the VM, and `dev up` says so at once with the last lines of its console. After that the VM may start anew by itself. Both were found by the first real run, where a VM started 19 times in silence.

## 7. What `patch` and `reset` for test engineers take from here

- `swap` for images (section 4).
- Following a folder: read, compare, apply, show mistakes (`cli/src/dev/follow.rs`). It knows nothing of a VM and works with every installation.
- `reset` of a whole environment is not this one: here the disk goes back. There the objects have to.

## 8. Prior art read

| What | Where | What we do differently |
|---|---|---|
| Lima: `pkg/driver/vz/vm_darwin.go`, `pkg/driver/qemu/qemu.go`, `pkg/hostagent/timesync.go` | `lima-vm/lima@ef7cfad3b86f` (Apache-2.0) | No SSH, no shared folders, no agent beside our program. Lima sets the clock every 10 s; we set it after a jump. The disk is written with `fsync` as there: with the setting without it, a power cut has damaged disks |
| Lima: `pkg/driver/vz/vm_darwin.go` | `lima-vm/lima@42be58e6cdec` (Apache-2.0) | From there: disks with `Cached` and `Fsync`, because the automatic choice broke file systems on ARM. The memory of the firmware we make anew at each start, so it cannot be damaged |
| Debian: `debian/config/config`, `config.cloud`, `arm64/config.cloud-arm64` | `kernel-team/linux`, branch `debian/6.12/trixie`, read on 2026-12-22 | Only looked up: vsock is a module (`VIRTIO_VSOCKETS=m`), and the kernel for clouds on arm64 does not turn it off |
| vfkit: `doc/usage.md`, `pkg/vf/vsock.go`, `vf.entitlements` | `crc-org/vfkit@6bc44b317b2c` (Apache-2.0) | The same idea of vsock ports as sockets. We put a word before each connection, because on Linux the way is a TCP port |
| apple/container: `docs/technical-overview.md` | `apple/container@85c7008695b4` (Apache-2.0) | One VM for each container there, one for the whole installation here, because the network between the programs is what people want to try. From there: memory that a VM has used is not given back to macOS until it stops, hence our sleep |
| kubectl, kind, minikube | known from use, no code read | `kind` runs nodes as containers. The owner has decided for a VM |

No code was taken from any of them.

## 9. State

| What | State |
|---|---|
| This comparison and the design | done |
| Images from Docker and Podman, the registry in the VM, the seed, sparse disks, the door with its word, following a folder, limits, options of QEMU | code and unit tests, on macOS without a VM |
| The whole way on Linux: first start, certificates, following, images, loss of power, reset, upgrade, remove | `e2e/dev/run.sh` passed as a whole on 2026-12-22, on a server with Debian 13, amd64 and QEMU 10, with programs built by hand and Podman. First start 100 to 132 s, without the download of Debian. Second start 8 s, reset 16 s. 3.7 GiB of disk, and about 900 MiB of memory with one small service |
| Linux on arm64, other distributions, programs from a release, Docker | no test yet |
| macOS: the VM, the way to its door, sleep | written. Tested without a VM: signature and description (macOS accepts them), when it sleeps and wakes, what a command hears. **No VM has started on a Mac yet**, so `dev` on macOS counts as (planned) |
| Sleep of a real laptop, a full disk, VPN | no test yet |
