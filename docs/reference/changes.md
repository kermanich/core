# What changes when you apply again

An upgrade alone takes nothing away from what runs. But a new release can read your files more strictly, and then the next `kermanich plan` shows it, or refuses the files. This page says what to look for before you apply for the first time after an upgrade.

So make a plan of each target soon after the upgrade, also if you have changed nothing:

```sh skip="needs two releases"
kermanich plan targets/production
```

## Since the night of 24 December 2026

What has changed since the sources that were published in that night (`core` 100f41d). What is still wrong: [Known faults](known-faults.md).

### Blocking a person stops their keys and roles too

**Repaired.** `kermanich person block` ended only what came through the sign-in provider. With a key, or with a login of the same name on a member, a blocked person still got in, with all their roles. Now the name is shut out everywhere, and what is open ends within a few seconds. The command says what it stopped, and works also for somebody who never came through the provider.

**This counts for people whom you have blocked before.** Their keys and roles stop as soon as the new core runs, and you do not have to block them again. During the upgrade a member that still has the old core may still let such a key in, so look at it as closed only when all members are upgraded: [what to do until then](../operate/upgrade.md#if-you-have-blocked-somebody). If a program uses the key of somebody who is blocked, it stops working: look at `kermanich person list` and `kermanich key list` before you upgrade, and give the program a key of its own name.

`kermanich person remove` takes the keys of the name away too. Before, a later person with the same name got them. **Keys of people whom you removed before are still there:** compare `kermanich key list` with the people you know.

Their signature as an approver is another thing and still counts: [When somebody leaves](../operate/people.md#when-somebody-leaves).

### The first role asks before it takes something away

**Changed.** The first `kermanich role grant` or `kermanich share` ends the time in which every namespace may use every name and every cloud account. If one of them is in use without a share, the command now changes nothing and lists them. `--keep` gives the missing shares in the same step, `--yes` goes on without: [Before the first role](../operate/people.md#before-the-first-role). The same goes for `kermanich share zone` or `account` with `--remove` when something in use needs the share: a script that means it adds `--yes`. A script that gives the first role in an installation with a `Domain` or an account needs one of the two. A `kermanich` on your computer that is older than the core does not know them: bring the new one, or give the command on a machine with a core.

If a share is missing later, `kermanich why` and `kermanich status aws` name it. Before, they advised `manage: true`, or said that the account is managed.

### After a restore, what was allowed before is asked again

**Repaired.** The backup of the installation also holds signatures that were given and not used yet. If you restored it and let it work within an hour of such a signature, it deleted without asking, even if somebody had taken the deletion back since the backup. Now `kermanich status` shows the question again, and nothing that destroys data goes on without a new signature. That holds also for a deletion that had begun.

**Changed.** After a restore everybody signs in again. Tokens for new machines and members, and jobs of CI that ran at the time of the backup, are not accepted any more: make a new token, and run the job again.

### Machines that ran on come back to a restored core

**Repaired.** When the core was lost and restored from a backup, a machine that ran on refused it for ever, because the restored core has a new key. Now a person on that machine can say that the old core is gone: `kermanich-node new-core`. It keeps its keys, its programs and its disks: [Machines that ran on](../operate/restore.md#machines-that-ran-on). `kermanich-node new-keys` now refuses a core that the machine does not know, before it changes anything.

**New.** `kermanich-node copies` lists the programs of a machine, and `kermanich-node stop-copy <id>` ends one. That is for programs that were started after the backup, which the restored core does not know. `kermanich status` names them, and nothing ends them by itself.

Seen on five virtual machines, with disks of the machines and with Ceph.

### After a restore, volumes change again

**Repaired.** After a restore of the core from a backup, the machine of a volume could know a later order than the core. It then passed over what the core said, for example a new size, and the volume waited for ever. Now the core goes on after the last order of the machine. It never does that to delete a disk: [Their volumes](../operate/restore.md#their-volumes). Seen on virtual machines for disks of the machine and for `ceph`, and with simulated ones only for `aws`. Disks of test environments and captures are not covered.

`kermanich status` also names an agent that is too old for an order. Before, it said that this goes on by itself too.

### A database stays ready while old passwords wait

**Repaired.** After `kermanich operate Postgres/<name> rotate` the old passwords are deleted, and that can wait for your signature. Until you had signed, the database said `not ready` although it ran, and further changes of it waited too. Now it stays `ready`, changes go on, and `kermanich why Postgres/<name>` names each old password with the command that signs for it: [New passwords](../develop/database.md#new-passwords).

### No false `PlanWasWrong` after a change of `extensions`

**Repaired.** After a change of the list `extensions` of a `Postgres` that already runs, the condition `PlanWasWrong` said that the plan had been wrong, and asked you to report it. Nothing was wrong. An extension that is really missing is still reported.

### A patch from files goes to the environment that you name

Only in an installation for tests: production refuses every patch.

**Repaired.** `kermanich patch --from <folder>` ignored `--namespace`, and the patch lay over the target that everybody uses. Now the name of a [test environment](../develop/test.md) sends it there. Without a namespace, or with the one that the `target.yaml` of the files names, it goes to the target, as before. Seen on a virtual machine.

**Changed.** Any other namespace is refused, and so is an empty one. The same goes for the variable `KERMANICH_NAMESPACE`: a script that sets it to another namespace, or to nothing, worked before and stops now. Take the variable away there, or name an environment. `kermanich env list` shows them.

**Did it happen to you before?** `kermanich patch list` shows a patch over your target. `kermanich patch drop --namespace <namespace>`, with the namespace from the list, takes it away, and what the files say runs again. If the patch added a volume or a database, its deletion asks for a signature. We tried that only for other patches, and the signature only in tests without machines. In a small environment, dropping several within an hour [can ask too](known-faults.md#dropping-patches-can-block-a-small-test-environment).

### A patch does not wait for the watch

**Changed, only in an installation for tests.** A new version is watched for 30 minutes, and the next change waits for that. A patch, and the end of a patch, now end the watch by themselves. The version to go back to stays the last one that was watched to its end. In production nothing changes.

### `kermanich plan` puts in brackets how sure it is

**Changed.** Each line ends with `[exact]`, `[estimated]` or `[cannot be checked: …]`. Before, the word ran into a longer text before it. Scripts: use `--json`, which stays as it was.

### `kermanich why` says what to do when there is no room

**Changed.** For a pool of test environments that makes no more, and for volumes and copies without room, it now says what you can do. Before, it said that there was nothing to do.

### One signature for a whole plan

**New.** `kermanich approve --plan <number>` signs for everything that waits with one plan, also for what it would ask about only later, when nobody needs an object any more. Parts such as the disks of a database still ask when it is their turn. `kermanich status` shows the number: [Many at once](../operate/approvals.md#many-at-once). After an upgrade it works only once you have run `kermanich upgrade finish`.

## Published in the night of 24 December 2026

The sources of that night (`core` 100f41d). "Before" means the ones of the morning of 23 December (`core` 67ed8e2).

### `kermanich upgrade` wants a good backup first

**Changed.** Before the first step it looks for a backup of the installation that is good and less than an hour old, and makes one if there is none. If it cannot, it stops with nothing changed: [set one up](../operate/backup.md), or say `--without-backup "<reason>"`. An installation for tests goes on without. A script that upgrades with `--yes` stops at this too.

It also stops if the OpenBao of a member has no contact with the others. Before, such an upgrade stopped half-way.

### `backup setup` refuses the place that you restored from

**Changed.** After a restore, the old installation may still be alive and make its backups there. Before, `kermanich backup setup` took the same place again. Then both wrote there, and each removed old backups of the other. Now it is refused, and nothing is written or removed in the old place: choose [a new one](../operate/restore.md#6-make-it-whole), for example another prefix in the same bucket.

If the old installation is gone for good and you want the old place back: `kermanich backup forget-old`, and then `kermanich backup setup` once more. The same is needed when you move from one place to another and then back.

Did you restore with a release before this one, and set up the old place again? Then run `kermanich backup setup` with a new place on every member. A member that has a place already keeps its recovery key.

### A database on another machine than the core that leads

**Repaired.** In an installation where namespaces are closed for each other, two things failed when a database ran on another machine than the core that leads: orders to the copies of a `production` database did not arrive, and the deletion of any `Postgres` could not reach the server any more. Both ways are open now, and a running database is not restarted for it. On virtual machines the last `dev` database of a namespace was gone after 5 seconds. Before, it stayed at `retiring`.

The port for these orders, 8099, is open only for the machines with a core. A `NetworkPolicy` cannot open it for others, also not with `to: any`.

### A disk does not leave its machine without its key

**Changed.** Before a volume of `class: ceph` or `class: aws` goes to another machine, the core asks the secret store for its key. If the store has lost it, or does not answer, the disk stays, and `kermanich why Volume/<name>` says what to do. Before, the last key was deleted with the move, and nobody could open the disk again. Tried with simulated storage only.

**If you have ever restored an older backup of the secrets,** the store may lack the key of a volume that was made after that backup. The version before this one does not say so, and `kermanich node drain` deletes the last key there. So upgrade first, and drain or remove machines with such volumes only after that. This was read in the code, and nobody has reported it.

### A lost volume comes back from its backup

**New.** The question about a lost `Volume` has a third answer when the volume has a backup: `kermanich answer <question> from-backup`. The same volume comes back with its files: [Backup of volumes](../operate/volume-backup.md#3-bring-it-back). It was tried on a virtual machine with disks of the machine, and for `class: ceph` only with a simulated cluster.

### An empty volume after a dead disk

**Repaired.** The disk for volumes of a machine dies, the machine itself lives, and a new disk is in. You answer the question about a `Volume` with `create-empty`. Before, the same question came back at once, and the program went on waiting. Now the volume is made: [A disk is dead](../operate/dead-disk.md).

The core and the agent both have to be new. With an old agent the question offers only `look-again`, and says that the agent is too old.

The same is repaired for volumes of the classes `ceph` and `aws`. There it was only tried with simulated ones, without a real cluster and without a real account.

### A `Volume` with `class: aws` on the first machines

**Repaired.** This was tried with a simulated account, not in a real one. AWS does not let kermanich give disks to machines that have a core, on purpose. Before, `kermanich why` asked for a label on them, and with that label AWS refused for ever. Now such machines are never chosen, and `kermanich plan` and `kermanich why` say what helps: a [NodeGroup](kinds/NodeGroup.md), or leaving `class: aws` out. If you have set the label `ec2-instance` on such a machine, you can take it off again, unless it has such a disk.

### A second change of a `Service` says why it waits

**Changed.** A new version is watched for 30 minutes, or for what `rollout.watch` says, and a second change waits until that is over. This has not changed. But nobody was told: `kermanich patch` ended after 10 minutes with "0 of 3 copies run as asked", and `kermanich why` said that everything is as described. Now `patch`, `why` and `status` say that the change waits, and name the two ways to end it: `kermanich rollout skip` if the version that runs is good, and `kermanich rollout back` if it is bad. `kermanich status --json` lists such changes under `later`.

### `PlanWasWrong` for a database, without a reason

**Repaired.** After a change of `backup` of a `Postgres`, `kermanich status` said that the plan had promised something else, and asked you to report it. The change had been made as planned. A word of the engine had the name of this field and meant something else.

In this version that is so for `backup` only. After a change of `extensions` the same message still came, and that is [repaired since](#no-false-planwaswrong-after-a-change-of-extensions).

### A database that is gone was called ready

**Repaired.** The server of a database lost its disks and came back within half a minute with empty ones. `kermanich status` went on saying that the database is ready, for 4 to 6 minutes, and only then asked what to do. Nothing was made or deleted in that time, but nobody was told, and programs could not reach it. Now kermanich looks again as soon as the server is back.

The release before has the same fault. That was read in its code. The fault itself was seen on a machine with a later state, and the repair has a test with simulated machines. You need not do anything.

### Backups on several machines

**Repaired.** The backup took the secrets from the OpenBao on its own machine. That one could be behind the others, and then the newest secrets and keys of encrypted volumes were missing in a backup that was called good. Now they always come from the OpenBao that is active. If none can be reached, there is no backup, and `kermanich doctor` says so.

You need not do anything: within 15 minutes after the upgrade a new backup is made, also if nothing has changed. Look for it with `kermanich backup list` on the member that leads. The members have to reach each other on port 8200, as they do already.

You also hear sooner that backups fail: `kermanich status` and the [alert](../alerts/backup.md) say it after 1 hour. Before, it was 2 and 3 hours.

Tried on three virtual machines, with a firewall that let nobody reach port 8201 of the member that made the backup. The release before made a backup without the newest secret and without the key of the newest volume, and called it good. This one made a backup with everything, and both were restored on an empty machine to see it.

### Disks of AWS are not worn

**Repaired.** Disks of EBS know nothing of spare room and report 0 % of 0 %. `kermanich` read that as "worn: 0 % of its spare room is left" and advised to replace the disk. With `drain: {disk: worn}` in an [`Upkeep`](kinds/Upkeep.md) it would even have moved the programs away. This was seen with a simulated disk that answers the same, not in a real account.

### Certificates that the installation signs itself

Until now each machine signed the pages without a certificate of a public authority with a root of its own. From the next release on there is one root for all machines. It is made after `kermanich upgrade finish`. If your installation has a `Route` already, it signs nothing until you say so: until then browsers show the same as before.

**If your `Entry` has `nodes`,** only the machines that it chooses get the common root's certificates and their keys. The others go on with their own root, so callers should not come there. Before, `nodes` said only which machines may have the addresses. This was tried only with simulated machines.

| Who | Before you upgrade | After `kermanich upgrade finish` |
|---|---|---|
| You have installed `/var/lib/kermanich-node/edge-ca.pem` of a machine somewhere | Note where: browsers, phones, programs that call the pages. Nothing else | Install the new root there: `kermanich authority root 1 > root.pem`. Then switch: `kermanich authority use 1` |
| Nobody has installed such a root | Nothing | `kermanich authority use 1` |
| All your pages have a certificate of a public authority | Nothing | Nothing |

Whoever does not have the new root when you switch sees a warning in the browser. All steps: [Upgrade](../operate/upgrade.md#if-you-have-installed-the-root-of-a-machine).

What you do before:

1. Run `doctor` of the new release. It changes nothing: `/root/new/kermanich doctor`.
2. Make a backup.
3. Read the plan: `/root/new/kermanich upgrade --from /root/new --plan`. It also says which machines have a root of their own.
4. Look that every member is on. With three members and one of them off, the upgrade does not begin.

### A leader without a vote

**Repaired.** In the release before, a member that was taken out went on leading without a vote if the lead of the core came to it in that very moment. With five members it could then stay at three votes. Orders and answers went on, but only one more member could fail, and not two.

Now such a member gives the lead to one that votes, and all five get their votes. An installation that already stands like this comes out of it with the upgrade. You need not do anything.

Until the upgrade, [`kermanich member hand-over`](commands.md#kermanich-member-hand-over) on the member that leads ends it too.

The fault came about by itself only with simulated machines. On virtual machines it did not come in 44 tries, so there it was set by hand, with four and with five members of the release before. `member hand-over` ended it both times. The upgrade ended it with five members, when it restarted the core that led. That the new core gives the lead away without a restart was seen only with simulated machines.

### Nobody is taken out while another member is away

**Repaired.** In the release before, a member could be off while others were replaced one after another. When it came back, it took the new ones for strangers. If the last one that it knew was lost too, nobody led any more, although enough members ran. Nothing was lost, but it needed a person: [They run, and nobody leads](../operate/lost-members.md#they-run-and-nobody-leads).

Now `kermanich member retire` is refused while a member that votes and stays is `silent`, or has not got the newest list. The answer names it. Bring it back first, or take it out.

If two of five machines are dead, neither can go alone. Name both: `kermanich member retire m4 m5`. Three members remain, or the new ones take their places if they have caught up. All members need the new release for it.

`kermanich status` now says without a leader which is the last record on this member, and which others do not know it. `kermanich doctor` has a new line `members`.

### `member retire` says how far it came

Taking a member out has two parts: first the store counts without it, and then OpenBao does. If the lead moved in between, or the answer was lost, the member could be out although the command ended with a fault, and OpenBao was not asked.

Now every such fault begins with what is true: the member is out of the store already, is still a member, or nobody leads and nobody knows. And it names the next command. For OpenBao that is `kermanich member retire <address of the machine>`. Doing it twice does no harm.

OpenBao counts its own votes, and a new member gets one there only after about ten seconds. Before, a member could be taken out while another one was off and the new one had no vote yet. Then OpenBao had no majority, and no secret could be written. Now this waits up to 20 s for the vote, and otherwise refuses and says who does not answer. **Leave the old member on until the command has ended well.**

### `up to date` counts the secrets too

The secrets of a member are in its OpenBao, which has votes and records of its own. Before, `kermanich member list` said `up to date` for a new member whose OpenBao had not caught up yet. Whoever retired the old ones then, or went on with that member alone, could lose secrets.

Now `up to date` means both. Otherwise the list says why: `OpenBao: no vote yet`, `OpenBao: 12 records behind`, `OpenBao: silent`, `OpenBao: cut off`, `OpenBao: nobody leads`, or `OpenBao: not known` for a member with an older program. `cut off` means that this OpenBao has no contact with the one that leads. It shows after some seconds, also if no secret was stored since. `kermanich member retire` waits up to 20 s for this and is refused after that. It is refused too if the port 8201 of a member that stays takes no connection. In an installation with several releases at once, finish the upgrade first.

`kermanich member alone` tries everything on a copy first, and stops without a change if a secret is missing here: [The majority is lost](../operate/lost-members.md#3-let-the-last-one-go-on-alone).

A restore looks for more now, too: also for the keys of the backups of volumes and databases, for the keys of certificates and their root, and for older versions that a program still uses.

### A secret whose value is gone

**Changed.** The question `SecretLost` now says that programs which have the value already keep it on their machine, and for a value that a person stored it names the command that stores it again. That also ends the question.

### A Ceph image that another machine took

**New.** The alert [`volume:<volume>/taken`](../alerts/volume-taken.md) comes after a minute if the image of a volume was taken away from the machine that uses it. Before, the program went on without a word and its writes failed. It was tried only with a simulated cluster.

### A decision about a lost volume stays

**Repaired.** You had decided to begin a lost volume anew, and then a late "ready" for the order before came from the machine. Then the decision was forgotten, and the question could come back.

### A damaged snapshot of the store

**Repaired.** A member that had just taken over the state of another one could fail to start once, if that file was damaged on its disk. It started by itself at the next try. This was seen only in a simulation.

### One word for a member that is away

`kermanich member list` has one word for a member that is away: `silent`. Before, it was `not heard` if the one that leads had not heard it since it leads.

### `status` answers when the machine that led is off

**Repaired.** If the machine that led was switched off and no majority was left, `kermanich status` could end with "the core did not answer within 1.8 s", for as long as that lasted. The core tried to reach that machine and waited too long. Now it says that nobody leads, why, and which record is the last one here. Nothing was broken by this, and until the upgrade `kermanich member list` answers in that state.

### Give the lead to a certain member

`kermanich member hand-over --to m2` gives the lead of the core to that member and to no other. With `--plan` it only looks. It refuses, with the reason, if that member has no vote, does not answer, is behind, or has a disk that is nearly full. Then the old one goes on leading.

It is an order for once: the next election may choose another member. All members need the new release for it.

On three virtual machines it went in all six directions, while all three took orders. None of about 2,000 orders failed, and there was never more than a quarter of a second between two of them.

### Rights: where a role counts

**Changed.** `kermanich role grant` and `kermanich person accept` now say whether a role counts in one namespace or in the whole installation. What a role may do has not changed.

If you have not given any role yet, read [Before the first role](../operate/people.md#before-the-first-role) first. The first one limits names and accounts of all namespaces. That was so before too.

### Two machines with one name

**Repaired.** After a full restore onto a new machine that has the name of the dead one, there are two of that name. Commands such as `kermanich node drain` meant the older one, which is dead, and said nothing about it. Now they mean the living one, and `kermanich node remove` asks which one. Every command also takes the ID in place of the name.

### What is new

Nothing of this begins by itself. You have it when you ask for it. **Most of it can be used only after `kermanich upgrade finish`**, because the old programs cannot read it: backups of volumes, environments for tests, and certificates on your own servers. Until then they are refused, and the text says so. The whole list: [Look at it for some days](../operate/upgrade.md#4-look-at-it-for-some-days). A new installation has them at once.

- [Certificates that browsers trust](../operate/certificates.md), also on your own servers: from a public authority that speaks ACME, through port 80 or through your DNS, or one that you bring. So far only a simulated authority has given us one. Try yours first with `rehearse`.
- [Backup of volumes](../operate/volume-backup.md), and a [backup server of your own](../operate/backup-server.md), which no database can use yet (planned).
- In an installation for tests: [environments for tests](../develop/test.md) that begin with the state that you captured, with libraries for Rust, Node, Go and Java, and in [CI](../develop/ci.md#tests-in-an-environment-of-their-own).
- [Machines of a NodeGroup that join by themselves](../aws/image.md), from an image that you make with `kermanich setup --image`. Not tried in a real account.
- `kermanich secret set` takes a value from a file, with `--file`.
- Alerts for [certificates that are not renewed](../alerts/certificate.md). They come by themselves if you have alerts set up. `alerts.off: [certificate]` in the `Telemetry` ends them.
- `kermanich release get` also brings the image that a `Route` needs, for servers [without internet](../operate/offline.md). There is no release to get yet (planned).

## Published on 23 December 2026

The sources in the morning of that day. "Before" means the ones that were published until then.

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

**Repaired.** With several members, a new generated secret or a new encrypted volume could stay "not ready", with the words `a standby of OpenBao does not know this version`. That happened while the core led on one member and OpenBao was active on another, which is normal after an upgrade or a restart. Now it makes no difference which members these are, also [for backups](#backups-on-several-machines).

Seen on four virtual machines: with the version before, both were still not ready after 2 minutes. After the upgrade they were ready, and two new ones were ready within a minute. The volume lay on the disk of a machine. For volumes of the classes `ceph` and `aws` this was not tried on machines.

You need not do anything. What waited goes on by itself after the upgrade. A secret or a key that is there already is never made anew: if OpenBao cannot say for sure whether it is there, kermanich waits and says so. If the key of a volume is really gone, it asks you, as before.

### A delete that has begun and waits for a signature

**Repaired.** In the version that was published early on 23 December 2026, the core wrote to its disk about ten times a second for each such question, for as long as it was open. Nothing was lost, and nothing was deleted without a signature. Now it writes nothing while it waits.

Counted on virtual machines with one core, with one such question open: the published version wrote 34 MB in 10 minutes, the repaired one nothing. After the upgrade the same question was still open, and in the next 5 minutes nothing was written.

You need not do anything. It ends with the upgrade of the core, and the questions stay open until somebody [answers them](../operate/approvals.md).

### Programs that write a lot to a Volume

**Repaired, except for a `volumeGroup` that lies on a file** (see "What is left"). Before, a program that wrote a lot at once could be ended with `OutOfMemory`, although it needed little memory itself. What it wrote waited in its memory for the disk, and counted against its limit. With `64Mi`, and a file as the disk for volumes, 1 of 25 writes of 1.6 GB came to their end. Now the machine makes such a program wait for the disk shortly before it reaches its limit. That is a second, softer limit, which kermanich sets by itself.

Counted on virtual machines with the repair: 61 of 61 writes with `64Mi`, and 155 more with `16Mi` to `1Gi`. None was ended. In a part of them the disk stood still for up to 3 seconds at a time.

The store of kermanich on the same disk is about as fast as before. Beside four programs that write without end, 99 of 100 of its writes were on the disk within 69 ms, and 66 ms before. The four programs wrote about twice as much as before. The numbers and how they were made: `spec6-protection.md` in the repository `core`.

**From when.** Right after the upgrade, when the agent starts again. It holds for programs that run already, without a restart of their own, and for the file for volumes while it is in use. You need not apply anything.

A program that needs most of its memory for itself does not have to wait, on purpose. If one begins to need it, the agent takes the softer limit away within about half a second.

What is left:

- **A file system without direct access.** If the file for volumes lies on one, the volumes work, and the agent says so in its log. In a test on ramfs, small programs that wrote a lot were still killed: 2 of 5 writes came to their end. We do not know whether other file systems without direct access do the same. ext4, tmpfs and overlay have it, ramfs does not. ZFS was not tried. A disk of its own does not have this question: [`volumeGroup`](settings.md).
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
