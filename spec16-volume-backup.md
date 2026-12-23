# Spec 16: backups of volumes in another place (planned)

**State, 2026-12-22:** design, and step 1 of section 12 in work. No user can make a backup of a volume yet. `backup` in a `Volume` is refused, and only the control plane is backed up ([`BACKUP.md`](BACKUP.md)).

**Goal.** The disk, the machine or the whole Ceph cluster is gone, and the files of the volume come back from a bucket somewhere else.

```yaml
kind: Volume
name: uploads
spec:
  size: 50Gi
  backup: {every: 24h, keep: 30d}
---
kind: Volume
name: uploads-again
spec:
  size: 50Gi
  from: "Volume/uploads@backup/2026-12-21T10:00:00Z"
```

**We do not write a format of our own.** [restic](https://restic.net) 0.20.0 makes the backups, as a program of its own and unmodified, as OpenBao is. We write what stands around it: the snapshot, the right to store and to delete, the time table, the test, and what a person sees.

**For all classes of volumes on a disk of ours:** local, `class: aws` and `class: ceph`. In each of them the volume lies in a thin pool that the agent opens, so all three have the same snapshots. **Not in this spec:** folders on NFS and CephFS, several volumes at one moment.

## 1. What a backup holds

| Kept | Not kept |
|---|---|
| content, names, owners, modes, times of change | when a file was created, `ctime`, numbers of inodes |
| symbolic and hard links, FIFOs, empty folders | sockets: programs make them anew |
| ACLs and extended attributes (`user.*`, `security.*`), so also file capabilities | `trusted.*`, which only the kernel and root use |
| holes: zeros in a file become holes, so a sparse file stays small. The holes can lie elsewhere than before | flags of `chattr`, project quotas, blocks that two files share on XFS |

- **Each line on the left gets a test** that makes such a file, brings it back and compares it. Each line on the right stands in the guide. A backup that meets a file it cannot read is not good, and says which file.
- **A volume without a file system is refused** in the plan.
- **It is the disk as after a power cut**, like every snapshot. The plan says so when somebody writes `backup:`: *"The content is as after a power cut. A database has to survive that by itself. For Postgres use `kind: Postgres`, which has backups of its own."* The text for the option in `explain` says the same.

## 2. Large files, and how often

restic looks at the time and size of every file, and **reads a file that has changed from its beginning to its end.** Only the changed parts are sent. So one changed byte in 100 GiB costs 100 GiB of reading.

| | Recommended | Why *(estimates until the AMD host has measured them)* |
|---|---|---|
| Files that change between two backups, together | up to 100 GiB | 10 to 15 minutes of reading at 120 to 160 MiB/s |
| Number of files in a volume | up to 2 million | each is looked at every time, and restic holds the list in memory |
| `every` | `24h`; `6h` if what changes is small | the plan refuses less than `1h` |

`status` shows how long the last backup took against `every`. From a quarter on there is a note, from half on an alert, and both name the way out: a larger `every`, or a database with a kind of its own. A backup that still runs when the next one is due is not started twice.

**A gap that we close:** Linux 6.12 writes times of files in steps of a few milliseconds. A file that changes twice in one step, once before and once after the snapshot, looks unchanged to the next backup. So once in 30 days everything is read again (`--force`), and the weekly test (section 8) compares content and not times.

## 3. What lies in the bucket

One place for the whole installation, set once with `kermanich backup setup`:

```
<prefix>/<installation>/…                               the control plane, as today
<prefix>/<installation>/volumes/<ID>/<number>/          one repository of restic, in its own layout
<prefix>/<installation>/postgres/<ID>/<number>/         pgBackRest (postgres/spec5.md)
```

- **`<number>` counts the histories.** After a full restore, or when a person starts a volume anew, a new number begins. So an old installation that is still alive somewhere and a new one never write to the same place.
- One repository for each volume, so one key opens one volume, and the memory for its list stays small. Equal files in two volumes are stored twice.
- Whoever reads the bucket sees sizes and times, but no names of files and no content.

**There is one kind of target: S3.** *A folder on another server (planned)* is a gateway that speaks S3 there: versitygw 1.12.0 (Apache-2.0), unmodified, in our releases. How it gets onto that server is one design for volumes and databases, and belongs to postgres/spec5.md. Nobody mounts the folder, because a mount that hangs also hangs those who use it.

Shown by `postgres/e2e/backup/run.sh` on 2026-12-22: it keeps old versions, and a second login can neither delete them nor change that; pgBackRest works with it, also after a thief has deleted every object. **Not shown yet:** restic with it, large backups, a loss of power of that server. It needs `--fsync`, or a file that it has confirmed can be lost. It has no lifecycle rules, so hidden versions have to be removed by something of ours.

## 4. The key: one thing to keep, not two

- Each repository has a password of its own, 32 random bytes, in OpenBao. A machine gets it in an envelope, only for its own volumes, and gives it to restic through memory. OpenBao is in the backup of the control plane, which the recovery key opens.
- **The first backup into a new repository waits until a backup of the control plane that contains its password is in the place.** The core asks for that one itself. So there is never a backup whose password is lost with the machines. Until then `status` says *waits for a backup of the control plane with its key*. Postgres does the same.
- So this is what a person needs when all machines are gone, and it belongs on one sheet of paper: **the recovery key, the address of the place, and a login for it.** `kermanich backup setup` prints all three lines, with an empty one for the login. It also says that a login which lies only in this installation is lost with it.
- **Who may restore:** the old volume lists the new one in `access` with the role `restore`. Without that the plan refuses and shows the line. If the old volume was deleted, its password and the record of its place stay as long as its last backup does, and a restore needs a signature.

## 5. Who may do what

restic can speak HTTP over a socket in the file system. The agent answers there, the **gate**, and passes on only what is allowed. restic has no network, no login and no address.

| | Lists | Reads | Writes | Deletes |
|---|---|---|---|---|
| Machine that makes a backup | its own repository | its own repository | new files | **nothing** |
| Machine that restores | that repository | that repository | nothing | **nothing** |
| Member that leads | everything | everything | everything | backups that the core names, and what nothing needs after that |

- **No machine gets the login of the bucket.** Its gate asks the courier for each single request, and gets one with a signature that is good for this one object, for 15 minutes. The courier decides from the table that the core writes (`Placements`), as it does for secrets, and never from what the machine says.
- **Nothing old can be replaced.** restic names each file by the SHA-256 of its content. This number is part of the signature, and S3 refuses any other content. The only file with another name, `config`, is written by the leading member with `If-None-Match: *`.
- **Locks stay in the gate.** The core sees to it that one program at a time works on a repository. So no lock is left behind by a machine that died.
- **"Cannot be read" is never "there is none".** To restic an answer "404" to a list means an empty list. The gate never gives it. It says "not now" (503), and restic tries again.
- **The bucket keeps old versions, and our login may not delete them** (`s3:DeleteObjectVersion`), nor change that rule. It is tried on an object of ours at the setup and once a day. "Could not be tried" is shown as that. A lifecycle rule of the bucket, which a person makes, removes hidden versions after 30 days or more. Without it the bucket grows for ever, and `status` says so.

**A stolen machine** can read the backups of the volumes that it has, and add bad ones. It cannot touch older ones, nor those of other volumes. **A stolen member** can hide backups, but the versions stay.

## 6. Making one

1. The core says when: one for each volume and one on each machine at a time, spread over `every`.
2. The agent takes a snapshot and mounts it with `ro,nosuid,nodev,noexec`, at the same path each time.
3. restic runs in a unit of its own: **a user of its own, no network, only the socket and the snapshot in sight**, the one capability that it needs to read all files (`CAP_DAC_READ_SEARCH`), limits for memory and CPU, idle priority for the disk. How much memory a volume with several million files needs is measured on the AMD host before the limit is set.
4. It counts as good if restic ends with 0 and the core sees the new backup in the list. Status 3 (some files could not be read) is not good.
5. The snapshot goes. Nothing is kept for the next time, so backups do not fill the pool.

- **The place hangs:** only the gate and restic wait. The program that uses the volume is never asked for anything. After 15 minutes without an answer the backup ends, and `status` says since when the place does not answer. The snapshot is the first to go when the pool gets to 80 %.
- **The core is away:** the courier on any member signs, as long as the entry in its table is valid. If none answers, the backup ends as failed. restic writes down about every 10 minutes what it has sent, and the next backup uses that. What was sent after the last such note is sent again.
- **The volume moves meanwhile:** the backup ends as failed, and the new machine makes the next one.
- None while the UPS runs on battery, and a limit for the network in `node.yaml`.

**What the later ones cost:** a look at each file, and reading those that changed. That is the same on thin LVM, Ceph and EBS. The other way, asking the storage for changed blocks, is cheaper for large files, but needs a snapshot that stays until the next backup. On a thin pool that keeps every block that was written over. Should large files matter more than we think, blocks can come later beside this.

## 7. Letting go

- **The core names the backups that go**, by the time that it wrote down itself. We do not use the rules of restic (`--keep-…`): a stolen machine could add backups with false times, and then they would push out the good ones (restic's own documentation warns of this).
- **The last good one never goes**, however old it is. To keep less needs a signature.
- **A backup with less than half of the files or bytes of the one before** keeps that one from going, until a person has looked. An emptied volume must not empty its backups.
- **If the list cannot be read to its end, nothing goes.** `status` says so, and shows the last known list with its age.
- A backup that the core does not know stays and is shown.
- **Deleting the `Volume` does not delete its backups.** They stay for `keep`, counted from the day of the delete. Sooner only with a signature that names them.
- `restic forget` and `prune` run once a week on the member that leads, in the unit that also makes the backup of the control plane, with a gate that lets go only the backups that the core has named.

## 8. Knowing that it works

- **Once a week a test restore**, right after a backup, while its snapshot is still there: into a new disk on the same machine, then every file is compared with the snapshot, with owners and attributes. The disk goes afterwards by the rules for test copies (`may_go`). Without room for it `status` says *not tested: no room*, and after 14 days there is an alert.
- **Once a week `restic check`** on the member that leads, because a machine could say anything about its own backups. It reads the structure and 5 % of the data by chance, at most 5 GiB. That costs what the bucket takes for reading.
- `kermanich backup check Volume/uploads` reads all of it.

```
Volume/uploads   Ready
  backup         good, 3 h ago, 41 GiB, took 6 min of every 24 h, next in 21 h
  can restore    30 moments from 2026-11-22 04:00 to 2026-12-22 04:00
  last tested    2026-12-21 04:00, 18 min, content equal
```

Other first words: `behind: <reason>`, and `not known: the place has not answered since …`. The same words for Postgres. Conditions: `BackupBehind` (older than twice `every`) and `RestoreNotTested`. Both are alerts.

## 9. Coming back

- `from` with `@backup/` makes a **new** volume, on any machine with room and in any class. It is read once, when the volume is made. Nothing is ever restored into a volume that exists.
- restic runs as in section 6, with the rights that it needs to set owners and attributes, and **sees nothing but the new disk and the socket.** The backup can come from a machine that was stolen. restic before 0.20.0 could be led to write outside the folder of the restore (#22180), so nothing older is used, and the unit would hold it back too.
- After it, `--verify` reads everything back. Only then does the volume get its name. A stop before that begins again. No program ever starts with half a disk.
- **A volume whose disk is gone is never made anew as an empty one.** It says which backups there are, and a person writes a new `Volume` with `from`.

## 10. Without kermanich

The files are ordinary restic repositories, whose format is documented. With the password, the address and a login, a person gets the files back on any computer with the ordinary restic:

```sh
restic -r s3:https://s3.example.com/example-backup/home/volumes/<ID>/1 --password-file password snapshots
restic -r s3:https://s3.example.com/example-backup/home/volumes/<ID>/1 --password-file password restore latest --target out
```

- **The password comes from the installation:** `kermanich backup key Volume/uploads` writes it into a file, with a signature. Whoever wants to be free of kermanich does that beforehand and keeps it with the sheet of paper. Otherwise the control plane is restored first, on one machine.
- These lines go into the runbook, and the test on virtual machines runs them. (planned)

## 11. What is refused

| Written | Answer |
|---|---|
| `backup:` without `kermanich backup setup` | refused, with the command |
| a place without old versions, or a login that may delete them | the setup says what is missing. Volumes are refused until it is right, or a person agrees with `--without-versions`, and then `status` says it for good |
| `every` below `1h`, `keep` below `every` | refused |
| a machine whose agent has no restic | the plan says which, and what to install |

## 12. Order of work

1. The gate (`sdk/crates/gate`), the rights (`sdk/crates/proto/src/backup.rs`) and the signed requests (`crates/backup`), with a bucket made of code that loses answers. restic comes with the releases, pinned like OpenBao.
2. The password, the courier; in the core when, which, letting go.
3. The node: snapshot, unit, backup, restore. Tests for each line of section 1.
4. The test restore, `status`, alerts, `explain`, the guide.
5. A script for virtual machines: write, back up, lose the disk, bring it back, compare; the place hangs; the lines of section 10. Then measuring for section 2.

A new field in orders and rows: agents say in `Hello::features` that they can do it, and the plan refuses `backup` before the upgrade is finished.

## Prior art read

| Source | Take | Do differently |
|---|---|---|
| restic 0.20.0 `9c88ff768f10` (BSD-2-Clause, run as a program): `internal/backend/rest/rest.go`, `internal/repository/index/index.go`, `internal/backend/layout/layout_default.go`, `internal/fs/node_xattr.go`, change log; 0.18.0 `d401ad6c1ec9`: `doc/design.rst`, `doc/REST_backend.rst`, `doc/060_forget.rst`, `internal/archiver/archiver.go` | the program, its format and its protocol for a server | its model trusts the machine that makes backups. The gate and the signatures do not |
| restic/rest-server `650b5a0130e2` (BSD-2-Clause): `README.md` | the mode that only adds | it needs a server of its own next to the disks |
| Velero `31ac73fed1c3` (Apache-2.0): `design/Implemented/volume-snapshot-data-movement`, `design/Implemented/unified-repo-and-kopia-integration`, `design/block-data-mover-base-snapshot-retention_design.md`, change log of 1.17 | backup of files from a snapshot that is mounted for it | Velero gave up restic for Kopia and names its performance. We have one small repository for each volume. Its movers of blocks need the snapshot of the last backup, as on Ceph |
| Kopia `9ea521e6dc54` (Apache-2.0): architecture, repository server | – | its server for untrusted machines needs the key of the repository, and all machines share one |
| VolSync `9fb766a6dd21` (AGPL-3.0, only the user guide read) | – | there the program that makes backups has the login of the bucket and may delete |
| CSI changed blocks, KEP-3314, `kubernetes/enhancements` `4bc1288ebf59` | – | only skimmed. It is about blocks |
| longhorn/backupstore `beceb3f441c6` (Apache-2.0): `deltablock.go` | no deleting if a list cannot be read | lock files in the bucket; here the core knows what is running |
| S3 user guide: Signature Version 4, conditional writes | the SHA-256 of the content in the signature; `If-None-Match: *` | – |

**Not read:** the direct API of EBS and `rbd export-diff`, because blocks are not used.
