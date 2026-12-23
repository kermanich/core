# Upgrade, and back

A new release comes onto all machines, one after the other. Programs go on and are not started again. Until you say that it is good, one command leads back.

**Today you bring the folder with the programs yourself**, because no release is published yet (planned). Once there is one, `kermanich upgrade --check` says whether there is something newer, and `kermanich upgrade` without `--from` fetches it and checks its signature. That was tried on an installation of one machine, with releases that we made for the test. On several machines only the way with a folder was tried.

## 1. Before

```sh skip="needs two releases. The test of upgrades does this on three machines"
kermanich doctor
kermanich backup now
```

`doctor` should find nothing. `backup now` runs on the member that leads. **The backup matters**: OpenBao does not go back to an older version, so if a release brings a new one, only the backup leads all the way back.

Read [What changes when you apply again](../reference/changes.md). An upgrade changes nothing about what runs, but the new release may refuse files that the old one took.

From the machine where you start, SSH has to reach every other one as root, without a question. With `--user <name>` another user will do, if they may use `sudo` without a password.

## 2. See what would happen

```sh skip="needs two releases. The test of upgrades does this on three machines"
/root/new/kermanich upgrade --from /root/new --plan
```

Use the `kermanich` of the new release. If you have machines of both kinds, x86-64 and ARM64, give `--from` twice.

It compares every program with the list in `manifest.json` and shows all steps. Only the next release is possible: never leave one out.

## 3. Do it

```sh skip="needs two releases. The test of upgrades does this on three machines"
/root/new/kermanich upgrade --from /root/new
```

Members come first, one by one, and the one that leads is the last. Then the other machines. After each step it waits until everything is well again.

**If something is not well within 5 minutes, it stops**, says on which machine and why, and touches nothing else. Then:

- repair what it says, and run the same command again. It goes on where it was, or
- go back.

A machine that is off can be left out: `--without <machine>`. It needs the upgrade before you finish.

With one member the core is away for some seconds. Programs do not notice.

## 4. Look at it for some days

`kermanich status`, `kermanich alert`, and your own numbers. New things of the release may be refused until you finish.

## 5a. Go back

```sh skip="needs two releases. The test of upgrades does this on three machines"
kermanich upgrade back
```

**If the upgrade stopped half-way**, take the program from the new folder: `/root/new/kermanich upgrade back`. The machine where you are can still have the old one. The same if your installation [began without `--address`](../reference/changes.md#before-the-upgrade-did-the-installation-begin-without-address).

Every machine gets the programs from before, and programs of yours go on here too. OpenBao stays at its new version.

## 5b. Or finish

```sh skip="needs two releases. The test of upgrades does this on three machines"
kermanich upgrade finish
```

> **After that there is no way back** except the backup. From now on the store may hold things that the old release cannot read.

It is refused as long as one machine still has the programs from before, and names that machine. Do not wait for months: the next upgrade needs this one to be finished.
