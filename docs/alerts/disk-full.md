# The disk of a machine is nearly full

When it is full, no program starts there, and a member of the store stops taking changes.

| Name | Urgent | Told after |
|---|---|---|
| `full:<machine>/disk` | no, from 95 % yes | 2 minutes at 90 % |

## What it means

This is the disk with `/var/lib/kermanich-node`: images, logs and the scratch space of programs. Images that nobody uses are removed from 80 % on, so something else takes the room.

On a member the store may lie on the same disk. Below 10 % free space it takes no new objects, and below 5 % only deletes. **So do not wait here.**

## What to do

<!-- test m3
set -e
size=$(df --output=size -B1 / | tail -1) free=$(df --output=avail -B1 / | tail -1)
fallocate -l $((free - size * 8 / 100)) /srv/forgotten.log
-->

<!-- test m1 until=8m
kermanich alert
---
…
… the disk of m3 is … % full. …
…
-->

Find what is big, on that machine:

```sh m3
df -h
du -xh / --max-depth=3 2>/dev/null | sort -h | tail -20
```

```out
…
```

<!-- test m3
du -xh / --max-depth=2 2>/dev/null | sort -h | tail -20
---
…
… /srv
…
-->

- **Logs of the system:** `journalctl --vacuum-size=500M`.
- **Packages:** `apt-get clean`.
- **A program that writes much into its own folder:** give it a limit, or a `Volume`.
- **Never delete by hand below `/var/lib/kermanich`, `/var/lib/kermanich-node` or `/var/lib/openbao`.** The store and your data are there.
- **On a member**, give the store a disk of its own: `kermanich setup --store-disk /dev/<disk>`. The disk is formatted.

<!-- test m3
rm /srv/forgotten.log
-->

<!-- test m1 until=10m
kermanich alert | grep -q full:m3/disk && echo there || echo gone
---
gone
-->

## When it is over

When less than 85 % is used, for 5 minutes.
