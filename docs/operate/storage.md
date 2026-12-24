# Storage

Where your data lies decides what you survive. There are three kinds of disks for programs on your own servers.

| | When the machine is lost | How well it is tested |
|---|---|---|
| [A volume on the machine](#a-volume-on-the-machine) | The program waits for the machine, or for your decision | Power cuts, full disks and lost keys, on virtual machines |
| [NFS](#nfs) | The program goes on elsewhere | Two virtual machines, also while the server was away |
| [Ceph](#ceph) | The program goes on elsewhere with its data | Five virtual machines with a small cluster. A lost monitor or disk of Ceph was not tried |

**None of them is a backup.** Volumes on the machine and on Ceph can have one, in a bucket: [Backup of volumes](volume-backup.md). What is on your NFS server you copy yourself, to a place outside.

## A volume on the machine

The fastest one, and the default. It is encrypted.

```yaml
kind: Volume
name: uploads
spec:
  size: 20Gi
  snapshots: {every: 1h, keep: 2d}
```

- The machine needs a [group for volumes](install.md#2-a-group-for-volumes).
- **It can grow, never shrink.** Raise `size`, and the file system grows while the program runs.
- **Snapshots** are for mistakes, such as a deleted file. They lie on the same disk and go with it. A new volume can begin with one: `from: Volume/uploads@<time>`.
- **Deleting** needs a [signature](approvals.md), and for 7 days `kermanich undelete Volume/uploads` brings it back.
- For several copies that each have a disk, use a [StatefulService](../reference/kinds/StatefulService.md).

## NFS

For files that many copies need at once. The server is yours: we run none.

```yaml
kind: Volume
name: photos
spec:
  mode: shared
  nfs: {server: files.example.com, path: /srv/photos}
```

What the server has to do:

- **NFS 4.1**, port 2049/tcp, open for every machine.
- **One user for everybody.** In `/etc/exports`, with the user who owns the files there:

```text
/srv/photos 192.0.2.0/24(rw,sync,no_subtree_check,all_squash,anonuid=2000,anongid=2000)
```

- `sync`, or a power cut on the server loses what a program believes to be written.

Whoever has an address in that network can read these files: NFS asks nobody who they are. Put it into a network of its own.

When the server is away, programs that touch the files wait, and go on without an error when it is back. kermanich never deletes a file there, also not with the volume.

## Ceph

For disks that follow their program to another machine. You run the cluster, kermanich only uses it. Installing Ceph from here is (planned).

**On Ceph**, make a namespace in a pool, and a login that can do only this:

```sh skip="needs a Ceph cluster. A test of its own does this"
rbd namespace create kermanich/prod
ceph auth get-or-create client.kermanich mon 'profile rbd' \
  osd 'profile rbd pool=kermanich namespace=prod'
```

> This login can shut other users out of the same Ceph cluster. Ceph has no smaller right for what we need. If others use it too, take a cluster of its own.

**On each machine** that shall use it: `apt-get install -y ceph-common cryptsetup-bin`.

**In your files**, in the namespace `/platform`, a place for the login:

```yaml
kind: Secret
name: ceph
spec: {source: {import: {keys: [key]}}}
```

**On a member**, as an owner:

```sh skip="needs a Ceph cluster. A test of its own does this"
kermanich secret set Secret/ceph --key key -n /platform
kermanich storage ceph set main --monitors <address>,<address>,<address> \
  --fsid <id> --pool kermanich --rados-namespace prod \
  --secret Secret/ceph --namespace /platform
kermanich storage ceph list
```

`ceph auth print-key client.kermanich` prints the key, and `ceph fsid` the `<id>`. Then a volume says `class: ceph`:

```yaml
kind: Volume
name: orders
spec: {class: ceph, size: 50Gi}
```

**When its machine is lost**, Ceph shuts that machine out, and a plain `Service` starts elsewhere with the data. The old program can write nothing any more. Until its machine hears of it, it may still answer from its memory. If that does harm, set `oneVersionOnly` on the `Service`: then it waits until the machine is known to be off. Numbered copies always wait for that.

## Postgres

[Postgres](../reference/kinds/Postgres.md) with `class: external` uses a server that you run yourself. Take that for production, with copies and backups as you are used to.

The one that kermanich starts (`class: dev`) is one server on one machine, without copies. Copies and going back to a point in time are (planned).
