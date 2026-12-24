# Data and signatures

Most changes just happen. A change that destroys something that nobody can bring back waits for a person, who signs it with a key.

## What counts as data

| Kind | What a signature protects |
|---|---|
| [Volume](../reference/kinds/Volume.md) | Everything on the disk, and its snapshots |
| [StatefulService](../reference/kinds/StatefulService.md) | The disks of its copies |
| [Postgres](../reference/kinds/Postgres.md) | The database |
| [Bucket](../reference/kinds/Bucket.md) | The objects in it |
| [Secret](../reference/kinds/Secret.md) | The value |
| Types of AWS | What our list says for each type. **A type that is not on the list counts as data** |

Not only a delete can destroy. Keeping snapshots for a shorter time does it too, for example. The [reference](../reference/kinds/index.md) says for each field when a smaller value needs a signature.

A large number of deletes at once needs one as well, also without data: more than 10, or more than a fifth of a target, within an hour. A mistake in a file mostly looks like that.

**Until somebody signs, everything works as before.** A service whose delete waits is still served, replaced and scaled, its rules and addresses stay, and a job runs by its schedule. The question stays as long as it takes, also over an upgrade. Put the files back, and it is gone.

This limit is for one big mistake. A few deletes each hour without data go as your files say.

## Who can sign

Only an **approver**: a person whose public key an administrator has added. That is no [role](people.md). An owner of everything who is no approver cannot sign, and an approver with the smallest role can. A robot and a pull request never can.

The best key is one that nobody can copy, on a security key or in a phone. [How to become an approver](../operate/approvals.md).

## What is signed

The person sees a list: these objects, this loss, this installation, valid for an hour. **What you see is made from the very bytes that you sign.** Before the step happens, the object is looked at once more. If there is more to lose by then, the signature does not fit any more.

A signature works for that one step, once. Nobody can use it for the next delete.

## How long you can go back

| What | How long |
|---|---|
| A deleted volume | 7 days, or its `keepAfterDelete`: `kermanich undelete Volume/<name>` |
| An older state of a volume | As long as its `snapshots` say, on the same disk |
| An older version of a program | [Back](rollouts.md) at any time. It has no data |
| Everything else that was signed away | Not at all |

**A volume has backups when you write `backup:` to it**, into the bucket of `kermanich backup setup`: [Backup of volumes](../operate/volume-backup.md). A `Postgres` has none yet (planned), so take copies with `pg_dump`. The [backup of the installation](../operate/backup.md) itself has your wishes and your secrets, and none of your data.

## When a machine is gone

A volume on a machine is there once. If the machine does not answer, nobody knows whether the program there still writes. So the program does not start elsewhere with an empty disk, and not a second time either. It waits until the machine is back, or a person says that it is dead: [A machine is dead](../operate/dead-machine.md).

## AI agents and robots

Give them the role `developer` or `planner`. They can change programs, and plan everything. What destroys data stops at the signature, whatever they were told.
