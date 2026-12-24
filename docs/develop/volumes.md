# Files that stay

A copy of a program ends, and what it wrote is gone with it. What shall stay belongs on a `Volume`.

## 1. A disk for one copy

`kermanich init` makes the folder and names a small program that comes with kermanich. It answers each request.

```sh m1
kermanich init /root/diary --starter service --installation home --name diary
cd /root/diary
grep image: targets/home/diary.yaml
```

```out
…
        image: <image>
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
  ports:
    - {port: 80, to: http, protocol: http}
  pod:
    containers:
      main:
        image: <image>
        env: {TEXT: one, DATA: /pages}
        user: 10001
        ports: {http: 8080}
        resources: {cpu: 10m, memory: 32Mi}
        checks:
          ready: {http: /health, every: 1s}
  uses:
    - {ref: Volume/pages, at: /pages}
  rollout: {firstCopyFor: 5s, watch: 30s}
```

A disk has one copy that writes. So a change stops the old copy first and then starts the new one, and the program is away for some seconds. `oneVersionOnly` says that this is meant.

```sh m1
kermanich apply targets/home
```

```sh m1 until=3m
kermanich get Service/diary
```

```out
Service/diary in /diary: ready
…
```

The program counts its visits in a file on the volume. Visit it:

```sh m1 until=1m
kermanich connect Service/diary --local 18090 --for 1m &
sleep 2
curl -sS --fail --retry 10 --retry-delay 1 --retry-connrefused http://127.0.0.1:18090/
kill $!
```

```out
…
one from …
…
volume: visit …
…
```

## 2. It is still there after a change

```sh m1
sed -i 's/TEXT: one/TEXT: two/' targets/home/diary.yaml
kermanich apply targets/home
```

```sh m1 until=3m
kermanich connect Service/diary --local 18090 --for 1m &
sleep 2
curl -sS --fail --retry 10 --retry-delay 1 --retry-connrefused http://127.0.0.1:18090/
kill $!
```

```out
…
two from …
…
volume: visit …
…
```

It is a new copy, and it goes on counting where the old one stopped.

<!-- test m1
kermanich connect Service/diary --local 18091 --for 1m > /dev/null 2>&1 &
sleep 2
n=$(curl -sS --fail --retry 10 --retry-delay 1 --retry-connrefused http://127.0.0.1:18091/ | sed -n 's/^volume: visit //p')
kill $!
# The third visit at least. On an empty disk it would be the second.
[ "$n" -ge 3 ] && echo "goes on"
---
goes on
-->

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
