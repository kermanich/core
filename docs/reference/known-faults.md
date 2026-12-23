# Known faults

What is wrong in this release, how often it happens, and what you can do until it is repaired. What does not exist yet is another list: [Before real users come](../operate/go-live.md#what-does-not-exist-yet).

## A second change of a `Service` does not come for half an hour

**What you see.** The first change came quickly. You change the same `Service` again, and the new version does not start. `kermanich why` says `everything is as described`. If the change comes from a commit, nothing else tells you. `kermanich patch` ends after 10 minutes with `the change is written, but does not serve yet`, and `0 of 3 copies run as asked, and 3 of the version before still run`.

**Why.** The wait is wanted, only the words are missing. A new version is [watched for 30 minutes](../concepts/rollouts.md#the-course) after it runs everywhere, and the next one begins only after that. `rollout.watch` in the file sets another time.

**What it means.** Nothing is lost. The version before goes on serving, and the new one comes by itself when the watch has ended.

**What you can do.**

- Wait. That is right for real users.
- **The version that runs now is good, and you do not want to wait:** end its watch. The next one then begins.

  ```sh skip="only for an installation in this state"
  kermanich rollout skip Service/web --reason "I have looked at it"
  ```

  From then on the version that runs now counts as `stable`. If a later one fails, kermanich goes back to this one.
- **The version that runs now is bad:** do not use `skip`. `kermanich rollout back Service/web` goes back to the last version that was `stable`, and the newest one follows after that.
- While you try things out, set shorter times in the file, as our guides do:

  ```yaml part
  spec:
    rollout: {firstCopyFor: 5s, watch: 30s}
  ```

**How sure this is.** The wait, the message of `patch` and the wrong words of `why` were seen on four virtual machines with this release on 23 December 2026. After `rollout skip` the first new copy started within 16 seconds. We did not watch the rest of that change. What counts as `stable` afterwards, and what `rollout back` does here, comes from the code.

## A backup of the installation may lack the newest secrets, or fail, on several machines

Only with several members. OpenBao keeps the secrets, and it is active on one member. The core leads on one member too, and that can be another one. That is normal after an upgrade or a restart. The backup takes the secrets from the OpenBao on the machine where the core leads.

**When secrets are missing.** It was seen when these three came together:

- The core leads on a member where OpenBao is not active.
- Nobody reaches port 8201 of that member, but it reaches the others itself. A firewall on that one machine is enough for this.
- A secret or an encrypted volume was made after the port was closed.

**What you see then.** Nothing. `kermanich backup now` ends without an error and says `read back and equal`, and the backup stands in the list. In our test the newest secret and the key of the newest encrypted volume were not in it. After a restore from such a backup, programs that need that secret do not start, and that volume stays closed.

**When it fails instead.** Then no backup is made. `kermanich backup now` ends with an error. The backups that run by themselves fail too, and you hear of it only if you have [alerts](../alerts/backup.md) set up:

- With `sys/storage/raft/snapshot: no reason given (307)`, also when all members are connected, above all for the very first backup on a member. Make it again. In our last test the next one worked 4 seconds later. Without you the next try comes after 15 minutes.
- With port 8201 closed in both directions, either with the same words or with `OpenBao does not answer: no answer within 20 s`. The full disk that this message speaks of need not be the reason. No backup is made until the port is open.

**Are you in this case?**

- **Port 8201/tcp has always been open between all members, in both directions:** then you have nothing to do. In our tests nothing was missing then, also with the core and OpenBao on different members. What we have not tried stands at the end of this entry.
- **It is or was closed, or you do not know:** steps 1 and 2 below show where the two are, and they change nothing. If the core leads where OpenBao is active, the next backup is not concerned. That says nothing about the backups from before.

**What you can do.** Open the port, and make a new backup on a member where both are together. These steps are for an installation **with three members**. Do them when nobody else works on the machines.

1. See on which member the core leads. All three have to say `up to date`. If one does not, stop here and repair that first:

   ```sh skip="only for an installation with several members in this state"
   kermanich member list
   ```

2. Find the member where OpenBao is active. Look at the line `OpenBao` on each of them. The one that says only `unlocked` is it. The others say `unlocked, and another member leads`:

   ```sh skip="only for an installation with several members in this state"
   sudo kermanich doctor
   ```

   `doctor` does not tell you that an OpenBao is cut off from the others. So if the two are different members, look at the firewall of every member, above all of the one where the core leads. Port 8201/tcp has to be open between all members, in both directions, as in [Ports and addresses](ports.md). Open it first, and then go on.
3. If both are the same member, go on with step 4. If not, bring the lead of the core to the member where OpenBao is active. The **third** member is the one where neither of them leads. Stop only the core there, and wait 10 seconds:

   ```sh skip="only for an installation with several members in this state"
   sudo systemctl stop kermanich-core
   sleep 10
   ```

   Then on the member **where the core leads**:

   ```sh skip="only for an installation with several members in this state"
   sudo kermanich member hand-over
   ```

   Then on the third member again, **also if something went wrong before**:

   ```sh skip="only for an installation with several members in this state"
   sudo systemctl start kermanich-core
   ```

   `kermanich member list` has to say `leads` at the member where OpenBao is active. While the third core is stopped, both others are needed. If one of them fails in these seconds, your programs go on, but nothing is deployed or moved until one is back. Never stop two of the three cores.
4. On the member where the core leads now, look with `sudo kermanich doctor` that OpenBao is still active there: only `unlocked`. If not, begin again with step 1. Then make the backup there, and look that the new one stands in the list:

   ```sh skip="only for an installation with several members in this state"
   sudo kermanich backup now
   kermanich backup list
   ```

Do not simply start the leading core anew until it fits. The lead can go to and fro between the same two members and never reach the third.

**If you cannot bring them together,** for example with five members, where nobody has tried this: open port 8201/tcp between all members in both directions. The backups go on every 15 minutes if something changed. Right after the port was opened, a backup can still lack something: we have not tried how long the OpenBao that was cut off needs to catch up. So keep a copy of every value that you stored yourself with `kermanich secret set` in another safe place, such as the password manager of your company, until this is repaired. Secrets that kermanich generated, and the keys of encrypted volumes, cannot be kept that way.

**Backups from the time when the port was closed** may lack secrets, and this release cannot tell you which. Do not delete them because of this, and make a new one with the steps above. The list also shows how old the last one is, and [an alert](../alerts/backup.md) tells you when it gets too old, if you have alerts set up. Neither of them notices that secrets are missing.

**How sure this is.** All backups were made with this release, on virtual machines with three members. On 23 December 2026 the ones below were restored on empty machines. That was done with the programs of the version after this one, because only they name what is missing. One of the good ones was restored with this release too.

- **Closed one way:** one backup, made while the core led on the member that was cut off. `kermanich backup now` ended without an error, and the newest secret and the key of the newest encrypted volume were not in it.
- **All connected, the core and OpenBao on different members:** 9 tries, each soon after a new secret and a new encrypted volume, and three of them as soon as the lead had moved. The first one ended with (307) and made no file. The other 8 had every secret and every key that they name.
- **Closed in both directions:** every try ended with an error.
- **The way out:** a backup from the member where both were together had them all too, while the port of another member was still closed one way. The four steps were done once from the first to the last, with the port open. Bringing the lead over was also done by hand, 6 of 6 times, in every direction, 11 to 12 seconds each. Starting the leading core anew instead: 14 times in a row, and the lead never came to the third member.
- **Not tried:** an OpenBao that is behind for another reason, such as a slow network, or a member that was off for a long time. The backup takes what the OpenBao beside the core has.

## Two installations with one place for backups

**When it happens.** You restored an installation from its backups, the old one still runs, and then you gave the new one the same place with `kermanich backup setup`. This can happen in a drill. Both have the same name, so both write into the same folder, and the command does not warn you.

**What it means.** Each of the two takes everything in that folder for its own.

- **Backups go too early.** Before each new backup the old ones are thinned out: the last two days and the 10 newest stay, then one a day for 35 days, then one a month for a year. It does not matter which of the two made them. So of a day that both worked on, only one backup is left in the end, and it can be the one of the drill.
- **A later restore can take the wrong one.** Without `--backup` it takes the newest, whoever made it. Or it refuses and says `a clock was wrong once`, although no clock was wrong.

**What you can do.**

- **Always give a restored installation a new place,** such as another prefix in the same bucket.
- **You have set up the old place already:** do this at once on every member of the restored installation, first on the one that leads. The recovery key stays the same.

  ```sh skip="needs two installations with one place"
  sudo kermanich backup setup --to <new place>
  ```

  For a bucket add `--region`, `--endpoint` and `--credentials` as you did the first time.
- Then look at what is left in the old place, on a member of the old installation: `kermanich backup list`. With the recovery key, `sudo kermanich backup check <name>` says from which member and moment a backup is.
- What was removed is gone, unless the bucket keeps old versions. If the login cannot delete, as [we advise](../operate/backup.md#1-choose-a-place), nothing was removed.
- **Is the old installation gone for good?** Then nothing is wrong with the old place.

**How sure this is.** Read in the code. Nobody has run it with two installations.

## The first role stops internal names and cloud accounts

**What you see.** You gave the first role with `kermanich role grant`, or the first share with `kermanich share`. After that programs do not find a name of a `Domain` any more, or nothing is changed in the account of a cloud, although `target.yaml` says `manage: true`.

**When it happens.** From the first role or share on, every namespace but `/` needs a share for each zone and each account that it uses, also for those that it had before. That is meant to keep teams apart, but no command warns you.

**What you can do.** Give the missing shares: [Before the first role](../operate/people.md#before-the-first-role) has the commands, and what to do before you begin with roles. Nothing is deleted meanwhile.

**How sure this is.** Read in the code, and a test without machines shows that a name without a share is refused. That names and accounts which are in use stop was not run on machines.

## A program that writes a lot is ended when its `volumeGroup` lies on a file

**What you see.** `OutOfMemory`, although the program itself needs little memory. The copy starts again, or the file that it wrote is not complete.

**When it happens.** The `volumeGroup` of the machine lies on a file and not on a disk, as in a practice installation (`losetup`), and the program writes much more at once than its memory limit. In our guide a program with `64Mi` that wrote 1.6 GB did not get through in 2 of 2 runs. In the second one the log of the kernel shows that it was ended after 5 seconds; of the first one there is no such log. The cause is being looked at. With a disk of its own this did not happen in our [tests on virtual machines](changes.md#programs-that-write-a-lot-to-a-volume).

**What you can do.** Use a disk or a partition of its own for `volumeGroup`. For practice, give the program more memory: with `256Mi` the same guide ran to its end.

## After a dead disk, `create-empty` does nothing

**What you see.** The disk for volumes of a machine has died, the machine itself lives, and a new disk is in. You answer the question about a `Volume` with `create-empty`. The answer is noted, and at once the same question is there again. The program goes on waiting with `VolumeMissing`.

**When it happens.** Only if the machine is the same as before. If the whole machine is dead and the volume begins elsewhere, the answer works.

**Why.** The agent of the machine remembers that this volume once had data, and so it makes no empty one. It does not hear that a person has decided.

<!-- given stop start -->

<!-- test m3
set -e
truncate -s 2G /var/lib/old.img
vgcreate data "$(losetup --find --show /var/lib/old.img)"
grep -q volumeGroup /etc/kermanich/node.yaml 2>/dev/null || echo 'volumeGroup: data' >> /etc/kermanich/node.yaml
systemctl restart kermanich-node
-->

<!-- test m1
set -e
mkdir -p /root/fault/targets/home
printf 'target: %s\ninstallation: home\nnamespace: /fault\n' "$(kermanich id)" > /root/fault/targets/home/target.yaml
cat > /root/fault/targets/home/volume.yaml <<'Y'
kind: Volume
name: keep
spec: {size: 200Mi}
Y
cat > /root/fault/targets/home/keep.yaml <<'Y'
kind: Service
name: keep
spec:
  copies: 1
  oneVersionOnly: true
  pod:
    containers:
      main:
        image: docker.io/library/busybox@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
        command: [sleep, "1000000"]
        user: 1000
        resources: {cpu: 50m, memory: 64Mi}
  uses:
    - {ref: Volume/keep, at: /data}
Y
cat > /root/fault/targets/home/other.yaml <<'Y'
kind: Service
name: other
spec:
  copies: 1
  pod:
    containers:
      main:
        image: docker.io/library/busybox@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
        command: [sleep, "7654321"]
        user: 1000
        resources: {cpu: 50m, memory: 64Mi}
Y
kermanich node close m1 --why "the disk of this test belongs on m3"
kermanich node close m2 --why "the disk of this test belongs on m3"
kermanich apply /root/fault/targets/home
-->

<!-- test m1 until=5m
kermanich get Service/keep -n /fault
---
Service/keep in /fault: ready
…
-->

<!-- test m1
kermanich exec Service/keep -n /fault -- sh -c 'echo old > /data/old; sync; ls /data/old'
echo "volume keep in /fault"
kermanich get Volume/keep -n /fault -o json | grep '^  "id"'
---
/data/old
volume <name> in <namespace>
  "id": "<id>",
-->

<!-- test m3
lvs -a --noheadings -o vg_name,lv_name | grep <id>
---
  data…vol-<id>…
-->

<!-- test host
<stop>-m3
-->

<!-- test host
<start>-m3
-->

<!-- test m3
truncate -s 3G /var/lib/new.img
vgcreate data "$(losetup --find --show /var/lib/new.img)" > /dev/null
systemctl restart kermanich-node
-->

<!-- test m1 until=5m
kermanich status
---
…
Volume/keep in /fault: DataMissing waits for a person
…
kermanich answer <question>
…
-->

<!-- test m1
kermanich answer <question> create-empty > /dev/null
sleep 20
kermanich status
---
…
Volume/keep in /fault: DataMissing waits for a person
…
-->

<!-- test m3 until=3m
echo "process $(pgrep -f 'sleep 7654321' | head -1)."
---
process <process>.
-->

**Which versions.** This one. The version published in the morning of 2026-12-22 has the same lines in its code, so it most likely has the fault too. Nobody has tried it there.

**What you can do.** Wait for the repair if you can: nothing gets worse meanwhile, the program only stands still. If you cannot wait, let the agent forget this one volume.

> **This is dangerous on the wrong volume.** The note that you take away is what keeps kermanich from making an empty disk where data was. These steps were run once, from the first to the last, on virtual machines on 2026-12-22. The volume came back empty, and another program on the machine went on without a restart. While the volume was still there, the check in step 3 printed its line.

1. **Be certain that the old disk is really gone**, and not only unplugged or slow. If there is a chance that it can be read, stop here. The new volume is **empty**. Your data comes from your own backup, or from the other copies if the program keeps some: [the table](../operate/dead-machine.md#4-decide-about-the-disks).
2. **Find the ID of exactly this volume.** It is the line `id`, and not the one at `target`:

   ```sh m1
   kermanich get Volume/<name> -n <namespace> -o json
   ```

   ```out
   …
     "id": "<id>",
   …
   ```

3. **On the machine with the new disk, here `m3`, look whether anything of it is there.** This must print nothing. If it prints a line, stop: the disk is there, and this is another fault. It also prints one if the old disk is plugged in again beside the new one, with the same name of the group. That was tried once.

   ```sh m3 code=1
   lvs -a --noheadings -o vg_name,lv_name | grep <id>
   ```

4. **Take away the note of this one volume.** Never the whole folder. Move it, do not delete it:

   ```sh m3
   systemctl stop kermanich-node
   mv /var/lib/kermanich-node/volumes/<id> /root/
   systemctl start kermanich-node
   ```

   While the agent is stopped, the programs on the machine go on. Their health checks pause, and nothing new starts there. Do not leave it stopped: after 30 seconds the machine can count as lost ([what happens when a part is away](../concepts/parts.md)).
5. The volume is made now, and the program starts. In our run no second answer was needed. If the question is still there after some minutes, answer `create-empty` once more. Then bring your data back.

<!-- test m1 until=5m
kermanich get Service/keep -n /fault
---
Service/keep in /fault: ready
…
-->

<!-- test m1
kermanich exec Service/keep -n /fault -- sh -c '[ -e /data/old ] && echo "the old data" || echo empty'
kermanich get Volume/keep -n /fault -o json | grep '^  "id"'
---
empty
  "id": "<id>",
-->

<!-- test m3
echo "process $(pgrep -f 'sleep 7654321' | head -1)."
lvs -a --noheadings -o vg_name,lv_name | grep <id>
---
process <process>.
  data…vol-<id>…
-->

## Two members are up, and nobody leads

**Two rules that avoid it.** Keep both:

- Before `kermanich member retire`, look at `kermanich member list`. Every other member that votes has to say `up to date`. Take nobody out while one of them is `not heard`, `silent for … s` or behind. Bring that one back first. If it is gone for good, take out that one, and not a healthy one.
- After a member has joined, wait at least a minute before you take another one out. The new one gets its vote in OpenBao, which keeps the secrets, only about 10 seconds after it joined. `kermanich member list` does not show that: it can say `up to date` before, and `retire` does not check it.

**When it happens.** Members trust only those that they know. For example `m1`, `m2` and `m3` vote:

1. `m3` is off.
2. Somebody adds `m4` and takes out `m2`. This release takes `m2` out all the same, and `m3` does not hear of it. The command can end with a fault of OpenBao and `m2` be out already, so look at `kermanich member list`. From then on it can be that no secret can be stored, although all else works. That happens when `m4` had no vote in OpenBao yet.
3. `m1` is lost, and `m3` comes back.

Now `m3` and `m4` are enough to go on, but `m3` does not know `m4` and refuses it.

**What you see.** Two of three members run, and still every change is refused, and it does not end by itself. `kermanich status` is no help here: it can say `more than half of the members are missing`, although enough of them run, or `the core did not answer`. Programs go on, but nobody replaces one that fails.

**What you can do.**

- **Bring `m1` back.** That is by far the best way: then all goes on by itself, and nothing is lost.
- **Only if `m1` never comes back:** let `m4` go on alone, the one that `m3` does not know. It has every change that the core confirmed. About secrets see below. Be sure that it is this case: `m4` joined while `m3` was off. If not, stop here. Then switch `m3` off for good, as in [Members are lost](../operate/lost-members.md#2-take-the-power-of-the-others-away-for-good), and follow that page from there to its step 6, with `m4` as the last member. `kermanich member alone` refuses as long as the core of `m3` still answers. `m3` is lost too then, and has to be installed anew.
- **But first keep the disks of `m3`, and of `m1` if you have them. Wipe nothing yet.** In two test runs `m4` had the secrets from before, but there it had caught up. One that is further behind can lack some, and that was not tried. Wait until your programs have been started again on `m4` and work with their secrets, and encrypted volumes open. If secrets are missing, those disks and a [backup of the installation](../operate/backup.md) are the places where they still are.

**How sure this is.** Seen on five virtual machines with this release, four times: the member was taken out while another one was off, and then nobody led for 90 seconds. `kermanich member alone` was refused while the core of the other member ran. After that core was stopped, the last one led within 8 seconds, the last order was there, and in the three runs where we tried it a new secret could be stored again.

Secrets from before: in two runs on 23 December 2026 three of them could be read afterwards, by a program that had never run there. The last one was stored seconds before `retire`. In one of the two an encrypted volume opened after a restart of its machine, with what was on it. In both, the member that went on alone had joined 3 seconds before `retire` and not quite 3 minutes before `member alone`, and it had caught up.

That all goes on by itself when `m1` comes back was shown only with simulated machines, 5 of 5 times.

## `kermanich status` does not answer after the machine that led went off

**What you see.** `kermanich status` ends with `the core did not answer within 1.8 s`, again and again, and sends you to the log of `kermanich-core`. But that core runs: `kermanich member list` on the same machine answers.

**When it happens.** The machine that led is switched off, and nobody can take its place, because too few of the members are left, or because [they do not know each other](#two-members-are-up-and-nobody-leads). The core goes on trying to reach that machine, and `status` does not wait so long. It is not so every time.

**What it means.** This fault breaks nothing. Programs that run go on. But what is behind it is serious: nobody leads, so nothing can be changed, and nobody replaces a program that fails.

**What you can do.**

- Look who is there. This answers on each member that still runs:

  ```sh skip="only for an installation in this state"
  kermanich member list
  ```

  A member that is away says `silent for … s` or `not heard`.
- **Bring a member back,** best the one that led. When more than half of them see each other again, all goes on by itself, and `status` answers.
- Only if they never come back: [Members are lost](../operate/lost-members.md). Read all of its steps before you begin.
- You need not start the core anew because of this message.

**How sure this is.** Seen on virtual machines with this release on 23 December 2026, in three of three runs. Two members ran, the one that had led was off, and nobody could lead. `status` failed on both of them in two runs, and on one of them in the third. `member list` answered each time.

## A member that was taken out leads on, without a vote

**What you see.** `kermanich member list` still shows a member that you took out, and it leads. A machine that you make a member after that stays at `catches up` and never gets a vote.

**When it happens.** You take a member out with `kermanich member retire`, and the lead goes to exactly this one in the middle of it. Orders and answers go on, and nothing is lost. But the list shows more members than vote: of five only three do, so only **one** more may fail, and not two.

**What you can do.** Give the lead away. On the member that leads:

```sh skip="only for an installation that has this fault"
sudo kermanich member hand-over
kermanich member list
```

Another member has to lead now. The one that you took out is still in the list, and it can get its vote again by itself. So take it out once more, with its own name in place of `m3`:

```sh skip="only for an installation that has this fault"
sudo kermanich member retire m3
```

If that is refused with `4 voting members would remain`, [add another member](../operate/add-machine.md#make-it-a-member-and-back) first, and then repeat it.

**How sure this is.** The way out ran on five virtual machines with this release on 23 December 2026. The state was set by hand there: it did not come about by itself in 44 tries. That `member retire` can lead to it comes from the code and from simulated machines.

- **With four members:** the one without a vote led for a minute and took orders. After `member hand-over` another one led at once. The one before was still in the list, without a vote.
- **With five members, of which three voted:** 3 seconds after `member hand-over` all five voted, also the one that had led without a vote. To take one out then was refused with `4 voting members would remain`.
- **Not tried on machines:** to repeat `member retire` with four members, or after another member was added. That it works then comes from the code.

## The last `dev` database of a namespace is not deleted

**What you see.** You took a `Postgres` with `class: dev` out of your files and signed for it. It stays at `retiring`, and `kermanich why` says `cannot find out how it is: error connecting to server` and `nothing to do: it is tried again`. **The second sentence is wrong here:** it does not end by itself. In our test it was still there after 10 minutes.

**Nothing is lost by it.** The server runs on, and what you wanted to delete is still there.

**When it happens.** All of this together:

- The installation has several machines, and [namespaces are closed for each other](../concepts/network.md). A new installation begins that way.
- The database runs on another machine than the core that leads.
- It is the last `dev` database of its namespace. With another one in the same namespace the deletion took 4 seconds.

**What you can do.** One of these two:

- **Put another small `Postgres` with `class: dev` into the same namespace** and apply. Both use the same server, and the core reaches it again. The old database was gone after 56 seconds. But the new one has to stay: when you delete it as the last one, it can hang in the same way.
- **Let the machine of the database lead.** This needs three members. With two, the command says `no other member could take over`.
  1. `kermanich get Service/pg18 -n <namespace>` shows the machine in the table `copies`, under `NODE`. `kermanich member list` shows who leads, and all three have to say `up to date`.
  2. On the member that leads: `sudo kermanich member hand-over`. If the machine of the database leads now, you are done: the database was gone 1 second later.
  3. If another one leads, do not simply repeat it. The lead can go to and fro between the same two members. Stop the core on the member that neither leads nor has the database, hand over again, and start that core again: the commands are in [step 3 here](#a-backup-of-the-installation-may-lack-the-newest-secrets-or-fail-on-several-machines). Never stop two of the three cores.

**How sure this is.** Seen on virtual machines with this release on 23 December 2026: the fault with two and with three members, and both ways out with three, once each. Not tried:

- The second database with only two members. That it works there too comes from the code.
- Step 3 together with such a database. It brought the lead to the right member in 6 of 6 tries for another reason.

## A `Volume` with `class: aws` waits for ever on the first machines

**What you see.** The volume is not ready, and `kermanich why` says of each machine that it `has no label ec2-instance`.

**When it happens.** Every machine that is there also has a core, such as the three first machines of an installation in AWS. AWS does not let kermanich give disks to these machines, on purpose.

**What you can do.** **Do not set that label on them.** It does not help: AWS then refuses with `not authorized to perform: ec2:AttachVolume`. Instead, one of these:

- Add a [NodeGroup](kinds/NodeGroup.md). Its machines can have such disks. For a program that shall go on elsewhere with its disk, it needs two machines in one zone.
- Leave `class: aws` out. Then the disk is on the machine of its program, and stays there.

**How sure this is.** Seen with a simulated AWS, not in a real account. That it waits for ever was read in the code of this release, and not shown. Nobody has tried the ways out in a real account.

## In AWS a good disk is called worn

**What you see.** An alert `hardware:<machine>/disk-<disk>/worn` with the words `0 % of its spare room is left`, and the advice to replace the disk.

**When it happens.** With disks of EBS. They know nothing of spare room and report 0 % with a limit of 0 %.

**What you can do.**

- Do not replace the disk because of these words. With the words `… % of its life is used` the alert comes from another number, and this fault is not about it.
- **If your [Upkeep](kinds/Upkeep.md) has `health: {drain: {disk: worn}}`, change it to `disk: failing` now.** With `worn` the programs of such a machine are moved away. There is one `Upkeep` for the whole installation, so this holds for your other machines too: from then on, look at their alerts `worn` yourself.
- Take the alerts `failing` and `errors` seriously, in AWS too. They do not come from the spare room.

**How sure this is.** Seen with a simulated disk that answers in the same way, and read in the code. Nobody has run it in a real account.

## After `create-empty`, a second loss without a question, with Ceph or EBS

**Read in the code. Nobody has seen it happen.** It concerns a `Volume` of the class `ceph` or `aws`, and only after a person answered `create-empty`. Volumes on the disks of the machine itself are not affected, and neither is a volume that was just created for the first time.

**What can happen.** The program loses what it has written since that answer, and starts on an empty volume again, although a person should have been asked a second time. kermanich deletes nothing by it: the content was gone before.

**When.** All of this has to come together:

1. You answered `create-empty`, and programs were waiting for the volume. They can write as soon as the machine has made it.
2. The report of the machine that the volume is ready never arrives, for example because the machine is lost in that moment. The same if the store of kermanich is restored from a backup of just that moment.
3. The image or the disk loses its content once more, by something outside of kermanich.
4. After that the volume gets a new order: its `size` changes, it moves to another machine, or, with `ceph`, you answer `look-again`.

**What you can do.**

- After `create-empty`, wait until the volume is ready before you bring your data back, change its size or move its program. From then on you are asked again:

  ```sh skip="only looks at a volume of yours"
  kermanich get Volume/<name> -n <namespace>
  ```

- Never remove an image or a disk of kermanich by hand. If a volume is no longer needed, take it out of its target.
