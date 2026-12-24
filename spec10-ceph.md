# Spec 10: volumes on Ceph (RBD)

`Volume` with `class: ceph`: an image in a Ceph cluster that somebody else runs. The disk is not in a machine, so when the machine is lost, the program goes on elsewhere with its data. kermanich does not install Ceph yet.

**State:** built. Tested against a cluster made of code, and with [`e2e/ceph`](e2e/ceph) against a small real one (Ceph 18.2.7, Linux 6.12, five virtual machines with arm64). Deleting an image, a take-over with the proof that the machine is off (`Off`), and a lost monitor or OSD have not been tried there. Snapshots, `from` and the pool in the image (section 5) have not been tried with a real cluster at all. What is missing stands at the end of section 6.

## 1. The one rule

**Two machines never write to one image.** Three things keep it, and time alone is none of them:

1. **The lock of the image.** It is mapped with `exclusive`: the kernel takes the lock when it maps, writes only while it has it, and gives it to nobody who asks.
2. **The blocklist.** The lock is taken from its owner only after exactly that client (address, port and nonce) is on the blocklist of the cluster for five years, and this was read back. From then on the storage itself refuses its writes, whatever its machine believes.
3. **The number of the order.** The storage gives each number to one machine, in one step. A machine that starts again without the core and still has an old order sees that the image is no longer its own.

The proof that a machine is off ([`spec8-metal.md`](spec8-metal.md)) is not needed for the disk. It is needed for the program:

> **A cut disk does not stop a program.** The old one cannot write any more, but until its machine hears from the core it may go on answering clients that reach it, from its memory.

So the storage alone settles it only for a plain `Service`. Copies with a number, everything with `oneVersionOnly`, and runs of a Job wait for the proof that the machine is off. (A `Service` with `oneVersionOnly` and no disk is still replaced as soon as its machine is lost, as [`spec4.md`](spec4.md) has it.) `kermanich explain Volume` and the plan say so too.

## 2. Declared

```yaml
kind: Volume
name: uploads
spec:
  class: ceph
  size: 20Gi
  ceph: {cluster: main}      # may be left out: `main`
  snapshots: {every: 6h, keep: 3d}   # may be left out
```

The cluster belongs to the installation and not to a project, like the power controllers. An `Owner` sets it:

```
kermanich storage ceph set main --monitors 10.0.0.1,10.0.0.2,10.0.0.3 --fsid <ID> \
    --pool kermanich --rados-namespace prod --user kermanich --secret Secret/ceph --namespace /platform
kermanich storage ceph list | forget main
```

- The secret is an `import` with the key `key`: what `ceph auth print-key client.kermanich` prints.
- While a volume uses it, a cluster cannot be forgotten, and its ID, pool and namespace cannot change. Monitors, user and secret can.
- Machines need `ceph-common` and `cryptsetup-bin` of Debian. An agent that finds them says `ceph-rbd`, and only such machines get these volumes.

**Each installation gets a pool, or a namespace in one, and a login of its own:**

```
rbd namespace create kermanich/prod
ceph auth get-or-create client.kermanich mon 'profile rbd' osd 'profile rbd pool=kermanich namespace=prod'
```

These are the narrowest rights that still allow the blocklist. Every machine that has such a volume holds this login, in memory.

| Somebody who has taken over such a machine can | and cannot |
|---|---|
| delete, overwrite or roll back every image in this pool and namespace, and its locks and notes | read what is in the volumes of others: each has a key of its own, which only its own machine gets |
| put clients on the blocklist, **also those of other users of the same Ceph cluster, and whole addresses** | take anybody off it, or shut out a range |
| read the maps of the cluster: its machines, pools and their use | read or change other pools and namespaces |

The second row is a limit of Ceph: `profile rbd` cannot be made narrower than that. Whoever cannot accept it gives kermanich a cluster of its own.

## 3. On the machine (`node/crates/node/src/rbd.rs`)

`rbd`, `rados` and `ceph` are run as programs, without the settings of the machine (`-c /dev/null`), with the login in memory (`--keyfile` on a memfd) and with an end to every wait. Nothing is linked: Ceph is LGPL, and we ship none of it.

The image is `vol-<ID>`, mapped with `exclusive` and `noshare`. `noshare` gives each image a client of its own, so the owner of a lock is exactly one mapping. Reads and writes have no time limit: a program that hangs is better than one that believes its data is safe. On top lies LUKS, as for every disk of ours; Ceph sees only ciphertext. In LUKS lies a pool of LVM with the volume and its snapshots (section 5). It stays mapped as long as the volume belongs to the machine, not only while a copy runs, so the lock says where the volume is.

In the storage, beside the image:

- **Claims:** an exclusive lock `turn-<number>` on the object `kermanich.vol-<ID>`. The storage gives it to one machine or to nobody else.
- **Notes:** the values `turn-<number>` of the same object: which machine, and with which client. Only who has the claim writes one. They cannot stand in the metadata of the image: Ceph lets only the owner of its lock write there, and that is the kernel.

Taking an image, by the order with the number *n*:

1. It is mapped here, the lock is ours, and we wrote that down: only step 8.
2. The cluster has the right ID. If there is no image, only a volume that never had content gets one. Otherwise `Missing`, and a person decides. Once the volume was complete on this machine, the word of the core that it never had content counts no more: its report may have been lost.
3. Read the lock, then the notes. A higher number: the image belongs to somebody else, so let go. A lock that is not ours: stop, unless the order says `ShutOut` or `Off`.
4. Claim *n*. Somebody else has it: let go. Write the note.
5. Read lock and notes again. A higher number: let go.
6. Every client in them goes on the blocklist, and is read back. Only then the lock goes, and only this one.
7. Grow the image if it is too small, and map it. Write the client into the note. Read lock and notes a third time: if the lock is not ours or a number is higher, unmap. Nothing was written.
8. For ten minutes the notes of those who had it before stay, and each look repairs an entry that has become shorter.

**Why notes and claims, if there is a lock.** The kernel by itself breaks the lock of a client that the cluster no longer hears, and puts it on the blocklist for one hour. After that hour a machine that was only cut off could write again. The note still names it, so it gets its five years. Step 8 is for a kernel that decided this before our entry and writes its hour over it.

**Why the numbers are claimed.** A core that came back from a backup gives a number a second time. With a read and then a write both machines could believe that it is theirs.

**A lock that names no single client** (the nonce 0 would be a whole address for Ceph, and the machine could map nothing for years after its repair): the image is not taken. The volume says why, and waits for `kermanich node confirm-dead`. With that proof (`Off`) such a client is passed over.

**A take-over that dies at any point** is done again from the start by the same order, or finished by the next one. Nothing in it depends on what an earlier try remembers.

**A client from an earlier boot of the same machine** gets an hour: its kernel is gone.

**Giving back:** unmount, switch off the volume and the pool, close LUKS, unmap, and only then empty the note. Each step looks at what is left, so it goes on after a stop between any two. The pool is taken out of the kernel with `dmsetup` and not with LVM, which would have to read the image first: one that belongs to another machine by now cannot be read any more.

**A machine that was cut off and is back** hears that the order is over, stops its copy, unmounts, unmaps, and only then says that the volume is gone. Its mapping is dead and its filesystem shows errors meanwhile. That is not a broken disk: `rbd` devices are not among the disks that `node/spec9-care.md` watches, and the volume says that it was taken away. After that the machine can map again, without a restart: a new mapping is a new client.

## 4. In the core (`crates/control/src/builtin/ceph.rs`)

| What happens | What the core does |
|---|---|
| New | chooses a machine with room for the program, beside its other disks |
| Drain | the copy ends, the machine gives the image back, another one is chosen. Nobody is shut out |
| Machine lost for a minute (30 s until `lost`, and 30 s more), blocked, removed or confirmed dead | chooses another machine first, then marks the old copies to be stopped, and its order says `ShutOut`, or `Off` with the proof |
| The new machine says `Ready` | only now the old copy counts as over, with the reason `CutOff`, and a new one starts |
| No other machine can have it | nothing is cut. It waits, and says why |
| The storage is away | nothing moves: without its answer there is no proof |
| The image has a higher number than the core knows | a question to a person: `take-it` or `look-again` |
| The image is not there, or blank | a question to a person: `create-empty` or `look-again` |

- **One answer `create-empty` makes one empty image.** It has an ID, `anew`, which goes along with every later order, also to another machine. The machine writes it down before it makes anything, and takes each ID once (`node/spec1.md`, section 8). While a copy still uses the lost image, nothing is made. "Once" is once on each machine, until the core has heard that it is ready. If that report, the machine and the content are all lost together, another machine makes an empty one again without a question. Nothing is overwritten by that.
- What is left: a machine that never had the volume cannot know that another one had made the empty image already. If the core never heard "ready" from that machine, and the machine and the image are both lost after that, the next machine makes an empty one again without a question. Nothing is overwritten by that, because the image is gone.
- An old copy counts as over only when **all** its disks have moved like this. One with a local disk waits.
- **Copies with a number** (`StatefulService`, `volumes.<name>.class: ceph`): the disks of one number stay together, and those of different numbers go to different machines while there are some. A drain takes copy and disks along, at most `maxDown` at a time. From a lost machine they go only with the proof that it is off, and then the number goes on with its disks: `replace`, which gives up a number with its content, is not needed and leaves such a number alone.
- A disk that no copy uses leaves a lost machine without that proof, because nobody can still be writing.
- Power (`power.rs`) is taken only for what the storage cannot settle by itself.
- A larger `size` is given when the program starts the next time, because the lock keeps `rbd resize` out.
- Delete: as for local disks. The image is kept for `keepAfterDelete`, and `rbd rm` needs a signature.

## 5. Snapshots, and what is in an image

```
image (mapped exclusive) → LUKS2 → volume group kermanich-vol-<ID> → thin pool → volume, snapshots → ext4
```

**Why the snapshots are not Ceph's.** `rbd snap create` needs the lock of the image (`src/librbd/Operations.cc`, `C_InvokeAsyncRequest`), and a mapping with `exclusive` gives it to nobody. Without `exclusive` the kernel would lend the lock to whoever asks, and the first of the three things in section 1 would be gone. So the snapshots lie in the image, and it is the same code as for local volumes: pool, rule, names, what goes first when it fills up (`node/spec7.md`, section 3).

- `snapshots`, `kermanich operate Volume/x snapshot` and `from` work as for local volumes. To keep fewer, a person has to sign.
- **They go where the image goes**, also to the machine that takes it over from a lost one. A wish for one by hand is carried out once: the next machine does not make it again.
- **They are no backup.** They are lost with the image.
- **Every image has this layout.** One without it is refused with the reason, and nothing in it is changed.

**Room.** The pool has twice the size of the volume. Without snapshots it can never be full. An image is therefore a little more than twice as large as its volume, and Ceph takes only what is written. With snapshots a volume can take up to about twice its size, times the copies that Ceph keeps. If the pool fills up, the rule for local volumes holds: no new snapshots from 70 %, and from 80 % the oldest goes, then the next. The volume never goes.

**Only the agent opens such a group.** LVM on a machine switches on what it finds. Here nothing may, before the machine has the image:

| What | Against what |
|---|---|
| LUKS lies below LVM | nothing on the machine sees a volume group in an image before the agent has the claim and the lock, and opens it |
| the system ID `kermanich-volume` in the group; the agent gives it with each command | `vgchange -ay`, `lvremove` and `lvchange` of the machine, at its start or by hand. Tried with LVM 2.03.31. While a volume is in use, `vgs` and `lvs` list its group. LVM wants that (`include_active_foreign_vgs` in `tools/reporter.c`, `vgchange.c` and `lvchange.c`), so that root can switch such a group off: `vgchange -an` by hand works on what nobody uses, and `lvchange -ay -K` on one snapshot by its name. Nothing can be changed or deleted |
| `--setautoactivation n` | the same again, for LVM's own automatic start |
| a udev rule in `/run/udev/rules.d` for the names `kermanich-vol-*` | udev still ran LVM for each opened image. It could do nothing, and left a failed unit of systemd each time |
| `--devices` with exactly one device, and a lock folder for each group | an image that does not answer holds no command for another one or for local volumes. Commands for local volumes do not see our images, by a filter that leaves the settings of a person in force (`node/spec7.md`, "A volume that a killed command has stopped") |

Debian 13 uses neither a devices file nor a system ID, and nothing in `/etc/lvm` is changed. No filter by name: LVM accepts a disk if any of its names fits.

**Two images never look like one group.** Each group has the ID of its volume in its name, and is made new for each image, also with `from`: the content is copied into it, and the group is not.

**`from`** copies on the machine that has the volume of the snapshot open, so the new volume is made there, and follows if that one moves meanwhile. It is copied from inside one LUKS into the other, which has a key of its own. Meanwhile that volume can be used and cannot leave the machine. If its pool gets to 80 %, the copy is given up, because then the snapshot may have to go. If the snapshot is not there, nothing is made. The new image is marked as complete only at the end; before that the next try begins again. The new volume has to be at least as large. A snapshot of another class cannot be the source.

**After a cut or a take-over** the new machine opens a pool that was cut off in the middle. It does the same as for local volumes (`node/spec7.md`, "After a power cut"): blocks that belong to nobody are given back, a snapshot that was not finished is dropped, and real damage is left to a person with nothing changed. In an image devices with low numbers that LVM does not know are looked at too, because nobody else can own them, and they would keep their room.

**Growing:** image, then LUKS and the label of LVM, the map of the pool, the pool, the volume, and the file system. Each step only if something is smaller than it should be, so it goes on after a stop between any two.

## 6. Limits

- A lost machine costs about a minute, and then the time to map, to open and to check the filesystem: 76 s in the test, with an almost empty volume of 1 GiB.
- Entries on the blocklist are never taken off by us, and end after five years. One is left for each time that an image was taken from somebody. An empty claim is left for each order.
- One order at a time and image. Nothing here is fast with hundreds of volumes on one lost machine; that was not measured.

- A write goes through one more layer, the thin pool. How much slower that is was not measured.
- A take-over needs the time to check the map of the pool as well. Not measured with a large volume.
- For the length of a snapshot the volume stops writing for a moment.

**Not for this class yet:** `mode: shared` (CephFS) is refused in the plan. Backup is not made either.

## 7. Tests

| What | Where |
|---|---|
| Four machines in a random order of commands, deaths, restarts and kernels that act late: never two that can write, and afterwards one gets the image | `rbd.rs`, 20,000 seeds once, few in each run (`SEEDS`) |
| The lock that the kernel breaks by itself; a take-over that dies between two steps; two with one number; a client that is no single one; a machine that maps again with and without a restart | `rbd.rs` |
| The way through LUKS and mounts, and a copy that still holds the old one | `ebs.rs` |
| Snapshots by hand and by the rule, a pool that fills up, `from` with everything that can be missing, giving back while a snapshot is read | `ebs.rs`, with a pool made of code |
| Only we open a pool; `from` shares no name or ID; growth that stops between any two steps; cuts while snapshots come and go; full speed into a nearly full pool; an image that is taken away, does not answer or is damaged | `ebs.rs`, `real_disks`, with LVM and LUKS as they are (`node/tests/real-disks.sh`) |
| Drain, loss, return, nowhere to go, what waits for the proof, delete, a core from a backup, copies with a number, snapshots that go along, `from` on the right machine and when that one is lost | `crates/control/src/tests/ceph.rs`, against machines made of code |
| A machine that is cut off while it writes, and is back; the volume goes back to it without a restart; a machine that is reset; growing; what the login may do | [`e2e/ceph`](e2e/ceph), with a real cluster and real kernels |

The real cluster found what the one made of code could not: with the lock held by the kernel, nobody can write the metadata of an image. The notes stood there at first.

## Prior art read

- **Ceph**, documentation (tentacle) on exclusive locks, `rbd`, snapshots, the blocklist and capabilities. Source `82423b2a6acc` and v18.2.7, which Debian 13 has: `src/mon/MonCap.cc` (what `profile rbd` may do), `src/mon/OSDMonitor.cc` (a new entry replaces the old one, one hour by default), `src/osd/OSDCap.cc`, `src/cls/lock/cls_lock.cc` (the claim), `src/librbd/Operations.cc`, `src/tools/rbd/action/`, `src/tools/rados/rados.cc`. LGPL, read only.
- **Linux** `c912c0c963de`: `drivers/block/rbd.c`, `net/ceph/mon_client.c`: `exclusive`, and when the kernel breaks a lock by itself. GPL, read only.
- **LVM** 2.03.31 `3a6e221c569e`: `man lvmsystemid`, `lvmthin`, `lvmdevices`, `udev/69-dm-lvm.rules.in`. **thin-provisioning-tools** v1.1.0 `b745ab35057b`: `src/thin/check.rs`, `src/pdata/space_map/checker.rs`. **Linux** `Documentation/admin-guide/device-mapper/thin-provisioning.rst`. GPL, read only, and run as programs.
- **ceph-csi** `a58ba3233042` (Apache-2.0): `internal/rbd/rbd_attach.go`, `internal/util/cephcmds.go`, `internal/csi-addons/networkfence/fencing.go`, `docs/`. It fences whole addresses, on the word of a person or an operator. We shut out the one client that has the image. Its issue 4966: a recursive delete of a folder in which the volume was still mounted destroyed the data. We only ever remove empty folders. Its snapshots are Ceph's (`internal/rbd/snapshot.go`), and it can make them because it maps without `exclusive`.
- **Rook** `4778e5f2914c` (Apache-2.0): `Documentation/Storage-Configuration/Block-Storage-RBD/block-storage.md`, "Node Loss", and `ceph-csi-common-issues.md`. A person taints the node, or the volume waits until somebody deletes the pod by force. That is the case this spec is about.

- **Kubernetes** `66452049f3d6` (v1.35.0, Apache-2.0): `staging/src/k8s.io/mount-utils/mount_linux.go` (`formatAndMountSensitive`), and **ceph-csi** `f8b8b1416793` (v3.15.1): `internal/rbd/nodeserver.go`, which does the same by itself. Any disk without a known format gets a file system at every mount, also one that had content before. Here a blank disk that had content is a question, and the answer counts once.

What is different: Kubernetes knows a volume that is attached and a node that is gone, and leaves the proof between them to others. Here the volume moves only with the proof, and the machine that takes the image makes it.
