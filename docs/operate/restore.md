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

**What was allowed before is asked again.** A signature or an answer that had no effect yet when the backup was made does not count any more. `kermanich status` shows the question again. That holds also for a deletion that had begun: a disk that a machine was told to destroy is kept until somebody signs again. The exception is a test environment whose end had begun: its disks are still deleted.

Everybody signs in again. Tokens for new machines and members, and CI jobs that ran at the time of the backup, are not accepted any more: make a new token, and run the job again. This was tested with simulated machines and storage, not on real ones.

**Was somebody blocked, or a right taken away, after this backup was made?** The restored installation does not know that. Roles, people, keys, approvers and CI rules are as they were at the moment of the backup, so whoever lost their access since then has it again. Go through these lists now, and take away again what should be gone:

| Look at | Take it away again with |
|---|---|
| `kermanich person list` | `kermanich person block <name>`, which also signs them out and stops their keys and roles |
| `kermanich role list` | `kermanich role revoke <person> -n <namespace>`, with the namespace from the list |
| `kermanich key list` | `kermanich key remove <fingerprint>`. The keys of somebody who is blocked say `blocked` and open nothing |
| `kermanich approver list` | `kermanich approver remove <name>`. It waits for signatures, and says which command to sign with |
| `kermanich ci list` | `kermanich ci forget <name>` |

These commands work already in this state, before step 4. Whoever got a right after the backup does not have it now: give it again. Look at `kermanich patch list` too: a patch that was dropped after the backup is back.

All this was read in the code. Nobody has tried it after a restore.

`kermanich get` shows every object. **In this state nothing is started, stopped or changed**, on machines and in clouds. So take your time, and compare with what you expect.

## 4. Let it work

> **All members from before have to be off for good.** Two installations that both believe to be the real one fight over the same databases and cloud resources. Pull the plugs.

**Does a machine that only ran programs still run?** [Bring it back first](#machines-that-ran-on), before you go on here. If you do not want it back, switch it off too.

The command first says which machines it does not hear:

```sh m5 code=1
kermanich backup release --why "the building burnt down"
```

```out
… would count as dead: <list>
…
```

Read that list, and **trust it and not `kermanich node list`**. Until the release that one still shows the states from the backup: [it can call a machine lost that is connected](../reference/known-faults.md#while-a-restored-core-waits-node-list-shows-old-states). A machine that still runs and was not brought back stands in the list of `backup release` too, because it does not talk to this core. If all of them are off, say so:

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

If the disks of an old machine are whole, do not put them into the new one: it does not take over volumes that it did not make. Read them [by hand](https://github.com/kermanich/node/blob/main/spec7.md#2-encrypted-volumes), with the keys that came back with the secrets. Nobody has tried that after a restore. The key of a volume that is newer than the backup did not come back: only its old machine can open it.

## Machines that ran on

A machine that only runs programs goes on when the core is lost. But it knows the old core by its key, and the restored one has another. So it takes no orders from it until you say so on the machine itself. Do this after step 3 and before `kermanich backup release`, for each of them. In a drill leave this section out: there the old core is alive.

> This ran on five virtual machines on 24 December 2026, with disks of the machines and with Ceph. First the restored core had the name and the address of the old one, later it was another machine with another name and address, as in this guide. Three machines took it each time, and every disk that we looked at held what it held before, also what was written after the backup. 
>
> **Do your machines still have the version of the night of 24 December 2026 (`core` 100f41d)?** It does not know `new-core`. Then begin with [the new agent](#if-the-machines-have-the-version-from-before).

**1. Get a token,** where the restored core is. It counts for 15 minutes. The command prints two ways to use it. You need the second one, `new-core`:

```sh skip="needs a machine that ran on. A test of its own does this"
kermanich node replace-key m2
```

**2. Let the machine look for the old core.** As root on `m2`:

```sh skip="needs a machine that ran on. A test of its own does this"
kermanich-node new-core <token>
```

It changes nothing yet, and names the addresses at which no core answers.

**3. Look at the old core yourself.** The machine cannot tell a core that is lost from a network that is down. **Two cores that give orders to one disk destroy it.** So go there, or look at its power, and do not trust the network.

**4. Say that it is gone.** On `m2` again:

```sh skip="needs a machine that ran on. A test of its own does this"
kermanich-node new-core <token> --old-core-is-gone
```

The machine keeps its keys, its programs and its disks, and nobody has to accept it. If a core that it knows still answers, it refuses, also with these words.

Now go on with [step 4](#4-let-it-work). Only machines that are really lost belong into `--dead`. If `kermanich node list` calls this one `lost` until then, that is [a known fault](../reference/known-faults.md#while-a-restored-core-waits-node-list-shows-old-states): look at what `kermanich backup release` lists.

- **It says that one of the two is an installation for tests?** That can also be so for a machine that joined an installation for tests with an older version. It has to join anew.
- **Are the keys of the machine lost too?** Then `kermanich-node new-keys <token> --old-core-is-gone`, and [accept the new key](lost-keys.md#new-keys). That was tried only with files, not on a machine.
- We have not tried a power cut during step 4 on a machine, only in a test with files. The same command goes on.

### If the machines have the version from before

This is for you if you lost the core before you had upgraded from the version of the night of 24 December 2026 (`core` 100f41d). Restore the core with the programs of the **new** version. That is an exception from [step 1](#1-an-empty-machine). Then:

**First the new agent, on each machine that ran on,** while the core waits for `kermanich backup release`. It is one file. Bring `kermanich-node` of the new version to the machine, for example to `/root/kermanich-node`, and as root there:

```sh skip="needs a machine that ran on with the version from before. A test of its own does this"
install -m 755 /root/kermanich-node /usr/local/bin/kermanich-node
```

The programs run on. If the agent was stopped, start it before that: `systemctl start kermanich-node`. Now do the four steps above, and go on with this page until the questions about the disks are answered.

**Then the rest of the new version.** The other programs of kermanich on these machines are still old. As root on the restored core, with the new programs in `/root/kermanich`, and with `m1` for the lost machine:

```sh skip="needs a restored core and machines with the version from before. It was done by hand on virtual machines"
kermanich node remove m1
/root/kermanich/kermanich upgrade --from /root/kermanich
kermanich upgrade finish
```

- SSH has to reach each machine as root, [as for every upgrade](upgrade.md). If it does not at the addresses that kermanich uses, name another one in both commands: `--at m2=192.0.2.12`.
- **Have you built the programs yourself?** Then run `/root/kermanich/kermanich upgrade pack /root/kermanich` before the second line, and add `--unsigned` to that line.
- Without the first line, [`upgrade finish` stops at the lost machine](../reference/known-faults.md#upgrade-finish-stops-at-a-dead-machine). Without the second one it stops too.

> The new agent and `new-core` ran twice like this on virtual machines. The rest was done by hand once, on the same machines, with programs that we had built ourselves: three agents were upgraded, all programs there ran on, and seven disks held what they held before the loss. Nobody has tried it with a release.

### Programs that are newer than the backup

The restored core does not know what was started after the backup. Such programs run on and keep their disks, and nothing ends them but you, because they may have the newest data. `kermanich status` names them after the release. If one of them holds a disk that a program of the core needs, `kermanich why` of that program names it.

On the machine, as root, look what they are, and stop those that nobody needs:

```sh skip="needs a machine that ran on. A test of its own does this"
kermanich-node copies
kermanich-node stop-copy <id>
```

- Its disks stay. If the core knows the volume, its own program takes the disk over, with everything that was written to it.
- **A volume that was made after the backup is unknown to the core.** Its disk stays on the machine, and the core does not use it. If the volume stands in your files, the core makes another one. So copy what you need out of the old one before you stop its program: as root, open disks are under `/run/kermanich-node/volumes/`. Its key exists only on that machine, so do not uninstall kermanich there and do not give it new keys.
- If the agent does not run, the command says that the program stops when the agent starts.

### Their volumes

The machine can have heard later orders than the backup knows, for example a new size. The core goes on after them by itself. Some things it leaves to you:

- **A disk that should be deleted, and the machine knows a later order.** The deletion may have been taken back since the backup. Nothing is deleted, and `kermanich why Volume/<name>` says so. `kermanich undelete Volume/<name>` keeps the disk. Put the volume back into your files too, or the next change deletes it again.
- **A deletion that was signed before the backup and had not ended** asks for a new signature. Look twice before you sign.
- **A `class: ceph` volume that has moved or grown since the backup.** The core asks before it takes the image. Stop the program that still has it, then `kermanich answer <question> take-it`. A program that runs with it elsewhere loses its disk.
- **A volume that was deleted after the backup.** It is missing now, and the core asks whether to make an empty one. `create-empty` is right only if you want that. If it is to be deleted, sign for that.

`kermanich status` shows all these questions. Look there, also if `kermanich why` of a program says that it goes on by itself: while its volume waits for an answer, that is not so.

Disks of [test environments](../develop/test.md) and captures are not covered: an order for one of them can still wait for ever.

## 6. Make it whole

1. **Two more members** under new names: [Survive the loss of a server](../try/lose-a-server.md#2-add-the-second-server).
2. **The other machines** that were lost, installed anew: [Add a machine for programs](add-machine.md).
3. **The backup.** A restored installation has none, so that a drill never writes among the real ones. [Set it up again](backup.md), at a new place, with a new key. The old place is still read, so that volumes can come back from there, and nothing is written or removed there. The old installation may still be alive and use it, so `backup setup` refuses the old place itself. When you do not need it any more: `kermanich backup forget-old`, on each member.
4. **Your DNS**, if the addresses have changed.
5. Forget the dead machines: `kermanich node remove <machine>`. A lost machine can stand there twice, dead and new. If the new machine has the name of a dead one, the command names both and asks for the ID of the one that goes. Every other command means the living one.

## When is it over?

`kermanich status` says `settled`, `kermanich member list` shows three members, and `kermanich doctor` finds nothing, also not about the backup.

> After a real fire, change what somebody may have found on the old disks: passwords, keys and tokens that programs use.
