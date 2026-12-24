# No new backups of a volume

If the disk of this volume were lost now, everything since the last backup would be lost with it.

| Name | Urgent | Told after |
|---|---|---|
| `volume-backup:<volume>/behind` | no | twice the time in `backup.every` without a new one |

## What it means

A backup was due, and none was good. The old ones stay as long as that is so, also if `keep` is over.

## What to do

`kermanich get Volume/<name>` has the reason in the line `backup`:

- **the place does not answer:** look whether the machines reach the bucket, and whether the login is still good. `kermanich backup list` on the member that leads asks the same place.
- **some files could not be read:** the text names them. The disk may be failing.
- **the disk for volumes is nearly full:** a backup needs a snapshot, and that needs room. [The disk for volumes is nearly full](volumes-full.md)
- **waits for a backup of the control plane:** the password of the backups has to be safe first. [The last backup is too old](backup.md)
- **nothing has moved for so many minutes:** the text says which of two it is. *Its disk may not answer:* look at the disk of the machine. *It only waits for memory:* the next try gets half as much again by itself. If the machine has not so much free, the text says how much it needs: let fewer programs run there, or use a larger machine.
- **the machine is away or on battery:** it goes on when the machine is back.

It tries again by itself, at the latest after an hour.

## When it is over

When a new backup was found in the place.
