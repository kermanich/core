# Before real users come

Go through this list with a second person. What you cannot tick is a risk that you take on purpose.

Read the [known faults](../reference/known-faults.md) first.

## What does not exist yet

Decide whether you can live with it:

- **Certificates that browsers trust** are built, but no real service has given us one yet: our tests use a simulated one. Try yours early, with `rehearse`: [Names and certificates](certificates.md).
- **Copies of a database** on several machines, and going back to a point in time. Run Postgres yourself: [Storage](storage.md#postgres).
- **Backups of databases.** kermanich makes none. (planned) For databases with `class: production`, which is refused so far. You can set up [the server for them](backup-server.md) already.
- **Backups of volumes** are new, and nobody has relied on them for real data yet. They need a bucket: [what they can do](volume-backup.md).
- **Numbers for your own monitoring.** kermanich gives none to Prometheus and sends none over OTLP (planned). It keeps them for an hour: [Numbers](../reference/numbers.md).
- **A published release** (planned). Until then you [build the programs](https://github.com/kermanich/core#build-it-from-source) yourself, for each upgrade too.
- **Trials in a real AWS account.** Nearly all of what kermanich does in AWS has only met a simulated one.
- **An independent look at the security.** Nobody outside has checked it.
- **Time.** No installation has run for months yet.

## Loss

- `kermanich member list` shows three or five members. One `leads`, **every other one `votes`**, and all are `up to date`. One that does not vote does not help when another one dies.
- Three members do not fail together, or you accept to lose the room that they are in.
- The recovery keys are in two places outside, and not on the machines. Somebody else than you can get them.
- `kermanich backup check` has opened a backup with the key from paper.
- You have copies of the content of every database and volume, and have restored one.
- You have brought everything back on an empty machine once: [Everything is gone](restore.md).

## Failure

Try each on a quiet day, while something calls your service all the time:

- Pull the plug of one machine. The service answers, and an alert comes.
- Pull a network cable.
- Pull the plug of the UPS.
- Pull the plug of a machine with a volume on it, and read [A machine is dead](dead-machine.md) up to step 3. Then start it again.

## Being told

- `kermanich alert test` reached at least two people, on two ways that do not fail together.
- `alive` is set, and the service outside has told you once that the calls have stopped.
- Whoever is on duty has read [Alerts](../alerts/index.md), and can reach these pages when your servers are down.

## People

- Everybody has their own login and only the role that they need.
- Three people may [approve a loss](approvals.md), with keys that cannot be copied.
- You know what to do when one of them leaves.

## Machines

- `kermanich doctor` finds nothing on any member.
- `kermanich node health` shows no fault, and memory is not "unknown".
- The store has a disk of its own, and volumes have an LVM group.
- Everything still fits when one machine is missing.
- A firewall lets in only what has to come in: [Ports](../reference/ports.md).
- An `Upkeep` with a window for updates is there.
- The time is right on every machine.

## Changes

- The files are in Git, and a second person looks at a change before it counts.
- You have taken back a change once.
- You have done one [upgrade](upgrade.md), and gone back.
