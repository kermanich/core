# Upgrade, and back

A new release comes onto all machines, one after the other. Programs go on and are not started again. Until you say that it is good, one command leads back.

**Today you bring the folder with the programs yourself**, because no release is published yet (planned). Once there is one, `kermanich upgrade --check` says whether there is something newer, and `kermanich upgrade` without `--from` fetches it and checks its signature. That was tried on an installation of one machine, with releases that we made for the test. On several machines only the way with a folder was tried.

## 1. Before

```sh skip="needs two releases. The test of upgrades does this on three machines"
kermanich doctor
kermanich backup list
```

`doctor` should find nothing. **The backup matters**: OpenBao does not go back to an older version, so if a release brings a new one, only the backup leads all the way back. So `upgrade` itself looks for a good one before it changes anything:

| What it finds | What it does |
|---|---|
| A good backup that is less than an hour old | it goes on |
| An older one, or one that this release does not trust | it makes a new one, after your `yes` |
| No [backup](backup.md) is set up, or none can be made | it stops, and nothing was changed |
| An installation for tests | it says so and goes on without |

**`kermanich backup setup` ended with `sys/storage/raft/snapshot: no reason given (307)`?** In the version published on 23 December the first backup can fail like that, on a member where the core leads and OpenBao does not. The place is set up all the same. Make the backup again with `kermanich backup now`, or just go on: `upgrade` makes its own with the new program, which asks the OpenBao that leads. The error was seen on virtual machines, and there the next try worked. That `upgrade` gets past it was read in the code.

To go past it: `--without-backup "<reason>"`. The reason goes into the audit log when the new core runs. The console shows it under "Activity".

It also looks whether the OpenBao of every member has contact with the others. **If one is cut off, it stops before the first step** and names it: open port 8201/tcp between all members. After a restart OpenBao needs some seconds until one leads, so it waits up to a minute. `--without <member>` goes past that member, as for a machine that is off.

Read [What changes when you apply again](../reference/changes.md). An upgrade changes nothing about what runs, but the new release may refuse files that the old one took.

From the machine where you start, SSH has to reach every other one as root, without a question. With `--user <name>` another user will do, if they may use `sudo` without a password.

### If you have installed the root of a machine

This is about pages **without** a certificate of a public authority. Until now each machine signed them with a root of its own, `/var/lib/kermanich-node/edge-ca.pem`. From the next release on there is one root for all machines.

These steps ran in this order on four virtual machines on 23 December 2026, from the published version on. The root was there six minutes after `finish`. After the switch it took almost twelve minutes until all machines showed the new certificates. Whether calls fail during the switch was not measured.

**The upgrade changes nothing for your browsers.** The new root is made after `kermanich upgrade finish`, and it signs nothing until you say so. Before that there is none, because the older version could still come back and does not know it. You have to do this once, when it suits you:

1. After [`kermanich upgrade finish`](#5b-or-finish), get it: `kermanich authority root 1 > root.pem`. It can take ten minutes until it is there. It is no secret. `kermanich authority` shows its SHA-256.
2. Install it on every computer and in every program that has the root of a machine today. Leave the old ones there for now.
3. Switch: `kermanich authority use 1`. It can take up to a quarter of an hour until all machines show certificates of the new root.
4. When all machines show the new ones, the old roots can go. **If your `Entry` has `nodes`,** only the machines that it chooses show the new ones. Then keep the old root of every other machine that somebody still calls.

Whoever does not have the new root by step 3 sees a warning in the browser. Until step 3 `kermanich doctor` reminds you. If you never do it, pages stay as they are, and each new machine brings one more root.

If nobody has installed a root of a machine, do only step 3, also after `finish`.

If you go back to the older version, before you finish, nothing changes either: each machine signs with its own root all the time.

`doctor` of the new version and the plan below say the same about your machines.

### If you have blocked somebody

From this version on, `kermanich person block` also stops the keys and roles of that person, and a login of the same name on a member. That goes for people whom you blocked before, too. **But it counts only when every member runs the new version:** until then a member with the old one can still let them in. So do not wait for the upgrade:

1. See who is blocked: `kermanich person list`. Take their keys and roles away now, and close their logins on the members: `kermanich key remove <fingerprint>` for each in `kermanich key list`, and `kermanich role revoke <name> -n <namespace>` for each in `kermanich role list`.
2. Does a program use the key of somebody who is blocked? It stops working with the new version. Give it a key with a name of its own first.
3. When all members are on the new version, look at `kermanich person list` and `kermanich key list` once more. Keys of blocked people say `blocked` there.

If you go back to the old version, a block stops no keys any more. The rest of it: [When somebody leaves](people.md#when-somebody-leaves).

## 2. See what would happen

```sh skip="needs two releases. The test of upgrades does this on three machines"
/root/new/kermanich upgrade --from /root/new --plan
```

Use the `kermanich` of the new release. If you have machines of both kinds, x86-64 and ARM64, give `--from` twice.

It compares every program with the list in `manifest.json`, and shows all steps and what it will do about the backup. Only the next release is possible: never leave one out. The versions of 23 December 2026 and of the night of 24 December (`core` 100f41d) can both go straight to this one. The jump from the one of 23 December was tried too: [What was tried](#what-was-tried).

## 3. Do it

```sh skip="needs two releases. The test of upgrades does this on three machines"
/root/new/kermanich upgrade --from /root/new
```

Members come first, one by one, and the one that leads is the last. Then the other machines. After each step it waits until everything is well again.

**If something is not well within 5 minutes, it stops**, says on which machine and why, and touches nothing else. Then:

- repair what it says, and run the same command again. It goes on where it was, or
- go back.

The OpenBao of a member can also lose the others in the middle of it. Then it stops too, and says which one.

A machine that is off can be left out: `--without <machine>`, also if `--at` names it. It needs the upgrade before you finish: when it is back, run the same command again without this option. **Of three members none may be off:** while another one is replaced, there would be no majority, so the upgrade does not begin.

With one member the core is away for some seconds. Programs do not notice.

A backup of a volume that is being made meanwhile goes on, and so does a new disk that is being filled from one. That was tried on one machine, forward and back.

### What was tried

On 24 December 2026, on four virtual machines of which three were members. Once from the version of the night of 24 December (`core` 100f41d), and once from the one of 23 December (`core` 97560cc) straight to this one. Both runs did the same, one after the other:

1. The upgrade, and the way back.
2. All machines lost their power at once. The upgrade began as soon as they answered again, and went through.
3. The way back once more, and then the upgrade without the fourth machine, which was left out with `--without`. `finish` was refused and named that machine. The same command without the option brought it up to date.
4. `kermanich upgrade finish`. After that there was no way back.

- **What ran went on.** After each upgrade, after the way back and after `finish` the same copies of the programs ran, and none was started anew, except when the power was gone. The file on a volume was there each time, and a stored secret had the same value.
- **What is new waited until `finish`.** One signature for a whole plan was refused before. From the version of 23 December the role `tester` was refused too, and the plan said to finish the upgrade first. From the one of 24 December that role could be given during the upgrade.
- **Only from the version of 24 December,** in an installation for tests: a patch that was laid before the upgrade stayed all the time, and a second one could be laid and dropped at each step.

There was no database in these two runs.

**An earlier run,** from the version of 23 December to a state from shortly before the one of 24 December, on four virtual machines of which three were members: forward, back, all machines without power at once, forward again, and `finish`. The programs and two databases ran on without a new start, except when the power was gone, and all rows were there. Not shown there: the content of a plain `Volume`. The check did not find its file, also not before the upgrade.

## 4. Look at it for some days

`kermanich status`, `kermanich alert`, and your own numbers.

**New things of the release wait until you finish**, because the old programs could not read them if you go back. If you use one too early, `kermanich plan` or the command says `finish the upgrade first`, and nothing was changed. What waits depends on the version that you come from:

**From the version of the night of 24 December 2026 (`core` 100f41d),** if you had finished the upgrade to it, or installed it anew: only one signature for a whole plan, `kermanich approve --plan <number>`. All that you have used until now goes on during the upgrade.

**From the version of 23 December 2026,** or if you never ran `kermanich upgrade finish` for the one of 24 December: that, and also these. One `kermanich upgrade finish` at the end is enough for all.

- `Volume`: `backup`, a `from` with `@backup/`, and the operation `backup-key`. `backup` in the `volumes` of a `StatefulService` too
- `Postgres`: `class: production` (planned), `backup`, `from`, `movedTo`, the role `restore` in `access`, and the operations `update` and `new-backup-key`
- `TestPool` and everything else for test copies of an application, with the role `tester` for people
- `processors` in a `Pod`
- `Authority` and `Zone`, for certificates of your own machines
- `Domain` without `class: aws`: the whole `certificate`, so also `from: secret`, `secret` and `zone`. With `class: aws` it goes on as before
- `Telemetry`: `certificate` in `alerts.off`
- One root for all machines, with `kermanich authority new` and `kermanich authority use`

What the core itself has left for later, `kermanich status` names. Everything else works as before.

## 5a. Go back

```sh skip="needs two releases. The test of upgrades does this on three machines"
kermanich upgrade back
```

**If the upgrade stopped half-way**, take the program from the new folder: `/root/new/kermanich upgrade back`. The machine where you are can still have the old one. The same if your installation [began without `--address`](../reference/changes.md#before-the-upgrade-did-the-installation-begin-without-address).

Every machine gets the programs from before, and programs of yours go on here too. OpenBao stays at its new version. If there is nothing to go back to, because the upgrade was finished or there was none, the command says so and ends with a fault.

## 5b. Or finish

```sh skip="needs two releases. The test of upgrades does this on three machines"
kermanich upgrade finish
```

> **After that there is no way back** except the backup. From now on the store may hold things that the old release cannot read.

It asks every member, every agent and every engine whether it can read the new things. It is refused as long as one is behind or does not answer, and names it. A machine that is only off has to come back first, and gets the upgrade. One that is gone for good holds it up until you [say that it is dead](dead-machine.md). Do not wait for months: the next upgrade needs this one to be finished.
