# Move to new machines

New servers take the place of the old ones, while everything runs. First the new ones come, then the old ones go.

## 1. Bring the new machines in

- **As many members as before**, one at a time. Each new one takes the place of an old one: [add first, then retire](dead-machine.md#5-put-a-new-machine-in-its-place). Wait until `kermanich member list` says `up to date` for all before you go on to the next.
- **The others** as [machines for programs](add-machine.md).

All of them under new names. After each member look at `kermanich doctor` on it: the [backup](backup.md) has to work there too.

## 2. Move what has no disk

For each old machine:

```sh skip="runs in the guide for one more machine"
kermanich node drain <machine> --why "it is replaced" --wait
```

It takes nothing new, and copies of a `Service` start elsewhere before they stop here.

## 3. Move the disks

A disk on a machine cannot move with its program. So decide for each:

| What | How |
|---|---|
| `Volume` with `class: ceph`, or on NFS | It moves by itself |
| Numbered copies of a [StatefulService](../reference/kinds/StatefulService.md) that copy their data from each other | One number after the other: `kermanich operate StatefulService/<name> replace` gives a number up and makes a new one with an empty disk elsewhere. Go on only when your program says that the new copy has everything |
| `Volume` on the machine | Make a new `Volume` under another name on a new machine. Stop the program, copy the content with a program of yours, and let the `Service` use the new one |
| `Postgres` with `class: dev` | `pg_dump`, a new database, and load it there |

> **Keep the old disk until you have looked at the new one.** Deleting a volume needs a [signature](approvals.md), and for 7 days it can be taken back.

## 4. Take the old machines away

When `kermanich node list` shows nothing on a machine any more:

1. On it: `systemctl disable --now kermanich-node`.
2. On a member: `kermanich node remove <machine>`.
3. Wipe its disks before they leave the building. They had your data and your keys.

## 5. What else knows the old machines

- **Your DNS**, if it names machines and not [an address that moves](addresses.md).
- **Your routers**, if they speak BGP with the machines.
- **Firewalls**, and the list of who may reach the NFS server.
- **People:** the address in their `kermanich key use` was that of an old member. Look with `kermanich key list`, and give them a new token.

## Or everything at once

If the new place is far away, or nothing old may stay, stop the old installation and [restore it from the backup](restore.md) on the new machines. That takes a break, and you copy the content of all disks yourself.
