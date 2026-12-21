# What the code review of December 2026 changed for users

The whole code was reviewed before the production work. This lists only what somebody who uses kermanich notices. The findings and the fixes are in the commit messages.

## Teams do not reach into each other
- An owner of `/` gives a namespace its DNS zones and cloud accounts: `kermanich share zone <zone> <namespace>`, `kermanich share account <account> <namespace> [--manage]`. Without a share, a plan is refused and says which command is missing.
- A `NetworkPolicy` closes only the namespace it is in and those below. It neither closes nor opens programs of others.

## Data is never replaced by something empty
- When a disk is gone with its machine, the object asks (`DataMissing`). `kermanich answer <id> create-empty` starts with an empty one.
- Setup refuses to make a new OpenBao when this machine had one. An empty folder usually means that a disk is not mounted.
- A restored installation does nothing until `kermanich backup release`. See [BACKUP.md](BACKUP.md).

## Git
- Unknown keys in `state.yaml` (`commits`, `github.repositories`) are refused, and repository addresses must be those of `sources.yaml`.
- While GitHub does not answer, a commit waits for 10 minutes, because nobody can say whether its plan was reviewed. Then it is applied like a commit without a plan: deletes and replacements wait for a person.
- A target that waits for a slow cloud no longer holds up the others.
- Namespace folders may be nested in any order. Two with the same path are refused.

## Clouds
- `kermanich import aws` leaves out objects with a field that looks like a secret, for example a Lambda variable `DB_PASSWORD`. The report names the field and never the value. An import that was cut off goes on where it was, for 12 hours, if the same core still leads.
- Things with our mark that no object knows are looked for once a day. `kermanich status aws` says when.
- After three questions without an answer a cloud engine is asked again only every 30 seconds. Plans then say "cannot check".

## People
- Terminals, logs and watches end within 5 seconds after the key or the role behind them is removed.
- From another machine, commands use the first core that answers.

## Setup
- A setup that was interrupted restarts what it had replaced when it is run again.
- Setup follows no link that a service has made. If it stops with "goes through a link", look who made the link.

## Known limits
- All databases of one `Postgres` class are on one machine, and disks do not move between machines (comes with EBS volumes).
- Importing again after another core took the lead starts from the beginning.
