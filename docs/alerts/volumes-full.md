# The disk for volumes is nearly full

At 100 % every volume on this machine fails, also those with room inside.

| Name | Urgent | Told after |
|---|---|---|
| `full:<machine>/volumes` | no, from 95 % yes | 2 minutes at 80 % |

## What it means

All volumes of a machine share one pool. Each takes from it what it really uses. If the pool is full, programs cannot write any more.

What happens by itself, by how much of the pool is used:

- from 70 %: the room of deleted files is collected at once and then at most every half hour, not only once a week. There are no new snapshots, and no new test environments.
- from 80 %: test environments that nobody has go, and then the oldest snapshots.
- from 85 %: the test environment that somebody took first ends, one at a time.
- from 90 %: no new volumes are made there.

Test environments exist only in an [installation for tests](../reference/kinds/TestPool.md).

If the alert says that snapshots hold room that no volume has any more, it comes back when they go, and not before.

## What to do

<!-- test m3
set -e
truncate -s 2G /var/lib/first.img
truncate -s 3G /var/lib/second.img
vgcreate data "$(losetup --find --show /var/lib/first.img)"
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
spec: {size: 1800Mi}
Y
cat > /root/full/targets/home/service.yaml <<'Y'
kind: Service
name: big
spec:
  copies: 1
  oneVersionOnly: true
  pod:
    containers:
      main:
        image: docker.io/library/busybox@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
        command: [sh, -c, "[ -e /data/full ] || { dd if=/dev/zero of=/data/x bs=1M count=1600 && sync && touch /data/full; } || exit 1; sleep 1000000"]
        user: 1000
        # It writes a lot at once, so it needs more than 64Mi, and writes again if it was ended: reference/known-faults.md.
        resources: {cpu: 100m, memory: 256Mi}
  uses:
    - {ref: Volume/big, at: /data}
Y
kermanich node close m1 --why "the disk of this test belongs on m3"
kermanich node close m2 --why "the disk of this test belongs on m3"
kermanich apply /root/full/targets/home
-->

<!-- test m3 until=5m
lvs --noheadings -o data_percent data/pool | awk '{print ($1 >= 80) ? "nearly full" : "only " $1}'
---
nearly full
-->

<!-- test m1 until=10m
kermanich alert
---
…
… the disk for volumes of m3 is … % full. …
…
-->

**Add a disk to the pool.** That is the way without a loss, while everything runs. First see on that machine which group it is, and which disk is new:

```sh m3
grep volumeGroup /etc/kermanich/node.yaml
lsblk
```

```out
volumeGroup: <group>
…
```

<!-- test m3
losetup --find --show /var/lib/second.img | sed 's|/dev/|disk |'
---
disk <disk>
-->

> The disk that you name now loses everything that is on it.

```sh m3
pvcreate /dev/<disk>
vgextend <group> /dev/<disk>
lvextend -l +95%FREE <group>/pool
```

```out
…
```

**Without a `volumeGroup`** the volumes lie in a file of at most 50 GiB. That is for trying things out, and it cannot grow.

**In an installation for tests,** `kermanich env captures` shows what captures hold. One that was given up is of no use, and `kermanich env drop <name> --namespace <path>` deletes all its parts with one signature.

**Or make room.** A deleted volume keeps its place for 7 days, or as long as its `keepAfterDelete` says. `kermanich operate Volume/<name> destroy` gives it back at once, with a signature.

**Or delete files inside a volume.** The machine collects their room by itself, as said above. `kermanich get Volume/<name>` shows under `trim` when it did that, and how much came back. If you cannot wait for it, this does it now, for all volumes of the machine. `sync` comes first, because the room of files that were deleted a moment ago cannot be collected yet:

<!-- test m1
kermanich exec Service/big -n /full -- rm /data/x
-->

```sh m3
sync
for v in $(findmnt -rno TARGET | grep '^/run/kermanich-node/volumes/'); do
  fstrim -v "$v"
done
```

```out
/run/kermanich-node/volumes/…: … trimmed
…
```

<!-- test m3
lvs --noheadings -o data_percent data/pool | awk '{print ($1 < 20) ? "room" : "full: " $1}'
---
room
-->

<!-- test m1 until=10m
kermanich alert | grep -q full:m3/volumes && echo there || echo gone
---
gone
-->

<!-- test m1
kermanich node open m1
kermanich node open m2
-->

## When it is over

When less than 75 % is used, for 5 minutes. So it does not come and go at 79 %.
