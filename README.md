# kermanich core

The control plane: a replicated store, plans, the gate that protects data, Git sync, rollouts, and the command line `kermanich`.

Part of [kermanich](https://github.com/kermanich), one control plane for a cluster and the cloud around it. **Early work: not ready for production.**

## Known faults

[What is wrong in this version](docs/reference/known-faults.md), and [what is different from the one before](docs/reference/changes.md). The faults that stood here on 22 December 2026 are repaired for new installations, among them that a commit which removes most of the files deleted programs without a permit. An installation that already runs may need a step by hand, so read the second page before you upgrade.

## What works, and where it was proven

| | State |
|---|---|
| One machine: services, jobs, Postgres, volumes, routes, secrets from a Git repository | [end-to-end test](e2e/build1) on Debian 13 |
| Without a server: `check` finds every mistake that files alone show, `explain`, schemas for editors, `init`, completion for shells, man pages ([`spec14-cli.md`](spec14-cli.md)) | tests with the real program on macOS. Scripts for fish and PowerShell have not run yet |
| Careful rollouts, going back by itself, several installations from one repository, signed approvals | three virtual machines. GitHub was only simulated |
| A store replicated over three members, joining and retiring machines, upgrades | three virtual machines |
| Images from private registries, with a login that a person gives once | [test on one machine](e2e/disks), with a cut of the power |
| Encrypted volumes: growing, a missing key, a start without the core | the same test |
| Snapshots of volumes by rule and by hand, a new volume from one, a disk that fills up | the same test. They are [no backup](https://github.com/kermanich/node/blob/main/spec7.md#3-snapshots) |
| Keys of a node sealed by its TPM; a lost TPM, new keys, and the encrypted disks open again | [`tpm-run.sh`](e2e/disks/tpm-run.sh) on two machines, with TPMs in software. What it protects and what not: [spec](https://github.com/kermanich/node/blob/main/spec7.md#6-keys-in-the-tpm) |
| Hardware that fails: a lost page of memory and a failing disk are told, and close or empty a machine only as declared | [`care/run.sh`](e2e/care/run.sh) on five machines; the disk answers from a file. [Spec](https://github.com/kermanich/node/blob/main/spec9-care.md) |
| Updates of the operating system, one machine at a time, which stop when a machine does not come back (`kermanich updates`) | [`care/updates.sh`](e2e/care/updates.sh) on five machines, with a service that answered all the time. [Spec](https://github.com/kermanich/node/blob/main/spec9-care.md) |
| The machine of the core is lost while the others run on: the core is restored elsewhere, the machines come back with the word of a person, and every disk holds what it held, also what was written after the backup | [`restore/run.sh`](e2e/restore/run.sh) on five machines, with local disks and Ceph |
| Security updates of Debian and reboots, one machine after the other, members too; a machine that does not come back stops all | the same test: 23 packages and a new kernel on each of five machines, while a service with a route answered all the time |
| The UPS is nearly empty: programs end, then databases, then machines without a member go off, then members; all start again by themselves | the same test, with `dummy-ups` of Network UPS Tools: five machines off within 35 seconds; a silent UPS switches nothing off |
| Files on an NFS server that you run, for many copies, also while that server is away | [`nfs-run.sh`](e2e/disks/nfs-run.sh) on two machines. How the server has to export them: [spec](https://github.com/kermanich/node/blob/main/spec7.md#4-files-on-an-nfs-server) |
| Alerts by webhook and mail, the address outside that hears whether anybody is there, sign-in with an OpenID Connect provider for console and CLI | [test on one machine](e2e/people), with a small provider, receiver and mail server of the test. No real provider yet |
| Backup, and restore onto an empty machine | [disaster test](e2e/backup). Contents of databases and volumes are [not included](BACKUP.md) |
| AWS, through the [`aws`](https://github.com/kermanich/aws) engine | a simulated AWS only |
| `class: aws`: `Entry` on a network load balancer, public `Domain` with certificates, `Bucket` on S3, `Volume` on EBS, `NodeGroup` on EC2, whose machines join by themselves with `aws.role`, and with a token without it ([`spec7-aws.md`](spec7-aws.md)) | a simulated AWS and a simulated certificate authority only |
| Taking the power of a lost machine through its management controller (Redfish), so that a numbered copy may go on elsewhere ([`spec8-metal.md`](spec8-metal.md)) | [test on virtual machines](e2e/metal), whose power a simulated controller takes. No real controller yet |
| `class: ceph`: a `Volume` in a Ceph cluster that you run, which goes on elsewhere when its machine is lost ([`spec10-ceph.md`](spec10-ceph.md)) | [test on five virtual machines](e2e/ceph) with a small Ceph cluster: cut off while writing, back again, reset, larger. Deleting there was only simulated. Its snapshots, `from`, and copies with a number on such volumes were not tried with a real cluster |
| Addresses that move to another machine when theirs fails, also without a core (`Entry.addresses`, VRRP) ([`spec8-metal.md`](spec8-metal.md)) | a simulated network, and a [test on virtual machines](e2e/metal): cut off, power cut, frozen, emptied. The longest silence was 3.1 s. No real switch or router yet |

What is missing is written down for each step: [`CUT1.md`](CUT1.md), [`CUT2.md`](CUT2.md), [`CUT4.md`](CUT4.md). What we learned: [`LESSONS1.md`](LESSONS1.md), [`LESSONS2.md`](LESSONS2.md).

## Build it from source

There are no binary releases yet. Everything for a server is built with one command, on Linux with x86-64 or ARM64. It needs Git, a C compiler, Python 3, [rustup](https://rustup.rs) and 8 GB of free disk in `/var/tmp`. It takes about 9 minutes with 6 cores, and leaves 3 GB in `/var/tmp/kermanich-build`, with which the next time is shorter; delete that folder when you do not need it. The programs run only on the kind of processor that built them.

<!-- source linux -->
```sh
for r in sdk core node postgres ui aws; do git clone https://github.com/kermanich/$r; done
. core/release/toolchain
rustup toolchain install $RUST --profile minimal --target $(uname -m)-unknown-linux-musl
core/release/build.sh --here tree built
```
<!-- end -->

Copy the folder `built/server-linux-amd64` (or `-arm64`) to your server as `/root/kermanich`, and go on with [First service on one server](docs/try/first-service.md). It holds the programs and `images.tar`, the small image that `kermanich init` begins with, so no registry is needed for it.

For the command line on a **Mac**, take the file `built/hello` from the build on Linux into the same folder. It names that image:

<!-- source mac -->
```sh
for r in sdk core node postgres ui aws; do git clone https://github.com/kermanich/$r; done
. core/release/toolchain
rustup toolchain install $RUST --profile minimal
HELLO=$(cat hello 2>/dev/null || true) core/release/build.sh --here tree built
```
<!-- end -->

The program is in `built/cli-macos-arm64` (or `-amd64`). Without the file `hello` everything works too, but `kermanich init` then asks you to name an image yourself.

If you build programs with `cargo` instead, `core/release/hello.sh <folder with the programs>` makes the image beside them. It needs Linux.

## Test

The repositories build against each other, so they lie side by side, as above.

```sh
cd core && cargo test --workspace
```

## Use it

**[The docs](https://kermanich.github.io/docs/next/)**: a first service in a few minutes, a cluster on your own servers, what to do on a bad day, and every kind, command and alert. Their sources are in [`docs`](docs).

`cargo run -p kermanich-docs --example docs -- build <folder> next` makes the site from `docs`. Pages about kinds and commands come from the code: `KERM_DOCS=write cargo test -p kermanich-docs -p kermanich-cli docs` writes them.

## Specs

[`spec1.md`](spec1.md) the thin whole · [`spec2.md`](spec2.md) safe change · [`spec3.md`](spec3.md) AWS · [`spec4.md`](spec4.md) many machines · [`spec5.md`](spec5.md) services without a cloud · [`spec6-protection.md`](spec6-protection.md) protecting the control plane · [`spec8-metal.md`](spec8-metal.md) own machines · [`spec10-ceph.md`](spec10-ceph.md) volumes on Ceph · [`spec11-dev.md`](spec11-dev.md) an installation on your laptop · [`spec13-certificates.md`](spec13-certificates.md) certificates for public names · [`spec14-cli.md`](spec14-cli.md) the command line · [`spec15-test-environments.md`](spec15-test-environments.md) environments for tests · [`spec16-volume-backup.md`](spec16-volume-backup.md) backup of volumes · [`spec17-full-restore.md`](spec17-full-restore.md) a full restore · [`spec18-moving-volumes.md`](spec18-moving-volumes.md) moving a volume (planned)

## Licence

Apache-2.0, see [`LICENSE`](LICENSE).
