# A backup server of your own

A machine outside of the installation keeps the backups of your databases, with every version of every file. Somebody who has stolen the login of a database can hide its backups there, but not remove them.

**Do you need it?** If you have a bucket in the account of a cloud that keeps versions, and a login that cannot delete them, take that one and leave this page out. This is for people without a cloud.

> Only `Postgres` with `class: production` uses it, and that class is refused so far (planned). So today you can do steps 1 and 2, and not 3 to 5. The backup of the control plane and of volumes cannot go there yet (planned).

It needs Debian 13 with a disk of its own for the backups, and nothing else on it. 1 CPU and 1 GiB of memory are enough. We tried it on a 64-bit Intel or AMD processor. The program for ARM is there too, but nobody has run a backup server on ARM yet.

> **Keep it apart.** It helps only if a thief in your installation cannot get onto it. Give it an SSH key of its own that lies on no machine of the installation, and put it into another room or house.

You need your own computer too, with SSH to this machine as root, and with `kermanich` [signed in](people.md) at the installation. **Not a machine of the installation:** that one must have no way to log in at the backup server.

## 1. Set it up

Bring the programs of kermanich into `/root/kermanich` on this machine, as in [First service](../try/first-service.md#what-you-need). Find the empty disk with `lsblk`. Then, as root on this machine:

```sh backup
/root/kermanich/kermanich backup-server setup --from /root/kermanich \
  --disk /dev/sdb --name backup.example.com
```

```out
…
It answers at https://backup.example.com:7443…
…
```

- `--disk` gets a file system and is mounted at `/srv/backups`. A disk that holds anything is refused. If you have mounted one yourself (ext4, XFS, Btrfs or ZFS), write `--at <folder>` instead. Shares of the network are refused.
- `--name` is how the installation reaches this machine: a name in your DNS, or its address. Repeat it for more than one.

If a firewall stands in between, open port 7443 for the machines of the installation, and SSH only for your computer.

This installs the [Versity S3 Gateway](https://github.com/versity/versitygw), which speaks S3, with a certificate of its own. You can repeat the command: what is there stays, above all the keys.

Without internet on this machine, get the release on another computer with `kermanich release get --backup-server`, and give its folder to `--from`. There the signature is checked as well.

## 2. A folder for one database

```sh backup
kermanich backup-server add orders --limit 100Gi
```

This makes the bucket `orders`. **`--limit` protects the others:** somebody who has stolen this login could fill the disk with junk. Above the limit only this login has to stop, and all others go on. All limits together can be at most 90 % of the disk.

Begin with twenty times the size of the database, so 100 GiB for one of 5 GiB. Look at `status` after two months, and change it with the same command. [How much it needs](#how-much-room).

If the database keeps another number of `backup.days` than 14, add `--days` with **the same number.** With a larger one here no old version ever goes.

## 3. In your files

Beside the database `orders`: two logins, one that writes and one that only reads.

```yaml you:/root/shop/targets/home/backup.yaml
kind: Secret
name: backup-login
spec:
  source: {import: {keys: [key, secret, ca]}}
  access:
    - {to: StatefulService/orders-pg}   # the database `orders`
---
kind: Secret
name: backup-reader
spec:
  source: {import: {keys: [key, secret, ca]}}
  access:
    - {to: Job/orders-pg-test}          # its weekly test
```

And in the database itself:

```yaml you:/root/shop/targets/home/orders.yaml
kind: Postgres
name: orders
spec:
  class: production
  backup:
    to:
      endpoint: backup.example.com
      port: 7443
      bucket: orders             # the name that you gave to `add`
      folder: /data              # always this one
      login: Secret/backup-login
      reader: Secret/backup-reader
```

`backup.to` also opens the way out, to this port of this server and only for the programs of this database. `kermanich plan` says so. You need no [NetworkPolicy](../reference/kinds/NetworkPolicy.md) for it.

```sh you
cd /root/shop
kermanich apply targets/home
```

## 4. Fill both logins

On your computer:

```sh you
ssh root@backup.example.com kermanich backup-server login orders write | kermanich secret set Secret/backup-login --map
ssh root@backup.example.com kermanich backup-server login orders read | kermanich secret set Secret/backup-reader --map
```

The secrets go through the pipe and are shown nowhere. Each call makes a new one and ends the one before.

The database makes its first backup by itself, within a few minutes:

```sh you until=10m
kermanich get Postgres/orders
```

```out
Postgres/orders in /shop: ready
…
```

## 5. Two copies of keys

- **`/etc/kermanich-backup-server` of the backup server** holds its keys. Copy it to a safe place now, and each time after you added a folder. Without it every login has to be made anew after a loss of the machine.
- **The key of the backups** is a `Secret` of the installation. So you need a [backup of the control plane](backup.md) as well, at another place. Without it nobody can read these backups once all members are lost. Until such a backup holds the key, the status says `never`.

## Restore

A restore is always a new database, next to the old one. So it needs as much disk again:

```yaml
kind: Postgres
name: orders-again
spec:
  class: production
  from: Postgres/orders@2026-12-22T14:20:00Z   # or @newest
```

The old one has to allow it: add `{to: Postgres/orders-again, role: restore}` to its `access`, and `{to: StatefulService/orders-again-pg}` to the `access` of `backup-reader`. `kermanich plan` names what is missing.

### If the disks are lost

If the machine or both disks of `orders` are gone, the same database can come back, and no program needs another `ref`. Every lost thing asks. Answer its two volumes with `create-empty`, and then the database itself:

```sh skip="a test for it is written and has not run on machines yet"
kermanich status
kermanich answer <question> from-backup
```

`from-backup` takes the newest state that arrived on the backup server, `from-backup@2026-12-22T14:20:00Z` an earlier one. What was written after that is lost. The database gets new passwords and begins a new folder of backups. The old folder stays.

### If the database was deleted

> This has unit tests only. Its test on machines is written and has not run yet.

Its backups stay on the backup server, and the key that opens them waits for a signature of its own: "this loses the secret value, and with it all backups of …". In a small installation other questions stand beside it ("7 of 24 objects of this target are to be deleted"). Those are for the parts of the database, and not for its key. As long as you do not sign that, `kermanich status` counts the database, with its ID and the moments that its backups reach. Take the ID and make a new database:

```yaml
kind: Postgres
name: orders-again
spec:
  class: production
  from: Postgres/01kd3v8w2h5n7q9r1s4t6x8y0z@newest   # or a moment
```

- The `Secret` in `reader` has to be in the files still, with `{to: StatefulService/orders-again-pg}` in its `access`. `kermanich plan` says so if not.
- **This needs a signature,** because the old database can no longer say who may read it. The question names it, the day it was deleted, and the moments. "Until at least" means what the control plane heard last: later rows may be there too, and `@newest` finds them.
- The old folder is only read. The new database has its own folder and key, so two people may bring back the same one.
- `kermanich status` may say "moments that nobody has noted". Then the control plane knows of no backup in that folder, for example because it was restored to a state from before the first one. There may be backups all the same: the restore looks into the folder itself. If there are none, the new database does not start, and `kermanich why Postgres/<new name>` gives the reason of the last try.
- **It works only in the same namespace.** If that one was deleted too and made again, an owner says first that it is the same: `kermanich backup adopt /shop --why "the same team made it again"`.

**When you sign for its last key, nobody can bring the database back afterwards:** without it the files on the backup server cannot be read. The question says so. (An older backup of the control plane still holds the key, for as long as you keep it. There is no command that takes it out of there.) The history keeps which database that was, who signed, and when.

Databases that were deleted with a version of kermanich before this one cannot be brought back this way.

## What goes, and when

A timer looks once a day. A file that was deleted or replaced goes only when all of this is true:

- It has been hidden for 30 days, and this server has looked on 30 days since then. So a clock that jumps ahead removes nothing.
- A weekly test that began after it was hidden was good, is at most 15 days old, and the backups still reach back as far as you asked for.
- The file never had another content, except for the few that pgBackRest writes anew each time.

So if somebody deletes all backups or fills them with junk, nothing is removed.

```sh skip="e2e/backup-server/run.sh does this on a machine of its own"
kermanich backup-server status
```

It says how full the disk is, how many old versions there are, and why they stay. **"Another content than before"** may be a break-in: look at it before you do anything else.

## How much room

What is deleted stays for 30 to 45 days more, so with 14 days there are about 60 days of backups: nine whole copies, the log, and the daily differences, which are at most about as large as the log times four. For a database of 50 GiB that writes 5 GiB of log a day:

| | |
|---|---|
| Whole copies | 9 × 50 = 450 GiB |
| Log | 60 × 5 = 300 GiB |
| Differences, if every day changes other rows | up to 60 × 5 × 4 = 1,200 GiB |

So between 750 and 1,950 GiB, before compression. This is calculated, not measured. Each file counts for at least 16 KiB.

**The weekly test reads all of it** through the network, and may take 12 hours. With 1 Gbit/s that is enough for about 4 TB (calculated). If it does not finish, nothing old is removed here any more, and `kermanich get Postgres/orders` says `failed` under `backupTest`. Then ask for fewer days, or give the machines a faster network.

## When it is full

| What is full | What happens | What to do |
|---|---|---|
| One folder is at 80 % of its limit | `status` says so | `backup-server add orders --limit 300Gi`, or fewer days |
| One folder is at its limit | Only its login may write nothing more. Restores and the weekly test go on | The same. It may write again at once |
| 95 % of the disk | No login may write. The rest is for the server itself | A larger disk |

The server looks every 20 seconds and needs up to two looks, so a fast thief can get above the limit by what fits into about 40 seconds. That is what the last 10 % of the disk are for.

A database whose backups have to stop goes on and keeps its log on its own disk. **That disk fills next, and then the database stops.** So do not wait. `kermanich status` in the installation does not show the backup server yet (planned), so look at it yourself.

## When this machine is dead

The databases go on, and keep their log on their own disks until this server is back.

**The disk with the backups still works.** Put it into another machine, and get `/etc/kermanich-backup-server` back from your copy. Give the machine the old name or address, and repeat the `setup` command with this disk: it is mounted, and nothing on it changes. All logins and backups are as before.

**Without that copy** `setup` makes new keys and names the folders on the disk. Repeat `add` for each of them, and fill both Secrets again.

**The disk is lost, and so are the backups on it.** Repeat `setup` with the new one and `--new-disk`. Without that word it refuses, because a disk that is not mounted looks the same. Fill both Secrets again. Each database makes a new whole backup by itself. Until that is done, it has no backup.

## When a login was stolen

1. `kermanich backup-server stop orders`. From now on it can write and hide nothing. Restores still work.
2. Close the hole in the installation.
3. Make both logins anew, as in step 4 above. That ends the stolen ones.
4. `kermanich backup-server start orders`. If the junk has reached the limit, raise it first.
5. `kermanich operate Postgres/orders new-backup-key` gives the database a new folder and a new key. It begins with a whole backup, which the thief has not touched.
6. The old folder keeps everything, also what the thief hid. If you do not need it any more: [remove it](#remove-a-folder).

## Remove a folder

```sh skip="e2e/backup-server/run.sh does this on a machine of its own"
kermanich backup-server remove orders
```

This removes nothing yet. It lists what lies there, the databases that wrote in the last day, and the command that really removes it, with the name typed again. With `--path` it is only one of the folders below.

Then the login stops, and the daily look deletes everything after **7 days.** `status` counts them. Until then one command takes it back:

```sh skip="e2e/backup-server/run.sh does this on a machine of its own"
kermanich backup-server keep orders
```

If you need the room today, add `--now`. **Nothing brings that back.**

## A new version

Install the new `kermanich` on that machine and repeat the `setup` command. If the new S3 program does not answer, the one before runs again. **Security fixes come only this way,** so do it with every release.

## Without our program

The newest state lies as ordinary files under `/srv/backups/objects/orders/`, older versions under `/srv/backups/versions/orders/`. The files of databases are encrypted. The key is a `Secret` of the installation, and so it is in the backup of the control plane.
