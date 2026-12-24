# Volume

A disk that keeps its content, for one writing copy at a time. Or a folder on your NFS server, for many.

> It holds data. Deleting it, or a change that loses some of it, waits for a [signature](../../operate/approvals.md).

> `class: aws` has only met a simulated AWS so far.

## Example

```yaml
# A disk on the machine of the program that uses it.
kind: Volume
name: uploads
spec:
  size: 20Gi
  snapshots: {every: 1h, keep: 2d}
---
# A folder on your own NFS server, for many copies at once.
kind: Volume
name: photos
spec:
  mode: shared
  nfs: {server: files.example.com, path: /srv/photos}
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `class` | `aws`, `ceph` |  | refused | Where the disk is. Without it on the machine of the program. aws is a disk of EBS in the account of the target, which follows the program to other machines of its zone. ceph is an image in a Ceph cluster that you run, which follows the program to any machine. |
| `aws` | fields below |  | in place | Only for the class aws. |
| `aws.type` | `gp3`, `gp2`, `io1`, `io2`, `st1`, `sc1` | `gp3` | in place | Type of the disk in EBS. gp3 fits most programs. |
| `aws.iops` | number from 0 |  | in place | Reads and writes a second, for gp3, io1 and io2. |
| `aws.throughput` | number from 0 |  | in place | MiB a second, for gp3. |
| `ceph` | {cluster: …} |  | refused | Only for the class ceph. When the machine is lost, the disk is taken from it and the program starts elsewhere. The old program can write nothing any more, but may answer from its memory for a while. If that does harm, set `oneVersionOnly` on the Service. |
| `ceph.cluster` | text | `main` | refused | Its name in `kermanich storage ceph list`. |
| `size` | size, such as `512Mi` |  | can only grow | At least this much. It can only grow. A disk needs it. |
| `filesystem` | `ext4` | `ext4` | refused | For now only this one. |
| `keepAfterDelete` | time, such as `30s` | `7d` | in place. Less loses time to undo a delete, so a person signs | So long `kermanich undelete` brings it back after a delete, and so long it takes its place. |
| `mode` | `disk`, `shared` | `disk` | refused | disk: one copy writes. shared: a folder of `nfs`, for many copies at once. |
| `nfs` | fields below |  | refused | Only for `shared`. A folder on a server that you run. Nothing here ever deletes files on it. |
| `nfs.server` | text | **required** | refused | Name or address. It must speak NFS 4.1. |
| `nfs.path` | text | **required** | refused | The exported folder, such as /srv/photos |
| `snapshots` | fields below |  | in place | Earlier states on the same disk, for mistakes. They are no backup, and go first when the disk is nearly full. |
| `snapshots.every` | time, such as `30s` | **required** | in place | How often one is made, such as 1h. |
| `snapshots.keep` | time, such as `30s` | **required** | in place. Less loses older snapshots, so a person signs | How long each one stays, such as 2d. |
| `backup` | fields below |  | in place | Copies of all files in the place of `kermanich backup setup`, for the day when the disk is gone. The content is as after a power cut, and a database has to survive that by itself. A `Postgres` has none yet (planned): use `pg_dump`. |
| `backup.every` | time, such as `30s` | **required** | in place | How often one is made, such as 24h. At least 1h. A file that has changed is read from its beginning to its end, so large files that change need a large number here. |
| `backup.keep` | time, such as `30s` | **required** | in place. Less loses older backups, so a person signs | How long each one stays, such as 30d. The last good one stays as long as the volume exists, and all of them this long after its delete. |
| `from` | text |  | in place | What to begin with. A snapshot, as in Volume/uploads@2026-12-21T10:00:00Z, or a backup, as in Volume/uploads@backup/2026-12-21T10:00:00Z. Read once, when the disk is made. |

## Planned

These names are kept for later. A file that uses one is refused: `maxSize`, `performance`, `encryption`, `requires`, `provider`.

## Operations

`kermanich operate Volume/<name> <operation>` starts one.

| Operation | What it loses |
|---|---|
| `backup-key` | the secrecy of its backups. Whoever has their password and reaches the place can read all of them, so a person signs |
| `destroy` | everything on the disk and its snapshots, so a person signs |
| `snapshot` | nothing |

On the command line: `kermanich explain Volume`. Version of this kind: 1.0.0.
