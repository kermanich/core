# The last backup is too old

If all members were lost now, the newest changes would be lost with them.

| Name | Urgent | Told after |
|---|---|---|
| `backup:store` | no | 1 hour after a change without a backup, or 26 hours after the last one |

## What it means

A backup is due every 15 minutes if something changed, and once a day in any case. That has not worked. Or you have alerts set up for more than a day, and no backup at all.

A backup holds what shall run, all secrets and all settings. It does not hold what is in databases and volumes. [Volumes](../operate/volume-backup.md) can have backups of their own.

## What to do

- **There is none yet:** `kermanich backup setup --to <place>`, on the member that leads. `kermanich member list` says which one that is.
- **It worked before:** `journalctl -u kermanich-backup -n 50` on the member that leads has the reason. Often the login has ended, the place is full, or a disk is not mounted.
- Then try it at once with `kermanich backup`, and `kermanich doctor` shows how the last try ended.

## When it is over

When a new backup is there. It is opened and restored for trial before it counts.
