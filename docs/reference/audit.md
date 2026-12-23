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
| Decisions | `waits for a person`, `approved…`, `a permit came too late`, `first approver`, ``a person says about `<step>` `` |
| Commands in a copy | `exec`, `connect`, `logs`, with the person |
| People and keys | `signed in`, `signed in with a key`, `role granted`, `role taken away`, `key added`, `key taken away`, `sign-in provider set`, `person accepted`, `person came by a group`, `computer allowed`, `share given`, `share taken away` |
| CI | `CI allowed to plan`, `rule for CI removed`, `job of CI signed in` |
| Machines | `node is <state>`, `node accepted`, `a machine of a group could not join`, `node closed`, `node opened`, `node removed`, `labels changed`, `drain`, `drain ended`, `confirmed dead`, `the key of a node was replaced`, `the key of a node was replaced on its machine`, `a token was used twice` |
| Members | `a member joins`, `a member is taken out`, `newer format allowed` |
| Power | `power control`, `the order to switch a machine off`, `a lost machine is being switched off`, `a machine is switched off`, `a machine is switched on`, `power low` |
| Updates | `update begins`, `update ends`, `update skipped`, `updates stopped` |
| Alerts | `alert`, `alert is over`, `alerts are quiet`, `alerts are told again`, `test of the alerts` |
| Storage | `a Ceph cluster for volumes`, `a Ceph cluster is forgotten` |
| Limits | `limit changed` |
| Backup | `restored`, `released after a restore` |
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
