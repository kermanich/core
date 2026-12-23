# Files that stay

A copy of a program ends, and what it wrote is gone with it. What shall stay belongs on a `Volume`.

## 1. A disk for one copy

```yaml m1:/root/diary/targets/home/target.yaml
target: 01kd1zq8m4s6v0x2y4z6a8b0d6
installation: home
namespace: /diary
```

```yaml m1:/root/diary/targets/home/diary.yaml
kind: Volume
name: pages
spec:
  size: 1Gi
  snapshots: {every: 1h, keep: 2d}
---
kind: Service
name: diary
spec:
  oneVersionOnly: true
  pod:
    containers:
      main:
        image: docker.io/library/busybox@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
        command: [sh, -c, "echo started >> /pages/diary; exec sleep 1000000"]
        user: 1000
        env: {NOTE: one}
        resources: {cpu: 10m, memory: 16Mi}
  uses:
    - {ref: Volume/pages, at: /pages}
  rollout: {firstCopyFor: 5s, watch: 30s}
```

A disk has one copy that writes. So a change stops the old copy first and then starts the new one, and the program is away for some seconds. `oneVersionOnly` says that this is meant.

```sh m1
cd /root/diary
kermanich apply targets/home
```

```sh m1 until=3m
kermanich exec Service/diary -- cat /pages/diary
```

```out
started
```

## 2. It is still there after a change

```sh m1
sed -i 's/NOTE: one/NOTE: two/' targets/home/diary.yaml
kermanich apply targets/home
```

```sh m1 until=3m
kermanich exec Service/diary -- cat /pages/diary
```

```out
started
started
```

## 3. Before something risky

A snapshot is the state of now, on the same disk:

```sh m1
kermanich operate Volume/pages snapshot
```

To go back, make a second Volume with `from:` and the name and time of the snapshot, and let the program use that one. The first stays as it is. [Volume](../reference/kinds/Volume.md)

> **A snapshot is no backup.** When the disk dies, it dies too.

## Which kind of storage

| You need | Write | When the machine is dead |
|---|---|---|
| The fastest, and it may wait for its machine | nothing more: the disk of the machine | The data are where the machine is |
| It goes on elsewhere | `class: ceph`, or `class: aws` in AWS | Another machine takes the disk over |
| Many copies write at once | `mode: shared` with your NFS server | The files are on your server |
| Several copies, each with a disk of its own | a [StatefulService](../reference/kinds/StatefulService.md) | The others go on |

More about it: [Storage](../concepts/storage.md).

## Take it away

If you delete the Volume from the files, the disk stays for `keepAfterDelete`, seven days if you say nothing. Until then `kermanich undelete Volume/pages` brings it back. Destroying it for good needs a signature: [Approve a loss](../operate/approvals.md).
