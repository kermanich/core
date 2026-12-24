# Everything is gone

All members are lost, or their disks. You have a [backup](backup.md), its recovery key and at least one empty machine. This page brings the installation back on it, and it is the drill that you should do once a year.

<!-- given a5 stop copy fresh -->

**What comes back:** every object, its history, all secrets, the settings. **What does not:** the content of volumes and databases on the lost machines. Volumes with `backup:` have [backups of their own](volume-backup.md). For the rest you need your own copies.

> **For a drill, use a machine that cannot reach the real ones.** After step 4 it does everything that the real installation does, also in your clouds.

## 1. An empty machine

Debian 13 and the programs in `/root/kermanich`, as in [Install a production cluster](install.md). Use the same release as before. Here it is called `m5`.

<!-- test m1
mkdir -p /root/ledger/targets/home
printf 'target: %s\ninstallation: home\nnamespace: /ledger\n' "$(kermanich id)" > /root/ledger/targets/home/target.yaml
cat > /root/ledger/targets/home/volume.yaml <<'Y'
kind: Volume
name: ledger
spec: {size: 1Gi}
Y
cat > /root/ledger/targets/home/service.yaml <<'Y'
kind: Service
name: ledger
spec:
  copies: 1
  oneVersionOnly: true
  pod:
    containers:
      main:
        image: docker.io/library/busybox@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
        command: [sleep, "1000000"]
        user: 1000
        resources: {cpu: 20m, memory: 16Mi}
  uses:
    - {ref: Volume/ledger, at: /data}
Y
kermanich apply /root/ledger/targets/home
-->

<!-- test m1 until=5m
kermanich get Service/ledger -n /ledger
---
Service/ledger in /ledger: ready
…
-->

<!-- test m1
kermanich backup now
tar -C /mnt -cf /root/backup.tar backup
---
…
-->

<!-- test host
<fresh> m5
<copy> m1 /root/backup.tar m5
<copy> m1 /root/recovery.key m5
<stop>-m1
-->

<!-- test m5
mkdir -p /mnt && tar -C /mnt -xf /root/backup.tar
-->

If the backups are in a folder, mount it at the same place. For a bucket have the credentials there.

What belongs to a machine is not in the backup. If the old ones had their own `node.yaml`, with an LVM group for example, write it again now.

## 2. Restore

```sh m5
/root/kermanich/kermanich setup --from /root/kermanich \
  --installation home --restore /mnt/backup --address <a5> < /root/recovery.key
```

```out
…
Restored from …
…
```

Without `< /root/recovery.key` it asks you for the key, and you type it from paper. If the command is cut off, run it again: it goes on.

It takes the newest backup. For another one: `--backup <name>`.

## 3. Look, before anything happens

```sh m5 until=2m
kermanich status
```

```out
…
```

`status` also says whether the backup has every secret that it names: "every secret that the backup names is there". If some are missing, it lists them, also the keys of encrypted volumes. Then do not go on yet:

- Try another backup, on an empty machine again, with `--backup <name>`. The names are those of the files in the place of the backups. They begin with the time.
- If no backup has them, you can go on without. Programs that use a missing secret do not start until you [set it again](../concepts/secrets.md#changing-it). A volume whose key is missing cannot be opened by anybody.

**Was a deletion signed in the hour before this backup, and taken back later?** The restored installation does not know that it was taken back. A signature counts for one hour, and one that was not used yet is in the backup. So if you go on within that hour, the object is deleted without a question. `kermanich status` does not name such a deletion, but `kermanich operations` does: it says `Permitted`. If there is one that you do not want, do one of these before step 4:

- Take it back again: `kermanich undelete <object> -n <namespace>`.
- Or wait until an hour has gone since the backup was made. `kermanich status` says from when it is. After that you are asked again.

This was read in the code. Nobody has tried it.

**Was somebody blocked, or a right taken away, after this backup was made?** The restored installation does not know that. Roles, people, keys, approvers and CI rules are as they were at the moment of the backup, so whoever lost their access since then has it again. Go through these lists now, and take away again what should be gone:

| Look at | Take it away again with |
|---|---|
| `kermanich person list` | `kermanich person block <name>`, which also signs them out |
| `kermanich role list` | `kermanich role revoke <person> -n <namespace>`, with the namespace from the list |
| `kermanich key list` | `kermanich key remove <fingerprint>`. Blocking a person does not take their keys away |
| `kermanich approver list` | `kermanich approver remove <name>`. It waits for signatures, and says which command to sign with |
| `kermanich ci list` | `kermanich ci forget <name>` |

These commands work already in this state, before step 4. Whoever got a right after the backup does not have it now: give it again. Look at `kermanich patch list` too: a patch that was dropped after the backup is back.

All this was read in the code. Nobody has tried it after a restore.

`kermanich get` shows every object. **In this state nothing is started, stopped or changed**, on machines and in clouds. So take your time, and compare with what you expect.

## 4. Let it work

> **All old machines have to be off for good.** Two installations that both believe to be the real one fight over the same databases and cloud resources. Pull the plugs.

The command first says which machines it does not hear:

```sh m5 code=1
kermanich backup release --why "the building burnt down"
```

```out
… would count as dead: <list>
…
```

Read that list. If all of them are off, say so:

```sh m5
kermanich backup release --why "the building burnt down" --dead <list>
```

```out
Work goes on here. …
```

From now on programs start here, as far as there is room:

```sh m5 until=2m
kermanich node list
```

```out
NAME  STATE  …
…
m5  ready  …
…
```

## 5. Decide about the disks

Everything that had a disk on the old machines asks now. For each: [the table](dead-machine.md#4-decide-about-the-disks).

```sh m5 until=5m
kermanich status
```

```out
…
kermanich answer …
…
```

**A volume that had `backup:`** comes back from the place that you restored from. Its question has the answer `from-backup` for that:

```sh skip="needs a bucket. A test of its own does this"
kermanich why Volume/uploads -n /shop
kermanich answer <question> from-backup
```

The backup of the installation can be older than the newest backup of a volume. So a member looks into the place first, which takes up to five minutes after the release. If `from-backup` is not offered yet, wait for that. `kermanich get Volume/uploads -n /shop` lists the backups that it knows.

For the rest you need your own copies.

**Did a machine with volumes run on, and does it belong to the restored installation now?** Then a later change of such a volume can wait for ever, for example a new size: [Known faults](../reference/known-faults.md#after-a-restore-a-change-of-a-volume-can-wait-for-ever).

If the disks of an old machine are whole, do not put them into the new one: it does not take over volumes that it did not make. Read them [by hand](https://github.com/kermanich/node/blob/main/spec7.md#2-encrypted-volumes), with the keys that came back with the secrets.

## 6. Make it whole

1. **Two more members** under new names: [Survive the loss of a server](../try/lose-a-server.md#2-add-the-second-server).
2. **The other machines**, installed anew: [Add a machine for programs](add-machine.md).
3. **The backup.** A restored installation has none, so that a drill never writes among the real ones. [Set it up again](backup.md), at a new place, with a new key. The old place is still read, so that volumes can come back from there, and nothing is written or removed there. The old installation may still be alive and use it, so `backup setup` refuses the old place itself. When you do not need it any more: `kermanich backup forget-old`, on each member.
4. **Your DNS**, if the addresses have changed.
5. Forget the dead machines: `kermanich node remove <machine>`. If the new machine has the name of a dead one, the command names both and asks for the ID of the one that goes. Every other command means the living one.

## When is it over?

`kermanich status` says `settled`, `kermanich member list` shows three members, and `kermanich doctor` finds nothing, also not about the backup.

> After a real fire, change what somebody may have found on the old disks: passwords, keys and tokens that programs use.
