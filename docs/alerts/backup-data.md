# The backup of a database or volume does not work

It works on as before. But if its machine were lost now, the newest changes would be lost too.

| Name | Urgent | Told after |
|---|---|---|
| `backup:<namespace>/<object>/data` | yes | 10 minutes when it is behind, 30 minutes when nobody knows, 1 hour when there never was one |

## What it means

- **"The backup is behind":** a backup is there, and the newest changes do not get to it. A database keeps them until they can go. That needs room on its disk for the log, and when this disk is full, the database stops.
- **"There is no backup yet":** none was ever finished.
- **"Nobody knows":** the place for backups does not answer, or its answer cannot be read. That is not "there is none".

## What to do

- `kermanich get <object> -o yaml` shows the reason below `backup.trouble`.
- **Refused:** the login has ended or was changed. Set the new one in its `Secret`.
- **Not reachable:** is the server for the backups on, and does a firewall stand in between?
- **Full:** make room there. Never delete single files below the folder of a database: the backup is then broken, and nobody notices before the next test.
- **It does not end soon:** look at how full the disk for the log is.

## When it is over

By itself, when the newest changes have arrived.
