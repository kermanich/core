# Spec 15: test environments

**State, 2026-12-23:**

| Part | State |
|---|---|
| Test mode (section 3) | built. Simulated, against a real OpenBao, and on three VMs (`e2e/testing/run.sh`) |
| Patches on ordinary targets (section 4) | built. Simulated, and on three VMs. That a command returns only when the new program serves is newer than that run. `--parameter`, `patch move` and `--image` are planned |
| Capture with programs stopped, local disks (section 5) | built and simulated, on three machines with a rising number. On one VM: `e2e/trial/run.sh`. On three VMs: in `e2e/testing/run.sh`, not run yet. Ceph is planned |
| Pools, lending and reset, local disks | built and simulated. On one VM, three times on 2026-12-23: each time 200 of 200 tests by 10 takers with 2 environments, a power cut, 20 more, and an installation for production that refuses all of it (`e2e/trial/run.sh`). Several machines and Ceph: not on machines |
| The libraries, jobs of CI, `env keep` | built, not tried on machines |
| What is marked "planned" below | design |

A test borrows an environment, changes it, and gives it back. The next test finds it as if nobody had been there: same files, same data. Git is never touched.

```sh
kermanich env capture /test/shop --name seeded      # once: programs and data as they are now
kermanich env run shop -- npm test                  # takes one, runs the test, gives it back
```

## 1. Words

| Word | Meaning |
|---|---|
| test installation | An installation that was set up with `--test`. Only there does anything of this document exist |
| patch | Changes that lie over the commit that runs, with an owner and an end |
| capture | All data of a namespace at one moment, with the commit. Never written to. Also called "the original" |
| pool | Environments made from one capture, ready to be lent |
| environment | One namespace of a pool, with its own IDs and disks. Its secrets are those of the capture |
| base | The data of one environment right after it was made. Each reset begins from it |
| copy | A disk that an environment writes to. Made from its base, thrown away by a reset |

## 2. Attacks and accidents

Written first. Each gets a test in stage 2 that fails when its protection is switched off.

| # | What happens | What stops it |
|---|---|---|
| 1 | Somebody writes "test" into the store of a production installation | Four places have to agree (section 3). The machines and the courier read their own, and refuse |
| 2 | Somebody edits `installation.yaml` on one machine of production | The store, OpenBao and the other machines disagree. Nothing of this document works, and an alert names the machine |
| 3 | A patch gives a volume the name of a pool's disk, or renames one | Names count nowhere. Disks are known by ID, number and the mark in LVM |
| 4 | A forged row says that an ordinary volume is a copy | The node finds no mark on the disk and refuses. Only the command that makes a copy can write the mark |
| 5 | The store is restored from a backup and knows older numbers | A node sees the new `history` of the store, keeps everything, and refuses a number below the one it has. All leases are over, and all environments of the pool are made anew |
| 6 | The restored store takes a disk for a copy that a person has kept meanwhile | Keeping takes the mark off the disk first. The disk decides, not the store |
| 7 | The pool is deleted while environments are lent, or the core dies in the middle | Nobody gets a new one. Lent ones live until their time is over. Copies and bases go, the capture stays until a person signs |
| 8 | The files of the pool are missing or cannot be read | Nothing goes. This is the rule for every target |
| 9 | Two tests ask at the same moment | One transaction with a condition on the row. The second one gets another environment or waits |
| 10 | A test hangs, or its machine is lost | The lease ends, and the core resets by itself |
| 11 | A test comes back after its lease and goes on writing | Its rights ended with the lease. Every order names the number of the lease |
| 12 | A pull request from a fork asks for an environment | GitHub gives it no token, so it cannot sign in, except in a private repository whose owner has switched that on ([`spec12-release.md`](spec12-release.md), section 8) |
| 13 | The code of a pull request tries to reach other environments | The network is closed by default. The environments of one pool have the same secrets, those of another pool have others. `isolation: strong` for images that nobody trusts |
| 14 | Patched programs look healthy, and a `Promotion` carries their version to production | A target with a patch answers no promotion |
| 15 | A signature from the test installation is shown to production | It names the identity of the installation, as today |

**What nothing here stops:** whoever is root on a machine can delete its disks with `lvremove`, with or without kermanich. The protection of production against that is a backup elsewhere.

## 3. Test mode

`kermanich setup --test`. Without it, it is production. What exists today is production. It is never changed: whoever wants the other mode sets up another installation. `kermanich dev` is always a test installation.

**Where it stands.** All four are written by `setup` or by joining, and no command changes them:

1. **The identity in the store:** `test-…` instead of `…`. It is made at the first start and never written again. Every signature names it.
2. **`/etc/kermanich/installation.yaml`** on each machine: `mode: test`. Core and courier each read it themselves.
3. **OpenBao:** the root certificate for workloads has the name `<installation> test workloads`. It is made once, together with the store for secrets. The courier may read it and has no right to make another one.
4. **Every machine that the store knows:** the first one says what its `installation.yaml` says, the others what they wrote down when they joined.

- Only if all of them say test does a command of this document work. **Anything missing, unreadable or different counts as production,** and `status` has a note that says who says what.
- In the code, `control/src/mode.rs` alone gives out a `TestMode`, which nothing else can make. From step 3 on, every function that deletes without a signature takes one, as others take a `Pass` from `gate.rs`. So a way around it does not compile.
- What lies there already can always go: `patch drop`, and the end of a patch, do not ask for the mode.
- Machines that pin the identity, and refuse a core with another one, come with step 2.

**How it is shown.** The command line prints `This goes to the test installation lab` on stderr with everything that changes something. The head of `status` says it, and `status --json` has `mode: "test"`; without that field it is production. The console has a band and the word TEST on every page, and in the title.

**No way to production:**

| | |
|---|---|
| Backups | One of a test installation has a file that says so. `setup --restore` keeps the mode of the backup, and takes no `--test` |
| Joining | The kit for a second member and the answer to a machine that joins name the mode, and the new one takes it over. Refusing partners of the other mode: planned |
| Secrets | Each installation has its own OpenBao. Nothing reads from another one. **We cannot see that a person types a production password into a test installation.** `secret set` reminds of it there |
| Cloud account | Refused if anything in it carries the mark of an installation of the other mode, in both directions. An account without marks is accepted on the word of an owner, who types its number |
| Git | The same repository may serve both. A target names its installation, as today |
| Production data | Not carried over by any command. Seed data comes from your own job |

## 4. The patch

```sh
kermanich patch Service/payments image=registry.example.com/mocks/payments@sha256:…
kermanich patch Service/shop copies=3 --for 30m
kermanich patch --from targets/dev  # everything in which these files differ from what Git says
kermanich patch … --plan            # shows it and changes nothing
kermanich patch list
kermanich patch drop [<number>]
```

Paths are those that `kermanich get -o yaml` shows. `image`, `command`, `args` and `env` mean the main container. Nothing after the `=` takes a field away.

**A patch ends the watch of a rollout.** A new version is watched for 30 minutes, and the next change waits for that. A test cannot. So while a patch lies over the target, or when one ended since the watch began, another version takes its place at once, but not when only its secrets are new. The one to go back to stays the last one that was watched to its end, never the one that was cut short, and the log of the object says both. The end of a patch counts as well, or `patch drop` would wait half an hour. Asked is `mode::look`, all four places: in production nothing changes. Right after a reset nothing was ever watched. There, as in every first rollout, the first version of which all copies are ready is stable. A patch that comes before that has nothing to go back to, and if it does not work, `patch drop` is the way out. Prior art: Kubernetes has no watch, and a new template takes over a rollout in progress at once (`pkg/controller/deployment/sync.go`, `getNewReplicaSet`, v1.34.0); there going back is a person's step.

**The command returns when a test meets only the new state,** also for `patch drop`. `Ready` is not enough for that: right after the change it is still the answer about the state before, and during a rollout an old copy answers beside a new one. So it waits until

- each changed object has reached its new description, and each program that uses one of them as well,
- all copies run the wanted version and are ready, and no older one gets requests,
- every connected machine has confirmed that its list of copies is the new one.

It says what it waits for. After `--wait` (10 minutes, 0 for not at all) it ends with exit code 1, and the change goes on. It also ends if the new version went back, because that does not come by itself any more. A change that waits for a signature ends at once with code 3.

**Order of layers.** Each one sees the result of those before it:

1. the files of a package, at the commit that `target.yaml` names
2. `parameters`: defaults of the package, then those of the target, then those of a patch (`--parameter name=value`)
3. the overrides of the target
4. the patches, in the order of their numbers

A patch is kept as changes to the finished objects: a new value at a path, a path less, an object more, an object less. So it does not matter how a package is built. Lists and texts are replaced as a whole, as in overrides. The result goes through the same checks as files.

**What the objects were without any patch is kept next to it.** So a patch can end while the repository is away, after a force push, and on a target that was applied by hand. The rest of the target comes from the store, and only objects that a patch names can change or go.

`--from` compares with what runs without patches. It takes the place of the earlier patch from files, so whoever saves a file again has one patch and not ten. With `--namespace` and the name of an environment, the patch goes there, and the files are those of the target that the capture was made of. Any other namespace than that of the files is refused, and an empty one too.

- **One owner at a time.** Somebody else's patch on the same target is refused with who and until when: "two people need two environments". Only the owner and an operator end it. The same owner can lay several. If two set the same path, the later number counts, and `patch list` marks the earlier one as covered. Dropping the later one brings the earlier one back. A number is never used twice.
- **An end is always there:** 2 hours by default, 7 days at most, as with claims. In an environment it ends with the lease.
- **A patch cannot change** `target.yaml`, IDs of namespaces, or anything that counts for the whole installation: `Entry`, `Telemetry`, `Upkeep`, `NodeService`, `Domain`; nor what reaches other installations (`Promotion`, `TargetSet`) or an account of a cloud.
- **Loss:** removing a `Volume` from an ordinary target by a patch needs a signature, like removing it from the files.

**A new commit while a patch lies there waits.** The state is `Patched`: "commit 1a2b3c4d waits until alice's patch ends at 14:00". Otherwise a test would lose the ground under it. `kermanich patch move` (planned) puts the patches on the newest commit. If both changed the same path, it shows both values and changes nothing without `--over`. When the last patch ends, the target goes on to the newest commit like any other. Environments of a pool stay at the commit of their capture and never see a new one.

**Missing or unreadable never means "the patch is gone".** One row for each target lists the numbers of its patches and a checksum of them. A patch ends only when that list says so, in the same transaction that puts the objects back.

| What | Result |
|---|---|
| A patch is on the list and its row is missing, damaged, or from a newer release | the target holds its state, and `status` says so. A person ends it with `patch drop`. Then the files are applied again, also if the commit is the same. Without a repository the person applies them |
| What was there before does not fit any more when a patch ends, for example because another target took its name | the patch stays, `status` says why, and it is tried again |
| Core dies while a patch is laid | list, row and objects are one transaction. All or nothing |
| The test dies | time or lease ends the patch. The leader's clock counts. A clock that jumps ahead ends it early, which costs a test, not data |

**What people see**

| Where | What |
|---|---|
| `status` | `PATCHED /test/shop: 2 changes by alice until 14:00`, before anything else about the target. Its state is `Patched`, never `Applied` |
| `plan` of a patch | `patch 3 of alice` where otherwise file and line stand |
| `plan` for a commit | against what runs, with the note that patches lie over it |
| `why` | first line: "it runs a patch of alice and not what Git says", if the object or something it uses is patched |
| `history` | who, when, which changes, and how it ended |
| `patch list` | each change with both values, and which are covered by a later one |
| Console | a card on the overview, before what waits. Both values at each field: planned |

## 5. The capture

`kermanich env capture /test/shop --name seeded [--plan]`

**What is in it:** the content of every local `Volume` and of every disk of a `StatefulService` in the namespace and below it, the values of its secrets, the commit, and the finished objects. A `Postgres` of class `dev` is a server with such a disk, so all its databases are in it.

**Refused, with the name of the object:** a patch on the target, a rollout or run in progress, something that is not ready, NFS and `external` databases (not ours: `--without Postgres/crm` leaves one out, and the capture says so for ever), and everything in a cloud (later).

### What "one moment" means

**First version, programs stopped.** The moment is a stretch of time in which nobody could write:

1. The core marks the namespace as stopped. Copies end, those that use something before those that are used, so a database stops last and in the ordinary way. No `Job` and no schedule begins.
2. Every machine says for each disk: control group empty, unmounted, LUKS closed, and `closed for capture 7`. From then on **the agent itself refuses to mount it**, whatever anybody orders, until the core ends capture 7.
3. **Only when all disks on all machines are closed** does the core order the copies of them. Each machine makes its own.
4. **Only when all copies are there** does one transaction write the capture as complete. Then the core opens the disks, and the programs start.

No clock is involved. The copies are made at different seconds, and still hold the same moment, because between the last "closed" and the first "open" nothing changed on any of them. For the programs it is an ordinary stop.

| Disk | Closed means | The copy |
|---|---|---|
| Local | not mounted, no device open on it | thin snapshot, made writable for one step to give it a key of its own, then read-only |
| Ceph (after the first version) | not mounted. The image stays mapped on its one machine, which has the lock | what `from` does ([`spec10-ceph.md`](spec10-ceph.md)): that machine copies a snapshot inside the image into a new image with its own key. All bytes are copied, so the programs start again after the snapshot, and the capture counts only when the copy is complete. Ceph's own clones do not fit: they would have the key and the group name of their source |
| Postgres `dev` | its server has ended by itself, not killed | its disk |
| Postgres on several machines | the class is not built. Then: all copies stopped in order, only the disks of the leader (data and WAL) are captured, the others are made from it in each environment | refused until then |

- If a program had to be killed, the capture still holds one moment, but it is like after a power cut. It says so.
- If a machine is silent or a step takes more than 10 minutes, the capture is given up: disks open and programs start. Nothing incomplete is ever offered. Parts already made stay until somebody signs, like any capture: they are copies of real data, and the exception of section 8 does not cover them. `kermanich env captures` shows them with their size. `kermanich env drop <name> --namespace <path>` asks for one signature for all parts together. When they take room that something else waits for, there is an alert with that command. A silent machine keeps its disks closed until it hears that the capture is over.
- A core that dies is followed by one that reads the row and goes on, or gives up when the time is over.

**Second version, writes held (later).** No program stops. Every machine freezes the file systems (`fsfreeze`) and says so; when all are frozen, all copies are made; then all go on. The same reasoning holds, and the content is as after one power cut of all machines together. A machine lets go by itself after 10 seconds, and then its copy does not count and the capture fails.

**Proof.** Programs on three machines pass a rising number along: first into the database, then into a volume elsewhere, then into a third. In every capture, no later place may be ahead of an earlier one. After an ordinary stop with nothing on its way, all are equal. The test is repeated with step 3 not waiting, and has to fail then.

### Where it lies

- Under the name `cap-…`, marked read-only in LVM, never mounted, with a key of its own. So it survives the deletion of the volume it came from.
- The node never drops it to make room. Ordinary snapshots go at 80 %, captures never. The same holds for the base of an environment: it has a name of its own (`base-…`) and does not count as a snapshot, or a reset could lose what it begins from.
- **Deleting it needs a signature,** also when nothing uses it. While a pool uses it, it cannot be deleted.
- Environments with local disks run on the machines where the capture lies. `--to <machine>` sends it to others as well (planned). With Ceph they run anywhere. Making one there copies the capture in full, one after the other, because only one machine at a time may open the image of a capture. A reset is short again: base and copies of an environment lie as thin volumes in one image. That image needs room for three times the volume, because during a reset the base, the used copy and the new one are there, and a full pool stops all of them. (Design, not tried.)
- **A capture needs no repository any more.** The store has all its objects as they were, so a force push or a clean-up of the mirror takes nothing from it.
- When Git has moved on, a capture stays at its commit, which `env captures` names. That `env list` counts how far it is behind: planned. To renew it: let the target run the new commit with its migrations, then capture again. The pool changes over by itself as its environments come back.

## 6. The pool

```yaml
kind: TestPool
name: shop
spec:
  of: /test/shop                # the namespace that was captured
  capture: seeded
  ready: 2                      # prepared ahead
  most: 6
  longest: 4h                   # for one taker, however often it renews
  hosts: "{name}-{env}.test.example.com"
```

An environment is the namespace `/test/shop/shop-3`, with the objects of the capture and IDs of its own. Short names such as `payments` work inside as before. Environments are not part of the next capture of `/test/shop`.

- **Routes** get their host from `hosts`. Without it, a pool whose files have a `Route` is refused: two environments cannot have the same name.
- **Schedules are off** in an environment: a nightly job in the middle makes a test fail now and then, and nobody knows why. `schedules: true` switches them on.
- **Only kinds that lie completely in their namespace** are allowed. That is why an environment can go without asking an engine: a `Postgres` in it is not told to drop its database. The database goes with its disk, and that one passes the gate with all facts of section 8. This holds only if all four places say "test", the environment leaves and nobody keeps it, and every disk below the object is ordered with the mark of exactly this environment. If one of that is missing or cannot be said, the engine asks as everywhere. So a database that a patch adds on a server of somebody else (`class: external`) stays, is listed, and asks, and its environment stays with it. (Until 23 December the engine was asked, and the environment waited for a signature that nobody gave.)
- **What speaks for the whole installation or for other targets is not in it:** `Alert`, `NodeGroup`, `Promotion`, `TargetSet`, `Telemetry`, `Upkeep`. A second one would call people, order machines or roll out targets. `Domain` and `Entry` hold names and addresses that can lead to one place only, so a capture refuses them until somebody leaves them out by name.
- **Nobody is called for an environment.** A test may break what it holds. If a pool gets none ready, the pool is what is not ready, and that is told as for everything.
- **Limits** of the namespace of the pool count, as for everything.

**How one is made**

1. Namespace and objects under new IDs. **Secrets are not copied: each one refers to the value that the capture holds.** So nothing is lost with an environment, and no secret needs a signature when it goes. What that means:
   - All environments of a pool have the same values. **A test that changes a password at somebody else's service changes it for all of them.** For such a test, give each environment an account of its own, or leave the service out.
   - Nobody can type or rotate a value inside an environment. That is refused, and says to make a new capture.
   - A patch may add a secret there only if it is generated and has `onLoss: reissue`.
   - The capture made its own copies of the values when it was taken. The courier does that itself, only in test mode, and nobody sees them. So it does not matter if the captured namespace gets new ones.
2. Disks begin from the capture. Programs start.
3. The Postgres engine finds the mark of the captured database. The core tells every engine for which captured object this one stands (`copied_from`), so it takes over exactly what has the mark of that ID, and writes its own mark. For everything else it asks a person as before ("exists already and is not ours").
4. All is ready. The programs stop once more, and the state becomes the **base**. From now on names, marks and passwords fit, and a reset has nothing to repair.
5. Programs start, the checks of section 7 run, and it is `Ready`.

**States:** `Making → Ready`, for a reset `Stopping → Closing → Copying → Starting → Ready` (the first time with `Basing` before `Copying`), and from each of them `Unfit → Leaving`. Whether somebody has it is a lease beside the state. A kept one is out of the pool.

**Taking and giving**

- `env take <pool> [--for 1h] [--wait 10m]`, `env give`, `env renew`. By hand the lease is 1 hour. The library takes 10 minutes and renews every 3 while the test lives.
- **Fair:** whoever holds the fewest in this pool is first, then whoever has waited longest. A taker is a person or a CI rule. So a build with 50 jobs does not shut out a person. Those who wait ask again every few seconds. Who does not ask for 30 seconds has gone.
- An answer that was lost is no loss: the request carries a name, and asking again gives the same environment.
- **How many are prepared:** `ready`, and one more for each that waits, up to `most`. Room and limits come first.

**What makes one unfit:** a check of section 7 still fails after 15 minutes, a machine with a disk of it is lost, or a step of the reset takes over 5 minutes. It is thrown away and made anew, and `env list` says why. The same happens, without being unfit, to those that nobody has when the pool names another capture. If three in a row do not get ready, the pool stops making them and raises an alert.

**Keeping one:** `kermanich env keep shop-3 --why "bug 812"`. The core notes it and orders ordinary volumes in the same change, and each machine takes the mark off when it hears of it. Until then the core asks for the signature, and an order to throw a copy away is no longer given. From then on it is an ordinary namespace, and deleting its data needs a signature. It belongs to whoever kept it, and no longer to the files of the target: neither a commit nor the end of the pool takes it away. `env list` shows who keeps it and the size of its volumes, also when the pool is gone. There is no way back into the pool, and no command puts a mark on an existing disk.

**Room.** A copy takes only what was written since the base. The pool promises 10 % of each disk and at least 1 GiB for it, not the full size. One more is made only if the machine can still promise base and copy of each disk and a second copy for a reset, and that for every environment that is there. All can be reset at once, and the old copies stay until the last new one is there: with room for one reset only, three resets at once waited for each other (seen on a machine on 23 December). As long as the machine has not said what room it has, as after a restart of the core, none is made. From 70 % full no new ones are made. At 80 % environments that nobody has go first, before anybody's snapshots. At 85 % the lent one that was taken first ends, one at a time, and whoever had it reads why with the next command. Which one has written most nobody knows: LVM counts for a copy also what it shares with its base. (The percentages are starting values and not measured.)

## 7. Reset

`kermanich env reset` by the holder, and by the core after `give` or at the end of the lease.

| Step | Goes on when |
|---|---|
| 1. Stop | all control groups empty, all disks closed, as for a capture |
| 2. Drop the patches | list empty, objects as in the capture. Added ones are leaving. What rollouts and scaling remember of the test before is gone too, or a rollout could go back to its patch (seen on a machine on 23 December) |
| 3. New copies from the base, with the next number | every node has read its new disk back from LVM: mark, number, origin |
| 4. Switch | one transaction gives the volumes the new number |
| 5. Start | |
| 6. Read back | the list below |
| 7. Remove the used copies | last, so nothing is lost before the new ones work |

**"Clean" is said only when all of this was read, not assumed:**

- no patch, claim, operation, run or open session, and no object more or less than in the capture
- every spec has the checksum of the capture, every secret the version of the base
- every disk says from its machine: this number, made from this base
- every copy of a program was started after step 4, runs the version of the files, and is ready
- databases answer, with our mark

| What goes wrong | What happens |
|---|---|
| A machine is silent in step 1 | nothing is assumed about it. After 5 minutes the environment is unfit. Its disks are removed when the machine is back and says that they are closed. Until then they count as used |
| A copy does not come | the used one is still there and is not started. The machine tries again by itself. After 5 minutes the environment is unfit |
| No room | an environment that nobody has gives way. If there is none, this one waits, and says so |
| Core dies | the row says the step. Each step can be repeated: making copy 8 again finds copy 8 |
| A program does not get ready | unfit. Its last log lines are kept with the reason |

**Ordinary targets** can be patched, but their data is not reset: what lies there was made by nobody's pool, so throwing it away needs a signature. The command says to take an environment. `kermanich dev` has a pool with one environment.

## 8. Deleting without a signature

The owner allowed it on 2026-12-22, in test installations only, for exactly three things that a pool made:

1. the copies of an environment
2. volumes that a patch adds **inside an environment** (decision 1)
3. the base of an environment (decision 2)

It is the second exception in `gate.rs`, after machines of a group, and built in the same way: a list of facts, each `yes`, `no` or `cannot tell`, and only `yes` for all of them counts.

| Fact | Who says it |
|---|---|
| this is a test installation | the four places of section 3 |
| the disk is a copy or base of an environment of this pool, by ID and number | the store |
| the environment is not kept | the store |
| it is not the number in use, or the environment is leaving | the store |
| nobody has it open | the node |
| the mark on the disk names the same pool, environment, volume and number | **the node, from LVM** |
| a copy or a base: its origin is a base or capture that is still there. A volume from a patch: it has no origin, and the store knows which patch of this environment added it | the node, from LVM; the store |

- **The mark** is a tag that names the identity of the installation, the pool, the environment, the volume and the number. It is given in the same `lvcreate` that makes the disk, so there is no copy without it and no moment before it. One function writes it, and a test over the source finds a second one.
- **Orders of their own.** `Copy` and `CopyGone` are new variants beside `Exists` and `Destroyed`, so an older agent cannot take them for something else, and nothing about `Destroyed` changes. A copy is never destroyed by an order for a volume, nor a volume by an order for a copy.
- The node checks mode, mark and number **itself**, also if the core is wrong. If one does not fit, it does nothing and raises an alert.
- For Ceph, copies carry the same mark in LVM inside the image. The image of an environment, which goes as a whole when the environment goes, has the mark in its metadata too, written before it is mapped for the first time.
- A volume that a patch adds in an environment is made with the same mark. One that a patch adds to an ordinary target has none, and needs a signature.
- For each of the three a test takes away one fact after the other, and each time a signature is asked for (step 3 of section 13).
- **Everything else needs a signature as always,** in a test installation too: captures, volumes of ordinary targets, kept environments, secrets that a person typed.
- The brake for many deletes at once does not count these. It would stop every second reset.

## 9. Who may

New role `tester`, between `viewer` and `developer`, for a namespace. It exists only in test installations.

| | viewer | tester | developer | operator |
|---|---|---|---|---|
| see pools, environments and patches | yes | yes | yes | yes |
| take, renew, give | | yes | yes | yes |
| patch, reset, `exec`, logs, secrets **in an environment that one holds** | | yes | yes | yes |
| the same in somebody else's | | | | yes, noted |
| patch an ordinary target | | | yes | yes |
| capture, keep, end a lease of somebody else | | | | yes |

- What a tester may do in an environment comes from the lease, is checked with every request and every new connection, and is over with it. Open sessions end because the programs stop for the reset.
- `exec` needs `owner` elsewhere, because it shows secrets. Here it may be the holder's: it shows the values of the capture, which all environments of the pool have. Whoever may take an environment may see them, so what is captured belongs to a test and not to production.
- **CI:** `kermanich ci allow shop --github acme/shop --event pull_request --branch main --namespace /test/shop --role tester`. A rule without `--role` stays `planner`. The key of such a job lives 15 minutes, and as long as the job waits, takes, renews or gives, it is put off again. After `give` it has 15 minutes left for a report, and after 24 hours it ends in any case. At most 50 jobs of a rule, as today. Each job has a name of its own, `shop <32 letters> (ci)`, so one job does not reach into the environment of another. **The name itself is the identity:** leases, patches and the audit log store it and compare all of it. So it carries 128 bits of the hash of the key, and no short form decides anything. In the queue all jobs of a rule count as one.

## 10. For test code

**One program speaks to the core, and it exists already.** The library starts `kermanich env serve`, writes one JSON object per line to it and reads one per line back. So no language needs its own TLS, sign-in or retry, and each library stays small. **When the test process dies, the pipe closes, and the environment is given back at once.** The lease is only for lost machines. It is renewed as long as the pipe is open, so nobody has to say for how long. The lines: [`docs/reference/env-serve.md`](docs/reference/env-serve.md).

| Call | Does |
|---|---|
| `take(pool, {namespace, wait})` | an environment, or an error that says who holds them |
| `env.name`, `env.namespace`, `env.commit` | |
| `env.patch({"Service/payments": {image: …}})` | lays it and waits until it runs, or fails with what `why` says |
| `env.address("Service/web")` | host and port that the test can reach |
| `env.secret("Secret/api", "key")` | the value, only of this environment |
| `env.reset()` | as if just taken |
| `env.logs(object)` | for the report of a failed test |
| `env.give()` | also at the end of a block (`close`, `await using`, `defer`, `Drop`) |

- The same names, defaults and error codes in Java, TypeScript, Go and Rust: `sdk/env` and `sdk/crates/env`. One file with questions and answers, `sdk/env/talk.jsonl`, is run against the program and against all four.
- They need no other library. Java reads its few lines of JSON itself, so a test does not get a second version of a library through ours.
- **The value of a secret** comes from the courier with a question of its own, `Show`. It answers only in a test installation and writes down who asked. The core lets only the holder ask, and an owner.
- Between tests of one file: `reset()`. Between files: `give()` and `take()`, because the pool prepares the next one meanwhile.
- **For everything else:** `kermanich env run <pool> [--patch …] -- <command>` sets `KERMANICH_ENV` and the addresses, passes the exit code on, and gives back whatever happens.
- `address` needs a way from outside into a namespace: `kermanich connect`, step 12 of the plan. It comes before the libraries.

The API of the core gets one new question, `Env`, with `Take`, `Renew`, `Give`, `Patch`, `Drop`, `Reset`, `Capture`, `Keep`, `List`, `Secret`. Production answers all of them with `NotATestInstallation` and "set up one of its own: `kermanich setup --test`". New rows need the next format, so they work after `kermanich upgrade finish`.

## 11. Decisions for the owner

1 and 2 are decided. With the others the work goes on with the recommendation.

| # | Question | Recommendation |
|---|---|---|
| 1 | A volume that a patch adds in an environment is new, not a copy. May it go without a signature? | **Yes, the owner, 2026-12-22.** It is made and marked by the pool, and holds only what the test wrote. Otherwise every such test costs a signature |
| 2 | The same for the base of an environment | **Yes, the owner, 2026-12-22.** It is made again from the capture |
| 3 | Shall `reset` put back data of ordinary targets? | No. Take an environment |
| 4 | A new commit while a patch lies there | It waits, at most 7 days |
| 5 | May a tester run `exec` in an environment that they hold? | Yes |
| 6 | Schedules in environments | Off, unless the pool says otherwise |

Both hold only with all facts of section 8, and in no production installation.

## 12. Tests

- **Mode:** each of the four places alone, missing, damaged and different: all commands refuse. Every command against a production installation. A list of commands that is made from the code, so a new one cannot be forgotten.
- **Layers:** random packages, parameters, overrides and patches. Laying and dropping gives back the same objects, in every order.
- **Simulator:** many takers, crashes at every step, lost answers, silent machines, a restored store. Never one environment for two, never "clean" with a trace of the last test, never a delete of something without the mark.
- **Node, on real LVM:** mark and origin after `lvcreate`, a kill between any two steps, a forged order, an older number, a kept disk, a full pool.
- **Capture:** the rising number on three machines, and the same with the wait removed.
- **A user's path** on virtual machines, `e2e/trial/run.sh`: feed data, capture, pool, 200 tests by 10 takers that change files, rows and secrets, and some of them killed. Each looks for traces of the one before. Then the same commands against a production installation, all refused, and its disks compared by checksum.
- How long take, patch and reset last is measured there. This document promises no time.

## 13. Order of work

1. Mode: `setup`, four places, `TestMode`, how it is shown. Then patches on ordinary targets, because `kermanich dev` needs them too.
2. Node: closed disks, `Copy`, `CopyGone`, marks. Capture with programs stopped.
3. Pool, reset, the exception in the gate.
4. `tester`, CI, `env run`. Then `connect` and the four libraries.

**Later:** held writes, `--to` other machines, Ceph, Postgres on several machines, cloud resources in a capture (Aurora and EBS clones first), mocks as images, faults on demand, JUnit results, two versions under the same load.

## 14. Prior art read

Licences were looked up first. At the commit named, all are Apache-2.0, MIT or the PostgreSQL licence. Nothing is ported.

| Source | Taken | Different |
|---|---|---|
| Testcontainers, `moby-ryuk` `e27dab4adb19` (MIT): `reaper.go` (`pruneWait`, `handle`), `config.go` | cleaning up hangs on an open connection: 10 s after the last one closes, it removes what fits the filters of the session | it deletes whatever fits. Here the mark is checked against the store as well. Its reaper is a program that can die; ours is the core |
| Database Lab Engine `20a00310581e` (Apache-2.0): `engine/internal/cloning/base.go` (`ResetClone`, `destroyPreChecks`, `WithBranchDeletionLock`), `engine/internal/provision/thinclones/lvm/lvmanager.go` | thin copies of one state; one flag stops two resets at once; a snapshot with copies cannot go | one Postgres and not a namespace. A reset that fails leaves the clone as `FATAL`; ours makes a new one. In its LVM mode, snapshots are not supported at all |
| PostgreSQL `9f6cbe516a97`: `src/backend/commands/dbcommands.c` (`createdb`, `CountOtherDBBackends`) | a template is copied only while nobody uses it | it copies one database, without the files of the programs around it |
| Neon `fa504217c61b` (Apache-2.0): only the list of its files. Its code and documents were **not** read | – | needs its own storage below Postgres. We use what LVM has |
| Kubernetes, KEP 3476 in `enhancements` `4bc1288ebf59`; `external-snapshotter` `cfef5a630501`: `pkg/sidecar-controller/groupsnapshot_helper.go` (`createGroupSnapshotWrapper`) | says plainly what a group snapshot is: like a power cut. A note "being created" before the call, so a lost answer leaves a trace | one driver does all volumes at once, and stopping programs is left to the user. Ours spans machines and holds the programs itself |
| Argo CD `7050da266b4b`: `server/application/application.go:2343`, `controller/appcontroller.go` (self-heal, about line 3115) | local files are refused while automatic sync is on | we need both. So the patch is a layer that sync knows, and not a change behind its back |
| Telepresence `9f24fecf733b`: `cmd/traffic/cmd/manager/state/intercept.go` (`checkInterceptConflictsIgnoring`), `nodeagent_lease.go` | a conflict names the other person; a claim lives as long as its session | ours are rows in the store and survive the core |
| Tilt `092543a936d9`: `internal/controllers/core/liveupdate/reconciler.go`; Skaffold `49887556a799`: `pkg/skaffold/runner/cleanup.go` | after an error in the fast way: do not guess, build anew | cleaning up is a step of the client. Ours does not depend on it |
| vcluster `5c87e479941c`: `cmd/vcluster/cmd/snapshot/restore.go`, `pkg/cli/snapshot_docker.go` | refuses to restore while the control plane runs; pauses before a snapshot | an environment is a control plane of its own. Ours is a namespace |
| LVM as our node uses it: [`node/spec7.md`](https://github.com/kermanich/node/blob/main/spec7.md), section 3 | a thin snapshot as a volume of its own, a new key for each | Shown on real LVM on 2026-12-22: the tag is written with the disk in one step, and `origin` stays as long as the base lives. After 300 power cuts no copy was without its mark (789 were looked at, 141 of them half made) |
