# Everything is gone

All members are lost, or their disks. You have a [backup](backup.md), its recovery key and at least one empty machine. This page brings the installation back on it, and it is the drill that you should do once a year.

<!-- given a5 stop copy fresh -->

**What comes back:** every object, its history, all secrets, the settings. **What does not:** the content of volumes and databases on the lost machines. You need your own copies for those.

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

Then bring your data back from your own copies.

If the disks of an old machine are whole, do not put them into the new one: it does not take over volumes that it did not make. Read them [by hand](https://github.com/kermanich/node/blob/main/spec7.md#2-encrypted-volumes), with the keys that came back with the secrets.

## 6. Make it whole

1. **Two more members** under new names: [Survive the loss of a server](../try/lose-a-server.md#2-add-the-second-server).
2. **The other machines**, installed anew: [Add a machine for programs](add-machine.md).
3. **The backup.** A restored installation has none, so that a drill never writes among the real ones. [Set it up again](backup.md), at a new place, with a new key. **Not at the old place as long as the old installation may still run,** because the two would [remove each other's backups](../reference/known-faults.md#two-installations-with-one-place-for-backups).
4. **Your DNS**, if the addresses have changed.
5. Forget the dead machines: `kermanich node remove <machine>`.

## When is it over?

`kermanich status` says `settled`, `kermanich member list` shows three members, and `kermanich doctor` finds nothing, also not about the backup.

> After a real fire, change what somebody may have found on the old disks: passwords, keys and tokens that programs use.
