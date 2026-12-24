# Known faults

What is wrong in this release, how often it happens, and what you can do until it is repaired. What does not exist yet is another list: [Before real users come](../operate/go-live.md#what-does-not-exist-yet). Did you look for an entry that stood here before? What became of it is in [What changes](changes.md).

## Somebody who is blocked still gets in with their key

**What you see.** Nothing, and that is the danger. `kermanich person block ann` says that it worked, and Ann is signed out of the console. But if somebody ever ran `kermanich key add ann …`, Ann still gets in with that key from their own computer, with every role that was given to `ann`. An `owner` can even lift the block that way. The same holds for a login of the name `ann` on a member.

**When it happens.** Always, if the person has a key. `person block` ends only what came through your sign-in provider. A role that was given to a group of the provider does not count for a key.

`kermanich person remove ann` does not take the keys away either, and does not say that there are some. It only wants the roles gone first. Without a role the key may do nothing. **But if you later give a role to somebody else with the name `ann`, the old key has it too.**

**What you can do.** Now, for everybody whom you have blocked or removed:

1. `kermanich key list` shows every key, with the name of its person. Take each one away that should be gone: `kermanich key remove <fingerprint>`. What is open with it ends within some seconds.
2. `kermanich role list` shows the roles. Take them away: `kermanich role revoke ann -n <namespace>`, once for each namespace in the list.
3. Close their logins on the members.

For the next time: [When somebody leaves](../operate/people.md#when-somebody-leaves) has the whole order. Look at `kermanich key list` also before you give a role to a new person.

**How sure this is.** Shown in a test without machines: the blocked key with its role, the block that its owner lifts, the login on a member, and the new person with the old name. That what is open ends was read in the code. The version published on 23 December does the same, by its code.

## The first role stops internal names and cloud accounts

**What you see.** You gave the first role with `kermanich role grant`, or the first share with `kermanich share`. After that programs do not find a name of a `Domain` any more, or nothing is changed in the account of a cloud, although `target.yaml` says `manage: true`. For an object in the cloud `kermanich why` then says that the target only observes, and advises `manage: true`. That advice is wrong here: the share is missing. `kermanich status aws` goes on saying that the account is managed.

**When it happens.** From the first role or share on, every namespace but `/` needs a share for each zone and each account that it uses, also for those that it had before. That is meant to keep teams apart, but no command warns you.

**What you can do.** Give the missing shares: [Before the first role](../operate/people.md#before-the-first-role) has the commands, and what to do before you begin with roles. Nothing is deleted meanwhile.

**How sure this is.** Read in the code, and a test without machines shows that a name without a share is refused. That names and accounts which are in use stop was not run on machines.

## A deleted volume comes back, but nobody can open it

**Read in the code. Nobody has seen it happen.** It concerns a `Volume` of the class `ceph` or `aws`, and only if the secret store has lost its key. That can be so after you restored an older backup of the secrets, or after you let the last member [go on alone](../operate/lost-members.md#3-let-the-last-one-go-on-alone) with `--without-secrets`.

**When it happens.** You delete such a volume. The signature says that it can be undone for some days. But the machine throws its key away as soon as it lets go of the disk, and that was the last one. `kermanich undelete` brings the disk back, and nobody can open it.

The answer `create-empty` has a similar fault. If the disk turns up after all in that moment, it is kept, but the secret store has a new key by then, which does not fit it. Nothing says so.

**What you can do.** Copy the files to a new volume first, while the program still runs on its machine: [Set the lost secrets again](../operate/lost-members.md#set-the-lost-secrets-again). Delete the old one, or answer `create-empty`, only if you do not need its files any more. A volume whose key is in the store is not concerned.

## After new passwords a database waits for your signature

**What you see.** After `kermanich operate Postgres/<name> rotate`, `kermanich get` says `not ready` and names a `Secret` that waits for a signature. After 15 minutes an [alert](../alerts/not-ready.md) can say it too.

**What it means.** The database runs, no row is lost, and the programs have the new passwords. But until you have signed, further changes wait too: a new extension, or another `rotate`. A program that you add to `access` gets its login all the same, and the database can be deleted.

**When it happens.** The old passwords are deleted at the end, and many deletes in a short time need a signature. In a small target that can be the first time already: [New passwords](../develop/database.md#new-passwords).

**What you can do.** Sign for the old passwords, and only for those: [the same page](../develop/database.md#new-passwords) says which ones they are. `kermanich status` names each one with its command. After that the changes go on by themselves. Do not wait instead: it does not end by itself.

**How sure this is.** Seen on virtual machines: it says `not ready`, and within two minutes after the signatures it was ready. In a simulation the questions still waited two hours later. What waits for a database with `class: dev`, and what does not, was read in the code. So was the alert.

## `PlanWasWrong` after a change of `extensions`

**What you see.** You changed the list `extensions` of a `Postgres` that already runs. Then its condition `PlanWasWrong` says "the plan promised […] for `spec.extensions`, and it is {…}", and asks you to report it.

**What it means.** Nothing. It is a false alarm: kermanich compares a list of names with a list of names and versions. The extension is installed, and the database is well.

**What you can do.** Nothing, and you need not report it. The condition goes with the next change of the object. If that is a change of `extensions` again, it comes back.

**How sure this is.** Seen on virtual machines when the first extension was added. That every other change of the list does the same was read in the code. The version before this one has the same fault, also by its code.

## A backup from before the upgrade can lack secrets

**When it happens.** Only in an installation with several members, if port 8201 between them was closed at some time, also in one direction only. The version before this one could then make a backup without the newest secrets and without the keys of the newest encrypted volumes, and call it good. This version makes complete ones, but the old ones stay as they are.

**What you can do.**

- After the upgrade, look for a new backup with `kermanich backup list`.
- If you ever restore an older one, the restore lists what is missing. Read that list before you go on: [Restore](../operate/restore.md).
- Do not delete the old ones because of this. They still have everything else.

**How sure this is.** Seen on three virtual machines: a backup of the version before lacked the newest secret and the key of the newest volume.

## After a restore, a change of a volume can wait for ever

**When it happens.** You restored the installation from a backup, a machine with volumes ran on meanwhile, and it belongs to the restored installation. It concerns only volumes that were changed after that backup was made: a new size, another rule for snapshots, a snapshot by hand, a move, or a deletion that was undone. Machines that were installed anew are not concerned.

**Why.** Each order for a volume has a number. The machine knows a later one than the restored core. So it passes over the orders of the core, and the core passes over its answers.

**What you see.** At first nothing: the volume counts as ready, the program goes on, and its files are there. But the next change of that volume does not come, for example a new size. `kermanich why Volume/<name>` goes on saying that the node or the machine is working on the disk or the image. `kermanich status` can add `nothing to do: it goes on by itself`. **That is wrong here:** it does not. With `class: ceph` or `aws` a disk that should go to another machine stays at "is being unmounted". After 15 minutes the [alert](../alerts/not-ready.md) `ready:…` can come. Nothing names the cause.

**What you can do.** We have tried no way out by hand. If you can, wait with the change for the next version. And in this state:

- **Look twice before you sign for the deletion of a volume.** If it was in the trash at the time of the backup and you brought it back later, the restored core can ask for that signature again. Without a signature nothing is deleted.
- Do not call a machine that runs dead, only to get a volume moving.

**How sure this is.** Read in the code. With simulated machines we saw that such a volume counts as ready and that nobody is asked. There a new size for a volume on the disk of its machine had not come after 5 minutes either, and `status` said the wrong words. For `class: ceph` and `aws` it was only read. Nobody has seen it on real machines. The version before this one has the same fault, also by its code.

## A program that writes a lot is ended when its `volumeGroup` lies on a file

**What you see.** `OutOfMemory`, although the program itself needs little memory. The copy starts again, or the file that it wrote is not complete.

**When it happens.** The `volumeGroup` of the machine lies on a file and not on a disk, as in a practice installation (`losetup`), and the program writes much more at once than its memory limit. In our guide a program with `64Mi` that wrote 1.6 GB did not get through in 2 of 2 runs. In the second one the log of the kernel shows that it was ended after 5 seconds; of the first one there is no such log. **We do not know the cause.** We tried to make it happen again on a small virtual machine, with a disk that stops again and again, and it did not: 0 of 84 writes of 1.5 GB with `64Mi` were ended. With a disk of its own this did not happen in our [tests on virtual machines](changes.md#programs-that-write-a-lot-to-a-volume).

**What you can do.** Use a disk or a partition of its own for `volumeGroup`. For practice, give the program more memory: with `256Mi` the same guide ran to its end.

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
