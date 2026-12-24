# A disk fails or is worn

The disk says so itself, or the kernel could not read parts of it.

| Name | Urgent | Told after |
|---|---|---|
| `hardware:<machine>/disk-<disk>/<what>` | for `failing` yes, for the others no | at once |

## What it means

| What | Meaning |
|---|---|
| `failing` | The disk itself says that it fails. It may have hours or months left |
| `errors` | The kernel could not read some places. What was there may be lost |
| `places` | Places wait to be replaced by spare ones. Often this is how it begins |
| `worn` | An SSD has used 90 % of its life, or its spare room is at its limit |

## What to do

**First make sure that you have a copy of the data.** For a volume with `backup:`, `kermanich get Volume/<name>` shows the last good one: [Backup of volumes](../operate/volume-backup.md). The backup of the installation does not hold what is in volumes and databases.

- `kermanich node health <machine>` shows everything that the disk says. `kermanich node list --json` and the console show what lies on the machine.
- **Keep new programs away:** `kermanich node close <machine> --why "its disk fails"`.
- **Services without a disk** can move at once: `kermanich node drain <machine> --why "its disk fails"`. A copy with a disk there cannot move with its data.
- **Volumes and databases there:** copy the data out, while the disk can still be read.
- **Replace the disk.** If it was one of a mirror, let the mirror fill the new one. If it was the only one, the data on it is gone with it: go on with [A machine is dead](../operate/dead-machine.md#4-decide-about-the-disks).
- `kermanich node open <machine>` lets programs in again.

## When it is over

When the disk does not say it any more, for 5 minutes. For a disk that fails that means: when it is replaced. `errors` ends a day after the last one.
