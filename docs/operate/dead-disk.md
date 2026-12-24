# A disk is dead

What to do depends on what was on it. Look first, on any member:

```sh m1
kermanich node health m3
```

```out
…
```

| The disk had | Go to |
|---|---|
| Volumes, and it was one of a mirror | Let the mirror fill a new disk. Nothing else is needed |
| Volumes, and it was the only one | [Below](#the-disk-for-volumes) |
| The store of a member | [Below](#the-disk-of-the-store) |
| The system | [A machine is dead](dead-machine.md). Take its power away first |

**If the disk can still be read, copy your data out now**, before anything else.

## The disk for volumes

The other programs of the machine go on. Here it is `m3` with the group `data`.

<!-- test m3
set -e
truncate -s 2G /var/lib/old.img
vgcreate data "$(losetup --find --show /var/lib/old.img)"
grep -q volumeGroup /etc/kermanich/node.yaml 2>/dev/null || echo 'volumeGroup: data' >> /etc/kermanich/node.yaml
systemctl restart kermanich-node
-->

<!-- test m1
set -e
mkdir -p /root/full/targets/home
printf 'target: %s\ninstallation: home\nnamespace: /full\n' "$(kermanich id)" > /root/full/targets/home/target.yaml
cat > /root/full/targets/home/volume.yaml <<'Y'
kind: Volume
name: big
spec: {size: 200Mi}
Y
cat > /root/full/targets/home/big.yaml <<'Y'
kind: Service
name: big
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
    - {ref: Volume/big, at: /data}
Y
kermanich node close m1 --why "the disk of this test belongs on m3"
kermanich node close m2 --why "the disk of this test belongs on m3"
kermanich apply /root/full/targets/home
-->

<!-- test m1 until=5m
kermanich get Service/big -n /full
---
Service/big in /full: ready
…
-->

<!-- test m1
kermanich exec Service/big -n /full -- sh -c 'echo old > /data/old; sync; ls /data/old'
kermanich get Volume/big -n /full -o json | grep '^  "id"'
---
/data/old
  "id": "<id>",
-->

<!-- test m3
lvs -a --noheadings -o vg_name,lv_name | grep <id>
---
  data…vol-<id>…
-->

### 1. Let nothing new in

```sh m1
kermanich node close m3 --why "its disk for volumes is dead"
```

### 2. Change the disk

Switch the machine off, change the disk, and switch it on again.

<!-- given stop start -->

<!-- test host
<stop>-m3
-->

<!-- test host
<start>-m3
-->

<!-- test m3
set -e
truncate -s 4G /var/lib/new.img
losetup --find --show /var/lib/new.img | sed 's|/dev/|disk |'
---
disk <disk>
-->

### 3. Make the group again, with the same name

> Everything on the disk that you name now is lost.

```sh m3
vgcreate data /dev/<disk>
systemctl restart kermanich-node
```

```out
…
```

If the old disk was only one of several in the group, the rest of the group is damaged too: a pool lies on all of them. Then clear the others as well, and begin with an empty group.

### 4. Decide about each volume

kermanich makes no empty disk where data was, without asking. **If the volume has a [backup](volume-backup.md), answer `from-backup`** and it comes back with its files. This one has none:

```sh m1 until=5m
kermanich status
```

```out
…
Volume/big in /full: DataMissing waits for a person
…
kermanich answer <question>
…
```

```sh m1
kermanich answer <question> create-empty
kermanich node open m3
```

<!-- test m1 until=5m
kermanich get Service/big -n /full
---
Service/big in /full: ready
…
-->

<!-- test m1
kermanich exec Service/big -n /full -- sh -c '[ -e /data/old ] && echo "the old data" || echo empty'
kermanich get Volume/big -n /full -o json | grep '^  "id"'
kermanich node open m1
kermanich node open m2
---
empty
  "id": "<id>",
…
-->

A new disk is made only while nothing of the old one is found on the machine. If something is found, the question comes again and says what. If it says that the agent is too old, [bring it up to date](upgrade.md) first.

Then bring your data back from your own copy. For numbered copies and databases the answers are different: [the table](dead-machine.md#4-decide-about-the-disks).

**If the old disk comes back later**, it is not used, and nothing deletes it. If its volume group has the same name as the new one, nothing new can be made in that group until you give the old one another name. Programs that run go on. `pvs -o pv_name,vg_name,vg_uuid` shows both, and `vgrename <uuid of the old one> data-old` does it.

<!-- test m3
l=$(losetup --find --show /var/lib/old.img); sleep 5
lvs -a --noheadings -o vg_name,lv_name 2>/dev/null | grep -c <id>
vgrename "$(pvs --noheadings -o pv_name,vg_uuid 2>/dev/null | awk -v l="$l" '$1 == l {print $2}')" data-old > /dev/null 2>&1
vgs --noheadings -o vg_name 2>/dev/null | tr -d ' ' | sort
---
2
data
data-old
-->

<!-- test m1
kermanich exec Service/big -n /full -- sh -c 'echo new > /data/new; ls /data/new'
---
/data/new
-->

### 5. When is it over?

```sh m1 until=10m
kermanich status
```

```out
Asked: this machine
home: settled, …
…
```

## The disk of the store

Only if the store had [a disk of its own](install.md#3-the-first-member). The core of that machine then does not start: an empty folder would look like a new installation. Programs on it go on. The other two members go on too, but **there is no reserve** until this is repaired.

**If the disk is only not mounted** (a cable, a slot), bring it back and start the machine again. It catches up by itself.

**If it is dead**, change it. The machine stays, with its programs and its volumes. It only becomes a member anew:

1. **First another member.** With only three, `retire` is refused, because two would remain. A machine that runs programs is enough: `kermanich member add m5` on a member, and on `m5` the command that it prints.
2. When that one is `up to date` in `kermanich member list`: `kermanich member retire m3`.
3. Mount the new, empty disk at `/var/lib/kermanich`.
4. `kermanich member add m3`, and on `m3` the command that it prints: [as with any new member](../try/lose-a-server.md#2-add-the-second-server). What is left of the old data is moved into a folder `before-…`.

Tried on virtual machines with an emptied folder, and not yet with a dead disk that was changed.

With **one** member and no other there is only the [backup](restore.md).
