# Backup of volumes

A copy of all files of a `Volume` in a bucket, for the day when the disk is gone. **A `Postgres` has no backup yet** (planned): take copies with `pg_dump`.

It works for volumes on the disk of a machine, which was tried on a virtual machine, and for `class: ceph`, which was only tried with a simulated cluster. `kermanich plan` refuses `backup` for `class: aws` (planned). Files on your NFS server need copies of your own.

It uses the place of `kermanich backup setup`, and that has to be a bucket: [Backup](backup.md). A folder will not do, and [a backup server of your own](backup-server.md) will not yet (planned).

## 1. Write it to the volume

```yaml part
kind: Volume
name: uploads
spec:
  size: 100Gi
  backup: {every: 24h, keep: 30d}
```

- **The content is as after a power cut.** All files are from the same moment, and what a program had not written yet is missing. A program that survives a power cut survives this.
- **Large files that change are expensive.** Each time, a file that has changed is read from its beginning to its end. Only what is new in it is sent. If a backup takes more than half of `every`, `kermanich get` says so: write a longer `every`.
- Nothing stops while it is made. The program goes on.

## 2. See that it works

```sh skip="needs a bucket. A test of its own does this"
kermanich get Volume/uploads
```

| Line | What it says |
|---|---|
| `backup` | the last good one, or why there is none |
| `backupTest` | the last backup that really came back, and how long that took |
| `backups` | every moment that can come back |

While a backup is made, tested or brought back, the line also says how far it is, once a minute: `60 of 200 files and 30 % of the bytes`. With `and it waits for memory most of the time` the machine is too small for it, or too full. **If nothing at all moves for 30 minutes, it ends as failed** and is tried again. After five minutes already if it only waits for memory.

What happens by itself:

- **The first backup, and then one each week, is brought back for trial**: onto a new disk on the same machine, which goes afterwards. Every file is compared with the volume: content, owner, rights, times, links and attributes. That needs room in the disk for volumes, and memory: about 1 GB for each million files.
- **Once a week the member that leads looks at the place**, and reads 5 GiB of it by chance, or all if it is less.
- If one of the two finds something, **no old backup is taken away** until it is good again.
- There are alerts when [no new one comes](../alerts/volume-backup-behind.md), and when [nobody knows whether it can come back](../alerts/volume-backup-unproven.md).

To read everything that is in the place for one volume, once:

```sh skip="needs a bucket. A test of its own does this"
kermanich backup check Volume/uploads
```

## 3. Bring it back

### The disk is lost

Then kermanich asks, and one answer brings the same volume back, under its name and for the same programs:

```sh skip="needs a bucket. A test of its own does this"
kermanich why Volume/uploads
kermanich answer <question> from-backup
```

- **The question says from when the backup is, how many files it has and how large it is.** What was written later is lost. The answer means the backup that the question names. If that one goes before you answer, you are asked again and never get an older one without a word.
- For an older one: `from-backup@2026-12-20T04:00:00Z`, with a moment from the line `backups`.
- The program starts when all files are there. If the machine is dead, another one gets the volume. If the old disk is found again before the files are there, nothing is put in its place.
- **If the files do not come for 30 minutes, you are asked again.** It goes on trying meanwhile. `look-again` lets it, and `create-empty` ends it with an empty disk.
- It is not offered when there is no backup, or when the last one failed its trial. The question says so.
- For a volume with `class: aws` this answer is (planned). Its backup comes back as a new volume, as below.
- **After `create-empty` this answer is not there any more**, because something may have been written to the empty disk. The backup can still come back as a new volume, as below.
- For a copy of a `StatefulService` on a dead machine it is offered too. Take it only if the other copies are lost as well: one with old data among newer ones can do harm. Otherwise `kermanich operate StatefulService/<name> replace` begins with an empty disk, which the program fills from the others.

### You want old files beside the new ones

Nothing is ever written over a volume. Make a new one that begins with the backup, and let a program use that:

```yaml part
kind: Volume
name: uploads-2
spec:
  size: 100Gi
  from: Volume/uploads@backup/2026-12-21T04:00:00Z
```

Take the moment from the line `backups`. If it is wrong, `kermanich plan` names the newest five. The new volume can be on any machine that has room for it. It is there when all files are, and not before. If they do not come, `kermanich get` says why.

- **Many files need memory.** Bringing them back takes about 1 GB for each million files. If no machine has so much, `kermanich plan` says it. If one has it and it is taken, `kermanich why` says it.
- **The namespace was deleted and made again:** an owner gives it the old backups with `kermanich backup adopt`. It lists the volumes and the deleted databases first.

## 4. Without kermanich

The backups are ordinary repositories of [restic](https://restic.net). For the day when there is no kermanich, take their password and the right lines with you. As root on a member:

```sh skip="needs a bucket. A test of its own does this"
kermanich backup key Volume/uploads -n /shop --to /root/uploads-backup
```

The first time it asks for a signature: [Approve a loss](approvals.md). After that run it again within an hour. The folder has the password and a `README.txt` with the commands. **Whoever has it and reaches the bucket can read all backups of this volume**, so keep it with the recovery key and not on the machine.

Do it while the volume exists. If you have not, restore the installation first: [Everything is gone](restore.md).

## What goes, and when

Each backup stays for `keep`. The last good one stays as long as the volume exists. After the delete of the volume all of them stay for `keep` again.
