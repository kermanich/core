# Nobody knows whether a backup of a volume can come back

There are backups, and it is not certain that they are good.

| Name | Urgent | Told after |
|---|---|---|
| `volume-backup:<volume>/test` | if it did not come back yes, otherwise no | at once if it did not come back, 14 days if it was not tried |
| `volume-backup:<volume>/check` | no | at once |

## What it means

- **The backup does not come back:** the files were brought back for trial, and something was missing or not the same. The text names the first file.
- **It was not tested:** the machine had no room or too little memory for it. A real one would need a larger machine as well.
- **Something is wrong in the place:** the member that leads has read some of the data in the bucket, and it was not good. Or the place did not answer.

No old backup is taken away while one of the first and the last is so. Both are tried again after a day.

## What to do

- **It does not come back:** try an older one, with a new volume and `from:`. [Backup of volumes](../operate/volume-backup.md). If that one is good, keep the new volume until the reason is known.
- **No room:** a test needs as much room in the disk for volumes as the files take, and leaves 30 % of it free. Make room, or add a disk. [Storage](../operate/storage.md)
- **Too little memory:** the text says how much it needs. The backup can come back on a larger machine.
- **Something is wrong in the place:** `kermanich backup check Volume/<name>` reads all of it once. If it is still wrong, somebody has changed or deleted files in the bucket. The versions from before may still be there.

## When it is over

After the next good test, or the next good look at the place.
