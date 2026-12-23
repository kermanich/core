# Known faults

What is wrong in this release, how often it happens, and what you can do until it is repaired. What does not exist yet is another list: [Before real users come](../operate/go-live.md#what-does-not-exist-yet).

## A backup of the installation may lack the newest secrets, or fail, on several machines

**When it happens.** Only with several members, when the core leads on one of them and OpenBao is active on another. That is normal after an upgrade or a restart. The backup takes the secrets from the OpenBao on its own machine, and that one is not the active one then.

**What you see.**

- **Secrets are missing:** you see nothing. The backup counts as good and stands in the list. It happens when that OpenBao does not get what the others write, for example because a firewall lets the core through and not OpenBao. Then everything since that moment is missing: secrets, and the keys of new encrypted volumes too.
- **It fails:** `kermanich backup setup` or `kermanich backup now` ends with `sys/storage/raft/snapshot: no reason given (307)`. The next try comes by itself after 15 minutes.

**What you can do.** Make a backup on a member where both are together, above all before an upgrade, and after you stored something that you cannot replace. These steps are for an installation **with three members**. Do them when nobody else works on the machines.

1. See on which member the core leads. All three have to say `up to date`. If one does not, stop here and repair that first:

   ```sh skip="only for an installation with several members in this state"
   kermanich member list
   ```

2. Find the member where OpenBao is active. Look at the line `OpenBao` on each of them. The one that says only `unlocked` is it. The others say `unlocked, and another member leads`:

   ```sh skip="only for an installation with several members in this state"
   sudo kermanich doctor
   ```

   Do not rely on `doctor` to tell you that an OpenBao is cut off from the others.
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
4. Make the backup on the member where both lead now, and look that the new one stands in the list:

   ```sh skip="only for an installation with several members in this state"
   sudo kermanich backup now
   kermanich backup list
   ```

Do not simply start the leading core anew until it fits. The lead can go to and fro between the same two members and never reach the third.

**If you cannot bring them together,** for example with five members, where nobody has tried this: the backups go on every 15 minutes if something changed, and in our tests nothing was missing while the OpenBao got what the others wrote. But you cannot be sure of it. So keep a copy of every value that you stored yourself with `kermanich secret set` in another safe place, such as the password manager of your company, until this is repaired. Secrets that kermanich generated, and the keys of encrypted volumes, cannot be kept that way.

Do not delete older backups because of this. The list also shows how old the last one is, and [an alert](../alerts/backup.md) tells you when it gets too old, if you have alerts set up. Neither of them notices that secrets are missing.

**How sure this is.**

- **Missing secrets:** shown with three real OpenBao and the same way of taking their content, not with `kermanich backup now` on machines. One was cut off, 50 secrets were stored, and what it gave had none of them and came without a fault. One that only stood still for up to 30 seconds lacked nothing, in two tries.
- **The fault with (307):** on virtual machines, with the connection in place. The first backup, the one that `backup setup` makes, failed in two of two new installations. Five later ones were made and read back. Nobody counted whether they had all secrets.
- **The way out:** done by hand on three virtual machines, 6 of 6 times, in every direction, 11 to 12 seconds each. Starting the leading core anew instead: 14 times in a row, and the lead never came to the third member.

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

## A leader without a vote, after two of five members were taken out

**What you see.** `kermanich member list` shows a member that leads and was taken out before, and another one that stays at `catches up` and never ends.

**When it happens.** Two of five members are taken out, and the lead of the core goes to one of them in the middle of it. It then leads on without a vote, and only three members vote. Orders and answers go on, and nothing is lost. But only **one** more member may fail, and not two.

**What you can do.** Give the lead away, on the member that leads. After that all five get their votes by themselves:

```sh skip="only for an installation that has this fault"
sudo kermanich member hand-over
kermanich member list
```

**How sure this is.** Shown with simulated machines, on the code of this release. In 10 of 10 runs the leader still had no vote after two minutes, and `member hand-over` ended it in 10 of 10. The test took the two votes away directly. That it comes about when two members are taken out was seen with simulated machines too, with a later state of the code. Nobody has seen it on real machines, and nobody has tried the way out there.

## A `Volume` with `class: aws` waits for ever on the first machines

**What you see.** The volume is not ready, and `kermanich why` says of each machine that it `has no label ec2-instance`.

**When it happens.** Every machine that is there also has a core, such as the three first machines of an installation in AWS. AWS does not let kermanich give disks to these machines, on purpose.

**What you can do.** **Do not set that label on them.** It does not help: AWS then refuses with `not authorized to perform: ec2:AttachVolume`. Instead, one of these:

- Add a [NodeGroup](kinds/NodeGroup.md). Its machines can have such disks. For a program that shall go on elsewhere with its disk, it needs two machines in one zone.
- Leave `class: aws` out. Then the disk is on the machine of its program, and stays there.

**How sure this is.** Seen with a simulated AWS, not in a real account. That it waits for ever was read in the code of this release, and not shown. Nobody has tried the ways out in a real account.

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
