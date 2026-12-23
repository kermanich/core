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
rm -f /var/lib/first.img /var/lib/second.img
truncate -s 4G /var/lib/third.img
losetup --find --show /var/lib/third.img | sed 's|/dev/|disk |'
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

kermanich makes no empty disk where data was, without asking:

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

<!-- test m1
kermanich node close m1 --why "the new disk of this test belongs on m3"
kermanich node close m2 --why "the new disk of this test belongs on m3"
-->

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
kermanich node open m1
kermanich node open m2
-->

**If the same question comes back at once**, that is a [known fault](../reference/known-faults.md#after-a-dead-disk-create-empty-does-nothing). Do not go on answering. Read there what you can do, and what to check first.

Then bring your data back from your own copy. For numbered copies and databases the answers are different: [the table](dead-machine.md#4-decide-about-the-disks).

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
2. Wait at least a minute after `m5` has joined. Then look at `kermanich member list`: `m5` and every other member that stays have to say `up to date`. Take `m3` out only then: `kermanich member retire m3`. [Why](../reference/known-faults.md#two-members-are-up-and-nobody-leads).
3. Mount the new, empty disk at `/var/lib/kermanich`.
4. `kermanich member add m3`, and on `m3` the command that it prints: [as with any new member](../try/lose-a-server.md#2-add-the-second-server). What is left of the old data is moved into a folder `before-…`.

This is tested with real cores, but not on a machine with a dead disk yet.

With **one** member and no other there is only the [backup](restore.md).
