# Backup

So that you can build everything again after a fire. Set it up now, because it cannot be done afterwards.

## What is in it, and what is not

| In it | **Not in it** |
|---|---|
| Every object, its history, and who did what | **The content of volumes** |
| All secrets, and the keys of encrypted disks | **The content of databases** |
| The setting files of the members, without those about the machine itself | Files on your NFS server |

Volumes can have backups of their own in the same place, if it is a bucket: [Backup of volumes](volume-backup.md). **Databases have none yet:** take copies with `pg_dump`, and keep them outside. For files on your NFS server you need copies of your own too.

(planned) kermanich will back up databases with `class: production` itself, into a bucket or onto [a backup server of your own](backup-server.md). That class is refused so far.

## 1. Choose a place

One that does not burn, fail or get deleted together with your machines:

- a bucket (S3, or anything that speaks S3), in another account and another place, or
- a folder on a disk of another machine that is mounted on every member.

**Best is a place where our login cannot delete.** For S3 give `s3:PutObject`, `s3:GetObject` and `s3:ListBucket`, and leave out `s3:DeleteObject`. Then a thief cannot delete old backups either. Nothing goes away by itself then, so the bucket needs a rule for old files.

## 2. Set it up

On the member that leads. `kermanich member list` says which one that is.

<!-- test m2
systemctl stop kermanich-core
-->

<!-- test m3 until=1m
kermanich member list | grep -Eo '^m1 +leads' || kermanich member hand-over
---
m1 leads
-->

<!-- test m2
systemctl start kermanich-core
-->

<!-- test m1 until=2m
kermanich member list
---
…
m1  leads  …
m2  votes  up to date  …
…
-->

<!-- test m1
truncate -s 1G /var/lib/away.img && mkfs.ext4 -q /var/lib/away.img && mkdir -p /mnt/backup && mount -o loop /var/lib/away.img /mnt/backup
-->

```sh m1
kermanich backup setup --to /mnt/backup --key-file /root/recovery.key
```

```out
…
A backup is made every 15 minutes when something changed.
…
```

For a bucket: `--to s3://<bucket>/<prefix> --region <region> --credentials <file>`.

**Take `/root/recovery.key` away from the machine now**, onto paper or into the password manager of your company. Whoever has it and a backup can read every secret. Whoever loses it has no backups. Nobody can make a second one.

## 3. The other members

Each member can lead one day, and then has to make the backups. On each of the others, with the same place:

```sh skip="needs a place that all members reach"
kermanich backup setup --to <place> --same-key
```

It asks for the recovery key. Members that join later get everything with their kit.

## 4. Try it

A backup that nobody has opened is a hope. This opens the newest one and restores its store for trial. It changes nothing:

```sh m1
kermanich backup check < /root/recovery.key
```

```out
…
```

```sh m1
kermanich backup list
```

```out
…  revision …
…
```

**Do that every three months.** Once a year do the whole thing on an empty machine: [Everything is gone](restore.md).

## Move to another place

Run `kermanich backup setup` again with the new place, on each member. The control plane goes there at once. Volumes begin there an hour later, with a first complete backup.

What lies in the old place stays there, and nobody takes it away for you. If it is a bucket, volumes can still [come back from it](volume-backup.md#3-bring-it-back). When you do not need it any more, on each member:

```sh skip="needs two buckets"
kermanich backup forget-old
```

It names the volumes that still have backups there, and then does nothing without `--yes`. Only one place from before can be kept.

## What happens by itself

- Every 15 minutes if something changed, and once a day in any case. The member that leads does it.
- Each one is restored for trial before it counts, and read back from its place.
- All of the last two days stay, then one a day for 35 days, then one a month for a year.
- If the last one is too old, there is [an alert](../alerts/backup.md).
- If a disk is not mounted, the backup fails instead of filling the disk below.
