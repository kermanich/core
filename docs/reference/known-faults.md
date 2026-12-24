# Known faults

What is wrong in this release, how often it happens, and what you can do until it is repaired. What does not exist yet is another list: [Before real users come](../operate/go-live.md#what-does-not-exist-yet). Did you look for an entry that stood here before? What became of it is in [What changes](changes.md).

**Do you have the version from the night of 24 December 2026, `core` 100f41d?** It still has these faults. They are repaired since, and go with the next upgrade. Both versions call themselves `0.2.0-dev`, so look at the sources that you built from: `git log -1 --format=%h` in your copy of `core`.

- **Somebody who is blocked still gets in with their key**, with all their roles. What to do until then: [When somebody leaves](../operate/people.md#when-somebody-leaves). [What the repair does](changes.md#blocking-a-person-stops-their-keys-and-roles-too).
- **The first role or share stops names and cloud accounts that are in use**, and nothing warns you. Give the missing shares, and all comes back: `kermanich share zone` and `kermanich share account`. [Repair](changes.md#the-first-role-asks-before-it-takes-something-away).
- **After a restore, a deletion that was signed in the hour before the backup still counts**, also if somebody took it back later. Look for `Permitted` in `kermanich operations` before you run `kermanich backup release`, or wait with it until the backup is an hour old. [Repair](changes.md#after-a-restore-what-was-allowed-before-is-asked-again).
- **A machine that ran on does not come back to a restored core.** Its log says `no core takes orders for us (…: invalid peer certificate: ApplicationVerificationFailure). Everything here goes on`. Its programs and disks go on. Do not run `kermanich-node new-keys` there: it does not help, and afterwards the machine cannot open the stored keys of its encrypted volumes. The way back begins with the agent of the new version: [If the machines have the version from before](../operate/restore.md#if-the-machines-have-the-version-from-before). [Repair](changes.md#machines-that-ran-on-come-back-to-a-restored-core), so upgrade before you need it.
- **After new passwords a database says `not ready`** until you sign for the old ones. It runs. [Repair](changes.md#a-database-stays-ready-while-old-passwords-wait).
- **A patch from files ignores the environment that you name**, only in an installation for tests. `kermanich patch --from <folder> --namespace <environment>` lays the patch over the target that everybody uses. Until then change single fields: `kermanich patch Service/shop env.MODE=test --namespace /test/shop-3`. To add a volume or a database of your own to one environment, we know no way in that version. [Did it happen, and the repair](changes.md#a-patch-from-files-goes-to-the-environment-that-you-name).
- **`PlanWasWrong` after a change of `extensions`** is a false alarm. [Repair](changes.md#no-false-planwaswrong-after-a-change-of-extensions).

## A deleted volume comes back, but nobody can open it

**Read in the code. Nobody has seen it happen.** It concerns a `Volume` of the class `ceph` or `aws`, and only if the secret store has lost its key. That can be so after you restored an older backup of the secrets, or after you let the last member [go on alone](../operate/lost-members.md#3-let-the-last-one-go-on-alone) with `--without-secrets`.

**When it happens.** You delete such a volume. The signature says that it can be undone for some days. But the machine throws its key away as soon as it lets go of the disk, and that was the last one. `kermanich undelete` brings the disk back, and nobody can open it.

The answer `create-empty` has a similar fault. If the disk turns up after all in that moment, it is kept, but the secret store has a new key by then, which does not fit it. Nothing says so.

**What you can do.** Copy the files to a new volume first, while the program still runs on its machine: [Set the lost secrets again](../operate/lost-members.md#set-the-lost-secrets-again). Delete the old one, or answer `create-empty`, only if you do not need its files any more. A volume whose key is in the store is not concerned.

## A backup from before the upgrade can lack secrets

**When it happens.** Only in an installation with several members, if port 8201 between them was closed at some time, also in one direction only. The version of 23 December 2026 could then make a backup without the newest secrets and without the keys of the newest encrypted volumes, and call it good. Every version since 24 December makes complete ones, but the old ones stay as they are.

**What you can do.**

- After the upgrade, look for a new backup with `kermanich backup list`.
- If you ever restore an older one, the restore lists what is missing. Read that list before you go on: [Restore](../operate/restore.md).
- Do not delete the old ones because of this. They still have everything else.

**How sure this is.** Seen on three virtual machines: a backup of the version of 23 December lacked the newest secret and the key of the newest volume.

## A program that writes a lot is ended when its `volumeGroup` lies on a file

**What you see.** `OutOfMemory`, although the program itself needs little memory. The copy starts again, or the file that it wrote is not complete.

**When it happens.** The `volumeGroup` of the machine lies on a file and not on a disk, as in a practice installation (`losetup`), and the program writes much more at once than its memory limit. In our guide a program with `64Mi` that wrote 1.6 GB did not get through in 2 of 2 runs. In the second one the log of the kernel shows that it was ended after 5 seconds; of the first one there is no such log. **We do not know the cause.** We tried to make it happen again on a small virtual machine, with a disk that stops again and again, and it did not: 0 of 84 writes of 1.5 GB with `64Mi` were ended. With a disk of its own this did not happen in our [tests on virtual machines](changes.md#programs-that-write-a-lot-to-a-volume).

**What you can do.** Use a disk or a partition of its own for `volumeGroup`. For practice, give the program more memory: with `256Mi` the same guide ran to its end.

## While a restored core waits, `node list` shows old states

**When it happens.** You have [restored the core](../operate/restore.md), and it waits for `kermanich backup release`. Until then `kermanich node list` shows the states that stood in the backup, and not what is so now. A machine that did not answer when the backup was made is still called `lost`, although it is connected. And a machine that is gone can stand there without that word.

**What you can do.** Do not decide by this list who is dead. Run `kermanich backup release` with `--why` and without `--dead`. As long as a machine does not answer, that changes nothing: it looks at the real connections and names those that do not answer.

**How sure this is.** Seen on virtual machines on 24 December 2026: a connected machine stood there as `lost` and the one that was gone as `closed`, and `backup release` named only the one that was gone. It is probably in `core` 100f41d too.

## `upgrade finish` stops at a dead machine

**When it happens.** You have [restored the core](../operate/restore.md) and have said with `kermanich backup release` that a machine is dead. It still stands in the list of the machines, and `kermanich upgrade finish` wants to reach it.

**What you see.** `m1 cannot be reached: ssh: connect to host … port 22: Connection timed out`. The installation goes on. Only what is new in the version [waits until you finish](../operate/upgrade.md#4-look-at-it-for-some-days).

**What you can do.** Take the dead machine off the list, bring the new version to the others, and then finish: [the commands](../operate/restore.md#if-the-machines-have-the-version-from-before). We have tried this only for machines that got the new agent by hand. The message advises `--without m1`. That alone did not help there: `finish` then stopped at the next machine, with `the tool of the upgrade is not there`.

**How sure this is.** Seen twice on virtual machines on 24 December 2026, after a restore. The way out was done by hand once.

## Dropping patches can block a small test environment

**Seen in a simulation, not on a machine.** It is very likely in `core` 100f41d too, the version from the night of 24 December 2026, because the code that decides it is the same.

**When it happens.** Only in an installation for tests. You lay a patch over a [test environment](../develop/test.md) that adds something, such as a volume or a database, and take it away with `kermanich patch drop`. When you do that a second time within an hour, a small environment can stop there. The rule behind it is meant for accidents: if more than a fifth of the objects are deleted within an hour, [somebody has to sign](../concepts/data.md). A larger environment gets there later. By that rule once can be enough, if one patch had added several things; we have not tried that. Patches that only change something and add nothing are not concerned.

**What you see.** `kermanich status` shows a question such as "2 of 7 objects of this target are to be deleted".

**What you can do.** Sign with `kermanich approve` and the number that `kermanich status` shows. A second question can follow the first one. A reset does not help any more at that point: the environment stays, and keeps its place in the pool, until somebody has signed.

**How to avoid it.** Between two tests use `kermanich env reset <environment>`, or give the environment back. Neither of them asks.

## `kermanich logs --follow` can leave out many lines at once

**Read in the code. Nobody has seen it happen.**

**When it happens.** The machine keeps the output of a container in files of 16 MiB. A program writes so much that a whole file fills up before `--follow` has read the one before it. Then it goes on with the newest file and leaves out the one between, and nothing says so. Rarely, a few lines at the change of a file are missing too, also when a program writes little. A slow connection makes this more likely, because `--follow` reads no faster than you receive.

**What you can do.** The lines are not lost at once: the machine keeps the last 64 MiB of each container. Read them without `--follow`. You get at most the last 100,000 lines of each copy, also if you ask for more, and with short lines that is less than what the machine keeps:

```sh skip="needs a program that writes very much"
kermanich logs Service/shop --tail 100000
```

Do not use the output of `--follow` as a complete record of a program that writes much.

## An image for one processor only, in a mixed installation

**Read in the code. Nobody has run an installation with both kinds of processors yet.**

**When it happens.** Some of your machines have x86-64 (`amd64`) and others ARM64 (`arm64`), and one of your images exists for only one of them. The core does not look into the image, so it can put a copy on a machine where it cannot run.

**What you see.** The copy does not get ready, and `kermanich why` says one of these:

- [`ImageForOtherProcessor`](faults.md): the image exists, but not for the processor of this machine.
- The program cannot be started, or ends at once each time. That is so when the image has no list of processors.

We found nothing that moves such a copy to another machine by itself.

**What you can do.** One of these:

- Build the image for both, for example with `docker buildx build --platform linux/amd64,linux/arm64`. That helps everywhere.
- Say for which one it exists. Then the core uses only machines that have it, and if none fits, the copy waits and `kermanich why` says so:

  ```yaml part
  spec:
    pod:
      processors: [amd64]
  ```

  After an upgrade it is refused until you say `kermanich upgrade finish`. This is tested without machines only. It does nothing for a `NodeService`: give the right machines a label, and name it in [`nodes.labels`](kinds/NodeService.md).

`kermanich node list` shows the processor of each machine. All this concerns your own images. For our PostgreSQL for production (planned) the core looks at the processor by itself.

## An alert after a power cut that repairs itself

**What you see.** After the power went, the log of the node agent (`journalctl -u kermanich-node`) has a line with `ALERT`, "what a cut left in the pool could not be put right" and "Device or resource busy".

**When it happens.** The power went in the moment in which a snapshot of a volume was being made. When the machine starts, the system switches the disks on and has the unfinished snapshot open for a moment, so the agent cannot remove it. We saw it in 1 of 60 power cuts of a test with a real disk.

**What you can do.** Nothing. In our test the next try of the agent removed what was left, no data was lost, and volumes and snapshots worked. If the line comes again after some minutes, something else is wrong: the text behind "could not be put right" says what.

## After `create-empty`, a second loss without a question, with Ceph or EBS

**Read in the code. Nobody has seen it happen.** It concerns a `Volume` of the class `ceph` or `aws`, and only after a person answered `create-empty`.

**When.** Three losses have to come together: the report of the machine that the new volume is ready, the machine itself, and the content of the new volume. Then an empty one can be made once more, without asking a second time. Nothing is overwritten by it: the content was gone before.

**What you can do.** After `create-empty`, wait until `kermanich get Volume/<name>` says `ready` before you bring your data back. Never remove an image or a disk of kermanich by hand.
