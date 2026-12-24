# History and audit log

Every change is written down together with the change itself, so none can be missing. This page says what stands there, how long, and how to read it.

```text
kermanich history Service/shop     about one object
kermanich history Service/shop --json
```

The console shows the same under "Activity", for everything.

## What an entry has

| Field | Meaning |
|---|---|
| `number` | Counts up |
| `at` | When, in milliseconds since 1970 |
| `who` | A person, `root`, or the part of kermanich that did it. `ann (ui)`: Ann, in the console |
| `label`, `object` | Name and ID of the object, if it is about one |
| `what` | One of the words below |
| `detail` | More: commit, file, plan, reason. **Never the value of a secret** |

## What is written down

| About | Words in `what` |
|---|---|
| Objects | `created`, `changed`, `removed`, `restored`, `detached`, `adopted`, `delete ordered`, `its delete was taken back`, `goes on until its delete is permitted`, ``its `allow` is in force``, `value supplied` |
| Files | `applied`, with the commit and the target |
| What was done outside | ``calls `<step>` ``, `` `<step>` done ``, `` `<step>` failed ``, ``cleared `<step>` ``, `found a stray` |
| Rollouts and runs | `rollout`, `a person decides about the rollout`, `run <id>…` |
| Decisions | `waits for a person`, `approved…`, `permitted with its whole plan`, `a permit came too late`, `first approver`, ``a person says about `<step>` `` |
| Commands in a copy | `exec`, `connect`, `logs`, with the person |
| People and keys | `signed in`, `signed in with a key`, `role granted`, `role taken away`, `key added`, `key taken away`, `sign-in provider set`, `person accepted`, `person blocked`, `person unblocked`, `person removed`, `person came by a group`, `computer allowed`, `share given`, `share taken away`, `in use without a share` |
| CI | `CI allowed to plan`, `rule for CI removed`, `job of CI signed in` |
| Machines | `node is <state>`, `node accepted`, `a machine of a group could not join`, `node closed`, `node opened`, `node removed`, `labels changed`, `drain`, `drain ended`, `confirmed dead`, `the key of a node was replaced`, `the key of a node was replaced on its machine`, `a token was used twice` |
| Members | `a member joins`, `a member is taken out`, `newer format allowed`, `upgraded without a good backup`, `lead ordered to a member` (`member hand-over --to`, written before it moves, so it says nothing about how that ended) |
| Power | `power control`, `the order to switch a machine off`, `a lost machine is being switched off`, `a machine is switched off`, `a machine is switched on`, `power low` |
| Updates | `update begins`, `update ends`, `update skipped`, `updates stopped` |
| Alerts | `alert`, `alert is over`, `alerts are quiet`, `alerts are told again`, `test of the alerts` |
| Certificates of pages | `authority made`, `authority used`: the common root of the installation |
| Captures | `capture ordered`, with its disks and what was left out; `captured` |
| Test environments | `taken`, `lease ended`, `kept`, `unfit`, with the reason; `secret shown`, with its key |
| Storage | `a Ceph cluster for volumes`, `a Ceph cluster is forgotten` |
| Limits | `limit changed` |
| Backup | `restored`, `a permit from before the restore is taken back`, `an answer from before the restore is taken back`, `a disk is kept until somebody signs again`, with the ID of the volume, `released after a restore`, `a member goes on alone`, with its name, the secrets that are missing on it and the reason, `old backups go`, with the volume and the first letters of each backup, `backups of an earlier namespace given to it`, with both IDs, when the old one was made and deleted, the volumes, the deleted databases, how many backups, how large, the oldest and the newest, who may read them now, and the reason, `a deleted database can be brought back`, with its ID and the moments that its backups reach, `may read a deleted database`, with who signed that, `one key of a deleted database is gone` and `a deleted database can never be brought back`, both with the database, when it was deleted, the moments and who signed, `the password of its backups is given out`, with the member that asked, `all of its backups are read` |
| The log itself | `older audit entries are only in files` |

A few more come from single controllers and are sentences of their own. Programs should not depend on the words: they are for people, and may change with a release.

## How long

- **In the store:** 30 days, or 100,000 entries.
- **In files on every member:** one for each finished day, `/var/lib/kermanich/audit/2026-12-20.jsonl`, with a checksum beside it. They stay 400 days or 5 GiB. `history` reads them too.
- [audit.yaml](settings.md#etc-kermanich-audit-yaml) changes these numbers. An entry leaves the store only after it is in a checked file on every member.

A new member has the files from its own first day on. kermanich does not send them anywhere (planned): they are ordinary files, one JSON object in each line, so any program that collects logs can take them.

**It is no proof against root.** Whoever is root on all members can rewrite the files. If you need a proof, copy them each day to a place where nobody from here can write.

## Who got a secret

The courier keeps a file of its own on each member, `/var/lib/kermanich-courier/audit.log`: which secret, which version, which copy, which machine, when. If it cannot write that line, it hands nothing out. OpenBao writes one more.
