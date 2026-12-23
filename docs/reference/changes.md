# What changes when you apply again

An upgrade alone takes nothing away from what runs. But a new release can read your files more strictly, and then the next `kermanich plan` shows it, or refuses the files. This page says what to look for before you apply for the first time after an upgrade.

So make a plan of each target soon after the upgrade, also if you have changed nothing:

```sh skip="needs two releases"
kermanich plan targets/production
```

## The next release

What is wrong in it: [Known faults](known-faults.md).

### Before the upgrade: did the installation begin without `--address`?

In the release before, members that joined later then never got a copy of the store. Look before the upgrade:

```sh skip="needs two releases"
kermanich member list
```

If a member stands there as `catches up` and `not heard`, there is only one copy of the store, on the first machine. The upgrade repairs that:

1. **Make a backup first**, on the first machine: `kermanich backup now`. [Set it up](../operate/backup.md) if you have none, and keep it outside of these machines.
2. **Then do the [upgrade](../operate/upgrade.md), with the program from the new folder.** With `--plan` it names such members. They come first, one after the other, and each gets the whole store. The first can take a minute or two.
3. **Look again** with `kermanich member list`: every member has to be `up to date`. With three members all three vote then. With two, the second one stays at `catches up`, and that is right: it has the whole store, and votes when there is a third.

If you want to go back, take the program from the new folder for that too: `/root/new/kermanich upgrade back`. A member that got the store keeps it.

This ran on virtual machines with two and with three members, forwards and back, with the programs of the release before. Nobody has tried it with five members, or with `--without`. Your programs go on meanwhile. An installation that begins with this release does not have the fault.

### In your files

| In your files | What happens now | What to do |
|---|---|---|
| `allow` of an `Entry` | It works. Before, it was accepted and did nothing. A list that is stored already counts from the next applied plan of the `Entry` on. The plan names each `Route` that stops then | Look whether every namespace with a `Route` stands in the list, or take the list out |
| Two Routes in different namespaces with the same host | The older `Route` has the host, and a plan with the other one is refused unless the owner lets it in. Before, the machines refused the whole list of routes in this case, so changes of all others were stuck. They go through now, right after the upgrade | Write `share: [/pay]` in the `Route` that had the host first, with the namespace of the other one. [Several teams behind one entry](../concepts/network.md#several-teams-behind-one-entry) |
| `entry` of a `Route` | Refused. It was accepted and did nothing | Take it out. All Routes go to the one `Entry` |
| `notSecret` of a `Config` | Refused. It was accepted and did nothing | Take it out. If `check` takes a value for a secret, put it into a `Secret` |
| `access` of a `Postgres` that lists a program with one role, while the program uses another | The plan is refused. Before, an entry took nothing away: a program listed as `reader` still got `app`. What runs goes on until the next applied plan, and `kermanich status` names each such program | Give the entry the role that the program uses, add a second entry, or write `access: reader` in its `uses`. After you took a role away, [change the password](../concepts/secrets.md#who-may-use-a-database-and-as-what) |
| an `image` whose digest is only zeros | Refused. No such image can exist, so no copy ever started | Name the image |
| `keepVersions` of a `Secret` with another value than the default | Accepted, and each plan says that it has no effect yet | Nothing |

What is stored stays as it is and goes on. Only files that still have these fields are refused.

**A delete that needs a permit** works differently right after the upgrade, without a new plan. Until somebody signs, the object works as before, however long that takes. It is served, replaced and scaled, and its rules and addresses stay. Before, it stopped at once, and after an hour many deletes went without a permit.

- What waits when you upgrade comes back by itself. What is gone already comes back when you put the files back and apply.
- Look at `kermanich status` after the upgrade, and answer the questions there: [Approve a loss](../operate/approvals.md#many-at-once).

### New secrets and encrypted volumes on several machines

**Repaired.** With several members, a new generated secret or a new encrypted volume could stay "not ready", with the words `a standby of OpenBao does not know this version`. That happened while the core led on one member and OpenBao was active on another, which is normal after an upgrade or a restart. Now it makes no difference for them which members these are. For [a backup of the installation](known-faults.md#a-backup-of-the-installation-may-lack-the-newest-secrets-or-fail-on-several-machines) it still can.

Seen on four virtual machines: with the version before, both were still not ready after 2 minutes. After the upgrade they were ready, and two new ones were ready within a minute. The volume lay on the disk of a machine. For volumes of the classes `ceph` and `aws` this was not tried on machines.

You need not do anything. What waited goes on by itself after the upgrade. A secret or a key that is there already is never made anew: if OpenBao cannot say for sure whether it is there, kermanich waits and says so. If the key of a volume is really gone, it asks you, as before.

### A delete that has begun and waits for a signature

**Repaired.** In the version that was published early on 23 December 2026, the core wrote to its disk about ten times a second for each such question, for as long as it was open. Nothing was lost, and nothing was deleted without a signature. Now it writes nothing while it waits.

This was counted in a test with simulated machines, and not on real ones. You need not do anything. It ends with the upgrade of the core, and the questions stay open until somebody [answers them](../operate/approvals.md).

### Programs that write a lot to a Volume

**Repaired, except for a `volumeGroup` that lies on a file** (see "What is left"). Before, a program that wrote a lot at once could be ended with `OutOfMemory`, although it needed little memory itself. What it wrote waited in its memory for the disk, and counted against its limit. With `64Mi`, and a file as the disk for volumes, 1 of 25 writes of 1.6 GB came to their end. Now the machine makes such a program wait for the disk shortly before it reaches its limit. That is a second, softer limit, which kermanich sets by itself.

Counted on virtual machines with the repair: 61 of 61 writes with `64Mi`, and 155 more with `16Mi` to `1Gi`. None was ended. In a part of them the disk stood still for up to 3 seconds at a time.

The store of kermanich on the same disk is about as fast as before. Beside four programs that write without end, 99 of 100 of its writes were on the disk within 69 ms, and 66 ms before. The four programs wrote about twice as much as before. The numbers and how they were made: `spec6-protection.md` in the repository `core`.

**From when.** Right after the upgrade, when the agent starts again. It holds for programs that run already, without a restart of their own, and for the file for volumes while it is in use. You need not apply anything.

A program that needs most of its memory for itself does not have to wait, on purpose. If one begins to need it, the agent takes the softer limit away within about half a second.

What is left:

- **A file system without direct access.** If the file for volumes lies on one, the volumes work, but the fault stays: 2 of 5 writes came to their end. The agent says so in its log. ext4, tmpfs and overlay can do it, ramfs cannot. ZFS was not tried. A disk of its own does not have this question: [`volumeGroup`](settings.md).
- **A `volumeGroup` that lies on a file,** such as a practice disk: [known fault](known-faults.md#a-program-that-writes-a-lot-is-ended-when-its-volumegroup-lies-on-a-file).
- **Programs that need nearly all of their memory get slower.** One that holds 62 of its 64 MiB took 2.4 seconds for its work and not 0.6, in one run. Give such a program more memory.
- **While the agent hangs**, it cannot take the softer limit away, and such programs stay slow for longer: 2.7 to 5.0 seconds and not 1.4 to 2.5, and up to 30 seconds and not 0.1 in a test outside of kermanich, in which nobody took the limit away at all. An agent that has ended is back after 0.2 seconds.

### With things in AWS

This was tried with a simulated account, not in a real one.

- **What was wrong.** In the release before, a delete that waited for a signature could already take things out of the account, for example after another member began to lead: DNS records, listeners, target groups and the policy of a bucket. Buckets, disks, the balancer and machines stayed, because each of them needs its own signature. Now nothing changes in the account until somebody signs.
- **After the upgrade.** Listeners, target groups and the policy of a bucket come back by themselves with the first new core. A `Service` and a `Domain` come back only when your files name them again, and the DNS records come with the `Domain`. So the name of a site works again only when its files are back.
- **Before the upgrade.** A question whether a machine of a [NodeGroup](kinds/NodeGroup.md) may be deleted can be out of date: it stayed open when the number in the file went up again. So look whether your files still want the machine before you sign. Now the machine stays, and the question goes away.
- **A question about a machine of a group stays** until a person answers it, also when its reason is gone. Before, such a machine could be deleted without an answer, once it was empty.

The last two are read from the code of the release before. Nobody has seen them happen.
