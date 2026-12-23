# Known faults

What is wrong in this release, how often it happens, and what you can do until it is repaired. What does not exist yet is another list: [Before real users come](../operate/go-live.md#what-does-not-exist-yet).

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
