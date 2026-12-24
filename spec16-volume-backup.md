# Spec 16: backups of volumes in another place

**State, 2026-12-23:** steps 1 to 4 of section 12 are done for local volumes. `core/e2e/volume-backup` shows on a virtual machine with restic 0.20.0 and versitygw 1.12.0: every kind of file of section 1 comes back, plain restic brings them back without kermanich, a server that hangs, an agent that is killed in the middle, a lost disk, the core away meanwhile, the weekly trial, and 2.2 million files. **Not shown:** Ceph and EBS with real disks (only simulated), Hetzner and AWS as the place, and a machine that got its restic from a release. A lost disk is not filled again by itself: a person makes a new volume `from` the backup. The shorter way is in `spec17-full-restore.md` *(planned)*.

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

**For local volumes and `class: ceph`.** The agent can make a snapshot of both and open it on the same machine. **`class: aws` is refused (planned):** an EBS disk has no thin pool of ours, a snapshot of it is made by AWS, and reading it needs a second disk that is made from it. Until then AWS Backup does it. A Ceph volume that no program uses is open on no machine, so it gets no backup until one does. **Not in this spec:** folders on NFS and CephFS, several volumes at one moment.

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

| | Recommended | Why |
|---|---|---|
| Files that change between two backups, together | up to 100 GiB | 10 to 15 minutes of reading at 120 to 160 MiB/s *(estimate)* |
| Number of files in a volume | up to 2 million | each is looked at every time, and restic holds the list in memory. Measured with 1.9 million files of 100 bytes: a backup took 104 s and 0.5 GB, with 1.4 million of them new, and bringing all of them back about 3 minutes and **1.65 GB** |
| `every` | `24h`; `6h` if what changes is small | the plan refuses less than `1h` |

A backup may take 2 GiB of memory. On the way back restic needs about 1000 bytes for each file and 64 MiB, so that much has to be free on the machine: the plan refuses when no machine is large enough and says the number, `why` says it when it is only taken at the moment, and the disk goes to a machine that has it. The limit is a quarter higher, and at least 2 GiB. **Just below it is a softer limit** (`MemoryHigh`, 1/16 lower): what the kernel remembers of the files that were read counts as memory of restic too. Without the softer limit it filled the 2 GiB with 2.2 million files, although restic itself had 230 MB, and the kernel ended restic (seen on a VM on 23 December: the first backup went through, the second one did not). The weekly trial has the same limit, so it notices a backup that cannot come back. Seen with this limit and 2.7 million files (2.05 GB at most): all came back in under five minutes. With the 2 GiB of before they did not. Backups on that VM: 2.2 million new files in 5 min 15 s, then 2.7 million with 500,000 new ones in 4 min 12 s. ext4 has room for one file in 16 KiB, so the plan asks for a `size` that has room for all of them.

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

**There is one kind of target: S3.** *A folder on another server (planned)* is a gateway that speaks S3 there: versitygw 1.12.0 (Apache-2.0), unmodified, in our releases. How it gets onto that server is one design for volumes and databases, `kermanich backup-server`, and belongs to postgres/spec5.md. Its certificate can come from an authority of its own: `kermanich backup setup --ca <file>`, and then no other one is believed. That server removes hidden versions only after 30 days, and only after a good check of the repository that began later than they were hidden. The weekly check writes it into `good/<prefix>/<installation>/volumes/<ID>/<number>`, as `{"at": …, "since": …, "of": "…"}`: when the check began, and the oldest state that can really be restored. It writes only after a check that found every pack which an index names, with its size; reading a part of the contents is enough, a part of the list is not. It needs a second login, `kermanich backup setup --reader-credentials <file>`, used for nothing else. Without it nothing hidden is ever removed there, and `kermanich backup-server status` says so. **The last word:** when the last backup of a repository was given up, the leading member asks the place itself once more. Is there none, it takes away the rest (index, data, key, `config`) and writes `{"at": …, "gone": true, "of": "…"}` instead. Only when that note is written does the password go. If the server does not take it, the member tries again every hour. Is there a backup after all, everything stays. **The limit:** the leading member has both logins. So the note protects against a stolen login for writing, and not against a stolen member. Then the 30 days still count. Nobody mounts the folder, because a mount that hangs also hangs those who use it.

Shown by `postgres/e2e/backup/run.sh` on 2026-12-22: it keeps old versions, and a second login can neither delete them nor change that; pgBackRest works with it, also after a thief has deleted every object. **Not shown yet:** restic with it, large backups, a loss of power of that server. It needs `--fsync`, or a file that it has confirmed can be lost. It has no lifecycle rules, so hidden versions have to be removed by something of ours.

## 4. The key: one thing to keep, not two

- Each repository has a password of its own, 32 random bytes, in OpenBao. A machine gets it in an envelope, only for its own volumes, and gives it to restic through memory. OpenBao is in the backup of the control plane, which the recovery key opens.
- **The first backup into a new repository waits until a backup of the control plane that contains its password is in the place.** The timer makes that one within 15 minutes. So there is never a backup whose password is lost with the machines. Until then `status` says *waits for a backup of the control plane with its key*. Postgres does the same.
- So this is what a person needs when all machines are gone, and it belongs on one sheet of paper: **the recovery key, the address of the place, and a login for it.** `kermanich backup setup` prints all three lines, with an empty one for the login. It also says that a login which lies only in this installation is lost with it.
- **Who may restore:** whoever may write a `Volume` in the namespace of the old one. It is the rule of `from` with a snapshot, and the files are the same ones. It also holds after the old volume was deleted, because that is when a person needs it: its password and the record of its place stay as long as its last backup does. **The name of the namespace alone opens nothing.** Whoever deletes a namespace and makes it again, or takes a name that somebody else had, gets "has no backups", and hears that an earlier namespace left some, without their moments. This also holds for the old ID, which stands in the files: the core notes the revision at which it made a namespace. An owner of the installation gives them over with `kermanich backup adopt /shop --why …`. It takes no signature, because nothing is lost, but it opens the files of one team to another. So it first shows which old namespace, when it was made and deleted, the volumes, how many backups, how large, the oldest and the newest, and who may read them afterwards, and asks for the name typed again. The core gives them only if all of this is still so, and the audit log has the same facts. They go to exactly this namespace, not to one that has the name after it. Backups of deleted databases do not go with them yet (planned). From another namespace nothing can be read. For that the old volume will list the new one in `access` with the role `restore`, as for Postgres (planned).

## 5. Who may do what

restic can speak HTTP over a socket in the file system. The agent answers there, the **gate**, and passes on only what is allowed. restic has no network, no login and no address.

| | Lists | Reads | Writes | Deletes |
|---|---|---|---|---|
| Machine that makes a backup | its own repository | its own repository | new files | **nothing** |
| Machine that restores | that repository | that repository | nothing | **nothing** |
| Member that leads | everything | everything | everything | backups that the core names, what nothing needs after that, and the rest of a repository without backups that nobody wants any more |

- **No machine gets the login of the bucket.** Its gate asks the courier for each single request, and gets one with a signature that is good for this one object, for 15 minutes. The courier decides from the table that the core writes (`Placements::backups`), as it does for secrets, and never from what the machine says. It has no network and does not see `backup.yaml`: root gives it the place and the login in a file, `/run/kermanich-backup/login`, a few seconds after each start of the machine and then every five minutes. In its log is once an hour that a machine reads or writes, and each finished or removed backup by its name.
- **Nothing old can be replaced.** restic names each file by the SHA-256 of its content. This number is part of the signature, and S3 refuses any other content. The only file with another name, `config`, is written by the leading member with `If-None-Match: *`.
- **Locks stay in the gate.** The core sees to it that one program at a time works on a repository. So no lock is left behind by a machine that died.
- **"Cannot be read" is never "there is none".** To restic an answer "404" to a list means an empty list. The gate never gives it. It says "not now" (503), and restic tries again.
- **The bucket keeps old versions, and our login may not delete them** (`s3:DeleteObjectVersion`), nor change that rule. It is tried on an object of ours at the setup and once a day. "Could not be tried" is shown as that. A lifecycle rule of the bucket, which a person makes, removes hidden versions after 30 days or more. Without it the bucket grows for ever, and `status` says so.

**A stolen machine** can read the backups of the volumes that it has, and add bad ones. It cannot touch older ones, nor those of other volumes. **A stolen member** can hide backups, but the versions stay.

## 6. Making one

1. The core says when: one for each volume and one on each machine at a time. The first one comes at once, and after that each volume has its own time of the day. After a failure it tries again after a quarter of `every`, at most an hour. As long as the machine speaks, a run may take as long as it needs. Two hours after its last word the run counts as failed.
2. The agent takes a snapshot and mounts it with `ro,nosuid,nodev,noexec`, at the same path each time.
3. restic runs in a unit of its own, which ends with the program that started it: **a user of its own, no network, only the socket and the snapshot in sight**, the one capability that it needs to read all files (`CAP_DAC_READ_SEARCH`), limits for memory (section 3) and CPU, idle priority for the disk, and an end after 24 hours.
   **A slow one shows itself.** restic says every five seconds how far it is (`RESTIC_PROGRESS_FPS`), and the core hears it once a minute, together with the part of that minute in which restic did nothing but wait for memory (`memory.pressure` of its unit). If for 30 minutes nothing moves, neither its numbers nor the bytes through the gate nor two seconds of its own CPU, it ends as failed. After five minutes already if it waited for memory for more than half of that time: with a limit that was too low on purpose, restic did not end when its own memory reached the softer limit. It stood still at 594,940 of 2.7 million files, and the kernel used the CPU to look for pages. So the time of the kernel and what is read from the disk do not count as moving. There is nothing to set for that: the next try gets half as much memory again, if the machine has it free, and the reason says both numbers. A restore that ended begins again with an empty disk. The same holds for a restore, the trial and the comparison. Velero ends a backup of files after a fixed time (`--fs-backup-timeout`, four hours), whether it moves or not.
4. It counts as good if restic ends with 0 and the core sees the new backup in the list. Status 3 (some files could not be read) is not good.
5. The snapshot goes. Nothing is kept for the next time, so backups do not fill the pool.

- **The place hangs:** only the gate and restic wait. The program that uses the volume is never asked for anything. After 15 minutes without an answer the backup ends, and `status` says since when the place does not answer. The snapshot is the first to go when the pool gets to 80 %.
- **The core is away:** the courier on any member signs, as long as the run stands in its table. If none answers, the backup ends as failed. restic writes down about every 10 minutes what it has sent, and the next backup uses that. What was sent after the last such note is sent again.
- **The volume moves meanwhile:** the backup ends as failed, and the new machine makes the next one.
- None while the UPS runs on battery, and a limit for the network in `node.yaml`.

**What the later ones cost:** a look at each file, and reading those that changed. That is the same on thin LVM and Ceph. The other way, asking the storage for changed blocks, is cheaper for large files, but needs a snapshot that stays until the next backup. On a thin pool that keeps every block that was written over. Should large files matter more than we think, blocks can come later beside this.

## 7. Letting go

- **The core names the backups that go**, by the time that it wrote down itself. We do not use the rules of restic (`--keep-…`): a stolen machine could add backups with false times, and then they would push out the good ones (restic's own documentation warns of this).
- **Nothing goes while no new ones come.** The newest one that was found in the place must be younger than two times `every`.
- **Nothing goes while a test or a check has failed** (section 8).
- **Half of what should be there stays in any case** (`keep` / `every` / 2, at least one), because a clock that jumped ahead makes all of them look old. To keep less needs a signature.
- **A backup with less than half of the files or bytes of the one before** keeps that one from going, until a person has looked. An emptied volume must not empty its backups.
- **If the list cannot be read to its end, nothing goes.** `status` says so, and shows the last known list with its age.
- A backup that the core does not know stays and is counted in `strange`. The member asks restic what it is; if the password opens it, the core takes it into its list, and from then on it goes like the others. One that it knows and does not find is said, and nothing is made up for it.
- **Deleting the `Volume` does not delete its backups.** They stay for `keep`, counted from the day of the delete, and their password as long as they do. Sooner only with a signature that names them (planned). Half of that time has to be real days on which a member has looked into the place, because a clock can jump ahead.
- **A password goes only after a member has looked into the repository, with success, and nothing was there.** An empty list in the core is no such knowledge. After a restore of the whole installation that look has to happen again for every repository, also for those of volumes that are gone: the store is from an earlier moment, and there can be backups that it never heard of. They are taken into the list as above.
- **When nobody can look, the password stays, without an end:** the backups of the installation go to another place now, or there is a server with the same address that does not have the backup of the control plane that we know. `why` of the volume says so. A password too many costs nothing; one too few costs every backup in its repository.
- An answer of a member counts only for the piece of work that it was given for, so one that comes late does not end the work of another member.
- `restic forget` and `prune` run once a week on the member that leads, with a gate that lets go only the backups that the core has named, and never while a machine writes there or within 20 minutes after it: so long a signature may still be good. It gets 12 hours, and ends its program an hour before that. Nor does it run while a new disk is being made from one of these backups. When it fails, `status` says *old ones could not be taken away* with the reason, new backups go on, and the next try is a day later.

**The work of the member that leads** is the unit `kermanich-volume-backups`, five minutes after its last end: it asks the core for one chore after the other (make a repository, read its list, let old ones go) until there is none. A repository that could not be made is tried again after four minutes. The password comes from the agent of the same machine through a pipe (`kermanich-node backup-key`) and is in no file, no argument and no log.

## 8. Knowing that it works

- **The first backup, and then one a week, is brought back for trial**, while its snapshot is still there: onto a new disk on the same machine, also for a volume on Ceph, with a key that nobody knows. Then a program without a network and without rights to write compares every file with the snapshot: kind, content, owner, rights, time, links, names of one file, and attributes. The disk goes whatever was found, and the next start of the agent takes away what a cut has left.
  - The machine says that the backup is good before the test begins. So a test that is cut off never costs a backup.
  - It begins when the core orders it, because only then the courier lets the machine read.
  - **It has the limits of a real restore**, the same number (`BackupSource::limit`), so it notices when that number is wrong. A machine with less free memory than `BackupSource::needs` does not begin.
  - It does not begin when the pool would be more than 70 % full, and ends at 80 %, or when the volume leaves.
  - Three ends: *same*, *failed*, and *not tried* with the reason. After the last two again with a backup a day later.
- **Once a week `restic check`** on the member that leads, because a machine could say anything about its own backups. It reads the structure and 5 GiB of the data by chance, or all if it is less. That costs what the bucket takes for reading. No backup of this volume begins meanwhile: restic would find one that was added in between and call it damaged.
- `kermanich backup check Volume/uploads` reads all of it, once.
- **While a test has failed, or a check, nothing is taken away** (`may_go`). Then the old ones may be the only good ones.

```
Volume/uploads   Ready
  backup       the last good one is from 2026-12-22T04:00:00Z, 81233 files, 41 GiB
  backupTest   the backup of 2026-12-21T04:00:00Z came back in 18 min: 81233 files, all equal
  backups      2026-12-22T04:00:00Z, 2026-12-21T04:00:00Z, …
```

`backup` can also begin with `behind:`, `not known:` or `waits for`, and says when one takes more than half of `every`. `backupTest` can begin with `FAILED`, `not tested` or *is being tested*. Alerts: `volume-backup:<volume>/behind` (older than twice `every`), `/test` (failed, or none was good for 14 days), `/check`.

## 9. Coming back

- `from` with `@backup/` makes a **new** volume, on any machine with room, local or on Ceph, whatever the old one was. It is read once, when the volume is made. Nothing is ever restored into a volume that exists, also not into one that still lies in the trash: that one comes back by writing it into the files again. `status.backups` of the old volume lists the moments. For a wrong one the plan names the newest five.
- The plan refuses it when the files of the backup are larger than `size` (or than the old disk was, because files with holes can be larger than their disk), and while one machine is too old to know this. An old agent would not see the line and make an empty disk, so the core sends it no order at all.
- restic runs as in section 6, with the rights that it needs to set owners and attributes, and **sees nothing but the new disk and the socket.** The backup can come from a machine that was stolen. restic before 0.20.0 could be led to write outside the folder of the restore (#22180), so nothing older is used, and the unit would hold it back too.
- After it, `--verify` reads everything back. **Then the agent compares type, owner, mode, size and time of each file with the list of the backup itself**, because restic 0.20.0 ends with 0 and says nothing when a mode could not be set. Seen in our test: the unit had `DynamicUser=yes`, systemd forbids such a user `setuid` and `setgid`, and both were missing afterwards. So this unit runs as `nobody` with an empty root. Extended attributes are not in that list. The weekly test (section 8) compares them. Only then does the volume get its name. A stop before that begins again from the start. No program ever starts with half a disk, and a disk that cannot be filled is never made as an empty one. While it waits, `status` says why: also when it has begun and the place, or the courier, does not answer for more than ten seconds. One restore at a time on a machine.
- **A volume whose disk is gone is never made anew as an empty one by itself.** The question to the person names the newest backup and the line to write. It works on the same machine with a new disk as well: with a new name at once, and with the old one after the lost volume was deleted, with a signature. That one needs no week in the trash, because there is nothing to keep. Tried on a virtual machine that was switched off and got an empty disk.

## 10. Without kermanich

The files are ordinary restic repositories, whose format is documented. With the password, the address and a login, a person gets the files back on any computer with the ordinary restic:

```sh
restic -r s3:https://s3.example.com/example-backup/home/volumes/<ID>/1 --password-file password snapshots
restic -r s3:https://s3.example.com/example-backup/home/volumes/<ID>/1 --password-file password restore latest --target out --sparse
```

The files are then in `out/data`. With an authority of its own the server needs `--cacert <file>` in each line.

- **The password comes from the installation:** `kermanich backup key Volume/uploads --to <new folder>`, as root on a member, writes it down together with these lines and the right addresses. A person signs that first, because whoever has the password and reaches the place can read all backups of this volume. It is open for an hour, and only the member that has asked gets it. Whoever wants to be free of kermanich does that beforehand and keeps the folder with the recovery key. Otherwise the control plane is restored first, on one machine.
- It works only while the volume exists.
- The test on virtual machines runs exactly the line that the command has written.

## 11. What is refused

| Written | Answer |
|---|---|
| `backup:` without `kermanich backup setup` | refused, with the command |
| a place without old versions, or a login that may delete them | the setup says what is missing. Volumes are refused until it is right, or a person agrees with `--without-versions`, and then `status` says it for good |
| `every` below `1h`, `keep` below `every` | refused |
| a machine whose agent has no restic | the plan says which, and what to install |

## 12. Order of work

1. The gate (`sdk/crates/gate`), the rights (`sdk/crates/proto/src/backup.rs`) and the signed requests (`crates/backup`), with a bucket made of code that loses answers. restic comes with the releases, pinned like OpenBao.
2. The password, the courier; in the core when, which, letting go (`crates/control/src/histories.rs`). Done.
3. The node: snapshot, unit, backup, restore. Tests for each line of section 1. Done for local volumes.
4. The test restore, `status`, alerts, `explain`, the guide. Done.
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
