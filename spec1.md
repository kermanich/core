# core, build 1: store, plan, apply, Git sync, command line

Status: built, 2026-12-19. Numbers marked *(estimate)* are ours.

`core` is the control plane: one program that stores what should exist, plans every change, and drives engines and nodes until it is true. This repository also holds the command line and the end-to-end test of the whole build.

**Needs:** [`sdk/spec1.md`](https://github.com/kermanich/sdk/blob/main/spec1.md) for every type and protocol. Nothing here repeats them.

## 1. Scope

**In:** a store on one machine, the namespace tree, planning, applying, the deletion gate, detach and retire, Git sync from a local or remote repository, controllers for `Service`, `Job`, `Config`, `Secret`, `Route` and `Volume`, a minimal scheduler, the secret service in front of OpenBao, and the command line.

**Out, with the build that adds it:** workflows, version splits, promotion, signatures, pull request plans (2); cloud engines (3); replicated store, joining nodes, user accounts and roles (4).

**What build 1 does where a later part is missing**

| Missing | Until then |
|---|---|
| Signed approval | an operation that loses data needs `kermanich approve <id>`: a signature of an approver (since build 2, build 1 had `allow`). A merge alone never does it |
| Version split | a new version replaces copies in batches, first copy alone for one minute. On failure the rollout **stops** and keeps the old copies. Going back by itself comes in build 2 |
| Roles | one administrator, reached through a Unix socket that only their group can open. No network port |

## 2. Processes on the machine

| Process | Job | User |
|---|---|---|
| `kermanich-core` | everything in this document except the next two rows | `kermanich` |
| `kermanich-courier` | checks who may have a secret, talks to OpenBao, encrypts for one node | `kermanich-secrets` |
| OpenBao | stores secret values. Unmodified, pinned version | `openbao` |
| engines | started by the core when needed, stopped after 5 idle minutes | one user each, no network unless the manifest asks |
| `kermanich-node` | the node agent, see [`node/spec1.md`](https://github.com/kermanich/node/blob/main/spec1.md) | root |

All are systemd units except engines, which the core starts in their own control group. `kermanich setup` installs everything on an empty Debian 13 machine and can be repeated without harm.

## 3. The store

### Shape
```
/var/lib/kermanich/log/00000000000000048211.seg    truth
/var/lib/kermanich/state.redb                      built from the log
```

1. A change is a **batch**: conditions ("object X still has revision R"), writes, and audit entries. It succeeds or fails as a whole.
2. The writer checks conditions against the state plus batches already accepted, appends to the log, and calls `fsync` for a group: at most 50 batches or 2 ms, whichever comes first.
3. Only then are callers answered and watchers told.
4. The state file is updated behind the log, in one transaction that also stores the last applied number. After a crash the rest of the log is applied again.

- **Log record:** length, CRC32C, number, term (always 1 for now), time, content. A broken record at the very end is a torn write and is cut off. **A broken record followed by good ones stops the core** with an explanation; it never skips silently.
- The record layout already has the fields a Raft log needs, so build 4 replaces the writer and not the format.
- `redb` (Apache-2.0 or MIT, 5.0.1) for the state. It is hidden behind `trait State`, and the state can always be rebuilt from a snapshot plus the log.
- **Snapshot** every 100,000 records or 256 MiB: a checked copy of the state. Log segments before the last two snapshots are deleted, after their audit entries have been written to `audit/`.
- Every hour the core compares a checksum per table with one computed while applying.
- A full disk: below 10% free the core refuses new objects, below 5% everything except deletes and status. It never stops serving reads.

### Tables
`objects` by ID; `by_name` (namespace, kind, name); `by_owner`; `by_kind`; `used_by` (who refers to whom); `copies` (small rows, about 200 bytes); `intents`; `operations`; `timers` (due time, object); `namespaces`; `sources` (last applied commit per target); `detached`; `audit`; `blobs` (versions of `Config` by hash).

### Interface
```rust
trait Store {
    async fn commit(&self, batch: Batch) -> Result<Revision, Conflict>;
    fn snapshot(&self) -> Snapshot;                    // cheap, consistent, for reading
    fn watch(&self, from: Revision, filter: Filter) -> Result<Stream<Change>, TooOld>;
}
```

A watcher that falls 10,000 changes or 64 MiB behind is cut off and must list again. It can never slow the writer down.

**Memory:** indexes stay on disk. The core keeps recent objects in a cache of at most 64 MiB.

## 4. From a change to the truth

```
file or command → desired objects → plan → gate → commit → driver loop → settled
```

### The driver loop, one object at a time
1. A timer, a change to the object, a change to something it uses, or an event from a node wakes it. Wakes within 100 ms become one.
2. `Read`, unless a reading younger than 30 s exists and nothing happened since.
3. `Next`. The step decides what follows.
4. `Call`: gate → commit the intent with token and fresh name → `Perform` → commit the outcome and remove the intent. Then back to 2.
5. `Settled`: set the timer for the next drift check, spread at random by 20%.

- Order comes from `used_by`: an object waits until what it uses is ready, with the condition "waiting for …". Deletes go in the opposite order. A circle fails the plan.
- Failures pause the object for 1 s, doubling to 5 min, with jitter. Other objects are not affected.
- **At start-up, open intents come first.** Nothing else happens to an object until its intent is cleared by the safe procedure of `IDEA.md` section 13.
- At most 64 calls at once, and at most 10 per engine account. After start-up the number grows slowly, because everything wakes at once.

### Built-in controllers
They implement the same `Plan` and `Next` as engines, in the same process. Their calls write copies and node assignments to the store instead of calling outside. They get no shortcut around the gate.

| Kind | Build 1 does | Not yet |
|---|---|---|
| `Service` | copies, replacement in batches (`maxExtra`, `maxDown`), one stable address, `uses`, restart | `scale`, split, checks beyond ready, `near`, `spread` |
| `Job` | `run` by hand and by schedule, all three guarantees, `deadline`, `attempts`, `overlap`, `keepRuns` | `startTogether`, `atOnce` over several nodes |
| `Config` | values and files, versions by hash, rollout to its users | `reload`, staged runs, schema from the image |
| `Secret` | `generate`, `import`, versions, `access`, delivery, logins for registries | `external`, `compose`, automatic rotation |
| `Route`, `Entry` | hosts, paths, redirect to HTTPS, certificate from the local CA | public certificates, `auth`, `limit`, several edges |
| `Volume` | one local disk volume, encrypted, grow, undo a delete for 7 days, snapshots; `shared`: a folder on an NFS server of yours | backup |

A field that is not supported yet is refused in the plan with the number of the build that brings it.

### Scheduler
A function from (copies to place, table of nodes) to proposals. It checks the processor (if the pod says for which ones its images exist), reserved memory and CPU, and address slots. The commit fails if the room has gone meanwhile, and the copy is tried again. With one node this is short, but the interface is the one for many.

## 5. Planning

`plan(target, commit)` is a function from a store snapshot, files and fresh readings to a list of lines. The same code path runs before every apply.

1. Read all files. Anything but `Complete` ends here with the errors, and changes nothing.
2. Merge, check against definitions, resolve references.
3. Compare with the store: create, change, delete (the object is gone from a complete file set), or move (same ID elsewhere).
4. Read affected outside objects afresh, and ask each engine for its lines.
5. Add what follows: services that restart because a `Config` changed, objects that wait.
6. Mark each line `exact`, `estimated`, `unknown until`, or `cannot be checked`.

```
$ kermanich plan targets/dev
+ Postgres/orders        new, class dev                                exact
+ Service/shop           3 copies                                      exact
    waits for Postgres/orders (connection)                             unknown until it exists
~ Config/switches        version 4 -> 5   packages/shop/config.yaml:7  exact
    ~ payByInvoice       false -> true
- Volume/old-cache       LOSES DATA, can be undone for 7 days          exact
    waits for: kermanich approve op-7f3a
4 changes, 1 needs a person. Nothing was changed.
```

Exit codes: 0 no changes, 2 changes, 3 a person is needed, 1 error. `--json` prints the plan as data.

**Merge is worse than shown.** With `--expect <plan hash>`, a replace or delete that was not in that plan stops and waits for a person. Everything else deploys and is reported.

## 6. The deletion gate

One function in one file, called before every `Perform` and every commit that removes an object or a volume:

```rust
fn gate(call: &Declared, object: &Object, permits: &Permits, recent: &DeleteCounts) -> Verdict  // Go, NeedsPerson(reason), Never(reason)
```

| Situation | Verdict |
|---|---|
| `loss` is unset, or says data | `NeedsPerson`, unless a permit names this object, this step and this plan hash and is younger than 1 hour |
| More than 10 deletes, or more than 20% of a target, within an hour. Those that still wait for a permit count for as long as they wait | `NeedsPerson` for all of them |
| The object is `DETACHED` | `Never`, until it is adopted or retired |
| The order comes from missing or unreadable input | `Never` |
| Anything else | `Go` |

The gate has its own tests with every combination of these inputs, and nobody may add a second route to a delete. A test scans the code for calls to `Perform` outside the driver.

### Deletes that wait

**An object whose delete waits for a permit works as if nobody had ordered it.** Its state stays `Wanted`. The order lies beside it (`Work.waits`), and only the write that finds the permit makes it `Retiring`. So no controller, proxy or agent has to know the rule, and a new kind cannot forget it. The code is `control/src/leave.rs`.

| Question | Answer |
|---|---|
| Who waits? | Every delete that the gate stops, for whatever reason, and everything that such an object needs: what it names, and what may matter to it without being named (`NetworkPolicy`, `Entry`, `Identity`, `Telemetry` and so on) |
| In which order do they go? | First who uses something, then what it uses. What nobody names goes last |
| How long does a question stay? | For ever. Time is no permit: not an hour, not a new leader, not a restart, not an upgrade |
| What if a plan had too many? | It is written down with each of its objects (`Work.over`). Each needs a person, also when its turn comes after the hour that the gate counts |
| Another commit takes a little more away meanwhile | It counts together with everything that waits, so it waits too |
| The files name it again | The order and its question are gone. Nothing starts again, because nothing had stopped |
| Somebody says no (`kermanich cancel`, `kermanich undelete`) | The object stays, with what it needs. The files still do not name it, so the next plan asks again |
| Somebody signs a question whose reason has just gone | Nothing is done, and they are told so. A permit is only stored if the object, read in the same write, still waits for it: as an order that waits, or because its status names this very question. And a question is only written together with the object, so whoever takes the delete back at that moment sees it or has to look again |
| The object is wanted again while one of its parts waits for a permit of its own | The part is wanted again in the same write, and its question is gone. That does not depend on its class. It holds as long as nothing of the delete has happened: no step done, no call open, nothing removed, not in the trash. The class can order such a delete anew with its next step. What has begun is a matter for the class, which names the part again |
| A permit is older than an hour before its turn comes | It is asked again |
| What does a signature count after a restore from a backup? | Nothing. Whoever gave it may have taken it back after the backup was made, and the restored core cannot know that. In the write that begins the hold, `again.rs` opens each such question again and makes it younger than every signature from before. That holds also if the step had begun: a machine that was told to destroy a disk, and has not said that it is gone, is told to keep it. Answers, sign-ins, jobs of CI and tokens for joining from before end in the same write |
| Can one signature be enough for all of a plan? | Yes: `kermanich approve --plan <hash>`. The content that is signed has the form of any other. It names every object that waits with this plan, also those that nobody has been asked about yet, with what the first step of its delete loses. The core compares all of it once more, in the write that takes the signature. An object that was asked gets its permit. Each keeps the yes beside its order (`Work.signed`: plan, step, loss, time, key). When its question comes up and is exactly that one, it is written as permitted. It counts for 24 hours, only while the key belongs to an approver, and goes with the order: when the delete begins, when the object is wanted again, or somebody says no. So it lets one delete begin, once. A step after the first one asks for itself. So do the parts of an object, such as its disks, because their delete is ordered only by the class; those that ask at that moment go with the next signature for the same plan. A restore takes it away, as every permit that was not used. The signature itself must be younger than the order of each object (`Work.since`), and a restore renews that time: one that was made after the backup and used in the old installation is refused in the restored one |
| `allow` of an `Entry` that takes many Routes out | The same gate and the same question: [`spec4.md`](spec4.md), section 22 |

**What the limit means.** It stops one mistake: an empty checkout, a generator that wrote nothing, a wrong folder. It does not stop somebody who takes a few objects away every hour while nothing waits. Each of these commits is small, and the gate lets it go, as the files say. What holds data always asks, one at a time or many.

**Before this rule** (the release of 2026-12-22) such an object was `Retiring` from the first moment, and most readers only look at `Wanted`. Measured with that release in the simulated world (three machines, one target with an object of each of the 21 kinds, a commit that names none of them), and read in its code for the kinds that do nothing there. The line about AWS comes from the tests of the add-on:

| Kind | That release, until somebody permits it | Now |
|---|---|---|
| Route | no host is served | serves |
| Entry | its moving addresses are taken from all machines, so no router hears of them either | they stay and are announced |
| NetworkPolicy | its rules are gone at once. So are those that a program has through `uses` | all rules stay |
| Service, StatefulService, NodeService | running copies go on. One that dies is not replaced, no rollout, no scaling | replaced, rolled out and scaled as always |
| Job | no run starts | runs by its schedule |
| Secret, Config, Identity | who has them keeps them. A new copy does not get them | a new copy gets them |
| Domain | names and certificates are not looked after | they are, also the renewal |
| Alert, Telemetry, Upkeep, Promotion, Workflow, NodeGroup, TargetSet | nothing more is sent, started or looked after | go on |
| Volume, Postgres, Bucket | the data stays | the same, and they are looked after |
| Kinds of AWS | records, listeners, target groups and the policy of a bucket went without a permit | nothing goes |

And **after an hour that release forgot that there were many**. The next look, for certain a new leader, let everything go that holds no data, with its running copies and without a permit. Volumes, databases and secrets still asked. Now `time_is_no_permit` in `control/src/tests/waits.rs` waits for two days, with new leaders and with commits that take one more away every 50 minutes, and nothing goes.

**An upgrade from there** needs nobody. The new core finds objects that are `Retiring`, that nobody has permitted, and whose plan has an open question. It makes them `Wanted` again, and parts of them that are gone are made again. The questions stay. What that release has already deleted is not in the store any more: put the files back.

**The test that stays:** `an_empty_repository_stops_nothing_until_somebody_signs` takes an example of every kind from `definitions/examples.yaml` and fails if a kind has none. It empties the target and compares everything that proxies, agents and programs get, for hours, with another leader, and kills a copy.

| Prior art | There | Here |
|---|---|---|
| Kubernetes `7a1b75d94198`, `staging/src/k8s.io/apiserver/pkg/registry/rest/delete.go` | a delete sets `deletionTimestamp` at once. Finalizers only hold the entry, the controllers already treat the object as gone, and there is no way back | the order lies beside the object until it is permitted, and can be taken back |
| Argo CD `55b9544d51f4`, `docs/user-guide/sync-options.md` (`Prune=confirm`), `gitops-engine/pkg/sync/sync_context.go` | an object that needs a confirmation is not touched until then, and the sync waits | the same for the object. Not a mark that somebody has to write first: the loss and the number decide. Other changes of the commit go on |
| Argo CD, the same commit, `docs/user-guide/sync-options.md` (`deletion-approved`), `sync_context.go` (`pruneConfirmed`) | one confirmation, a time in an annotation of the application, counts for everything of a sync that needs one | one signature for a plan. It names each object and its loss, so nothing that nobody saw can slip in |
| OpenTofu, the same commit as below, `internal/backend/local/backend_local.go` ("Saved plan is stale") | a saved plan is applied as a whole with one yes, and not at all if the state has changed since | the same when the signature comes in. Afterwards each object is compared when its turn comes, because that can be hours later |
| OpenTofu `4a6a490e3ab9`, `internal/tofu/node_resource_abstract_instance.go` (`checkPreventDestroy`) | `prevent_destroy` makes the whole plan fail, and is gone together with the block that has it | an object that is no longer in the files is still protected |

## 7. Git sync

- Reads a repository through the `git` program, in a bare mirror owned by the core. It asks every 30 s, or at once after `kermanich sync`.
- Only a commit that follows the last applied one is accepted. Rewritten history stops the target, sets `HistoryChanged`, and changes nothing until `kermanich source accept <commit>`.
- A commit is applied per target, and only when an input of that target changed: its folder or a pin.
- `target.yaml` must name this installation, and the installation's own file `/etc/kermanich/sources.yaml` must trust that repository and folder.

| What happened in Git | Result |
|---|---|
| One object removed | planned delete |
| The whole target folder removed | all its objects become `DETACHED`. Nothing is deleted |
| The folder returns | the same objects are attached again by ID |
| `retire: true` in `target.yaml` | planned delete of everything, through the gate |
| A file cannot be read | the target holds its last state and reports file and line |
| Two targets carry the same ID | the first keeps it, the copy is refused |
| Repository cannot be reached | nothing changes, warning after 10 minutes |

## 8. Secrets

Follows [`secret.md`](https://github.com/kermanich/design/blob/main/base-resources/secret.md) section 6, in its `dev` form: one OpenBao 2.7.4, unlocked by a key file.

- The **courier** is the only client of OpenBao, also in `dev`, and a process of its own, so that no plain value is ever in the core's memory.
- Nodes ask it for an envelope. It checks in its own copy of the placement table: this copy is placed on this node, this workload is in `access`, this version is the one the copy's version names. Only then does it fetch the value and encrypt it for the node's key.
- It logs in with a signed one-minute JWT and gets a token for 24 hours, replaced every hour. After a long outage it simply logs in again.
- **One path per version** in KV v2, with `max_versions=1` and `cas_required=true`. OpenBao's own versions are not used, because it drops the oldest silently.
- **"Not found" is believed only from the active member.** In build 1 there is only one, but the rule is in the code from the start.
- **Audit needs room.** When no audit file can be written OpenBao answers nothing. So there are two files, rotated by size, on a quota of their own, and `doctor` watches them.
- **OpenBao or courier down:** new copies that need a new envelope wait. Running copies, restarts and reboots use the envelope on the node. Plans work and say "secrets: cannot be checked".
- Every delivery writes an audit entry: secret, version, copy, node, time. Never the value, its length or a hash.

## 9. Command line

```
kermanich setup | status | doctor
kermanich plan <folder> | apply <folder> | sync [target]
kermanich get <kind>[/<name>] [-n /shop] [-o yaml|json]
kermanich explain <kind>[.<field>]
kermanich why <kind>/<name>          what it waits for, last errors, what happens next
kermanich history <kind>/<name>      audit entries
kermanich logs | exec | connect <kind>/<name>
kermanich run Job/<name> [--set key=value]
kermanich secret set Secret/<name> --key <key>
kermanich approve <operation>        signs after showing exactly what will be lost
kermanich answer <question> <choice>
kermanich fmt <folder> [--check]
kermanich undelete <kind>/<name>     while it can be undone
kermanich operate <kind>/<name> <operation>   such as: operate Postgres/shop rotate
kermanich source accept <commit> --target <folder>    after a history was rewritten
kermanich id                         a new permanent ID
```

- Short form: `kerm`, a link to the same program.
- `why` is the command we judge ourselves by. Every condition other than "all good" must produce one line with the cause and one with the next step.
- Errors go to standard error, data to standard output. Colour only on a terminal.

## 10. When things fail

| Failure | Result |
|---|---|
| Core killed at any moment | programs keep running. After the restart open intents are cleared first |
| Power lost during a write | the torn record is cut off. Nothing confirmed is lost |
| State file damaged | rebuilt from the last snapshot and the log |
| Log damaged in the middle | the core does not start, and says which record and which backup to use |
| Engine crashes or hangs | killed after its limit, object retried, parked after five crashes |
| Git, OpenBao or node unreachable | only what needs it waits, with the reason shown by `why` |
| Two people change one object | the second gets `Conflict` with both revisions |

## 11. Prior art read

| Source | Take | Do differently |
|---|---|---|
| Kubernetes `1218fe6f`: `apiserver/pkg/storage/etcd3/store.go`, `compact.go`, `watcher.go` | writes with "if the revision is still R"; compaction by revision; a watch from a compacted revision gets an explicit error | audit, timers and the change itself are one transaction |
| same: `pkg/controller/garbagecollector/garbagecollector.go` | check the live owner by ID before deleting anything | no delete because an owner is *missing*: deleting needs an order |
| same: `pkg/controller/namespace/deletion/namespaced_resources_deleter.go` | keep going until nothing is left, report what remains | a namespace with content is refused, unless `retire` was planned and shown |
| same: `pkg/controller/deployment/rolling.go:85-135` | remove unhealthy old copies first, count unavailable new copies before removing old ones | first copy alone, and at least one extra copy always |
| same: `pkg/controller/deployment/rolling.go:60-235`, read again for the code | what is missing counts against the limit before anything old stops | a copy that is gone for certain frees its place. One on a silent node does not |
| same: `pkg/controller/cronjob/utils.go:60-190` | only the latest missed time runs, and counting missed times has an end | the time is part of the identity of a run, so a restart cannot start it twice |
| same: `pkg/controller/garbagecollector/garbagecollector.go:440-560` | read the live object again before a delete, with its ID as condition | children go because their parent says so, or because the parent was deleted by an order |
| OpenTofu `1e91994`: `internal/plans/objchange/compatible.go` | walk plan and result together, and let unknown values match anything | a difference in what was `Exact` is shown as a problem, and nothing is undone |
| OpenTofu `1e91994`: `internal/tofu/node_resource_abstract_instance.go:3053`, `internal/plans/objchange/` | compare result and plan | mark and keep going instead of ending the run |
| Our prototype: `core.rs`, `gitops.rs` | rules for intents, detach, copied targets | written new |
| etcd `2288f747`: `server/storage/wal/decoder.go`, `repair.go` | only the tail of the last file may be torn. A copy is kept before cutting | the group number decides what is a tail, not zeroed sectors. Damage before it stops the start |
| OpenBao `v2.7.4` (`d4c90227`): documentation of the static seal, audit and listeners, `internal/command/server.go:760-822`, `internal/command/server/listener_unix.go` | audit stanzas in the file, SIGHUP opens audit files again | Raft storage does not start without a TCP listener, so OpenBao gets an empty network of its own. The mode of the socket is ignored silently unless user and group are set too, so setup asks the courier itself before it says "Ready" |
| Kubernetes `1218fe6f`: `cmd/kubeadm/app/preflight/checks.go`, `phases/certs/certs.go` | look at the machine before changing it, keep keys that exist | a second run is normal and not an error: `kubeadm init` refuses files that exist |
| same: `cli-runtime/pkg/printers/terminal.go` | text from objects must not control the terminal; `NO_COLOR` and `TERM=dumb` | every control character, not only ESC and CR |
| same: `kubectl/pkg/cmd/diff/diff.go` | exit code tells whether something would change | 2 and 3 for changes, 1 stays for errors as in every other command |
| OpenTofu `4a6a490e`: `internal/backend/local/backend_local.go:369-396` | a yes belongs to one state of things: a saved plan is refused if the serial of the state is another one | there a state that was put back has its old serial, so a plan from that time fits again. Here a restore ends every yes |
| OpenBao `dea3e2b8`: `internal/vault/expiration.go:1908, 2089` | whoever loads old leases has to decide what they are worth | there they come back with the end that they had, also those that were revoked after the snapshot. Here nothing with a time of validity comes back |

## 12. The end-to-end test of build 1

`e2e/build1` starts an empty Debian 13 VM and needs no person. It runs on the ARM Mac and on the AMD machine.

1. `kermanich setup` on the empty machine, in under 5 minutes.
2. A Git repository with a web shop: `Service/shop` (3 copies), `Postgres/orders`, `Job/migrate`, `Config/switches`, `Secret/session-key`, `Volume/uploads`, `Route/shop`. Commit. **The shop answers over HTTPS and stores an order within 3 minutes** *(estimate)*.
3. From here on, a client sends 20 requests a second, and any failed request fails the test, except where noted.
4. Change the `Config`: copies are replaced in batches. The new value is visible.
5. Commit an image that does not start. The rollout stops, and the old copies keep serving.
6. `kill -9` the core 50 times at random moments during changes. The final state equals the state without kills.
7. Stop core, OpenBao and engines for 10 minutes, and kill one shop copy meanwhile. It restarts by itself.
8. Cut the power of the VM and boot it with the core disabled. All programs start again. Requests may fail during the boot.
9. Break a file, empty the folder, remove the folder, bring it back. **The database is still the same one, with its order.**
10. Remove `Postgres/orders` from Git. It waits. `kermanich approve` deletes it.
11. Search every log, the store, plans and core dumps for the planted secret. Zero hits.
12. A second run of everything without changes performs zero writes.

## 13. Order of work and cut list

| Hours | Agent A | Agent B |
|---|---|---|
| 0–2 | sdk: interfaces, then frozen | store: log, state, snapshots |
| 2–4 | planning, gate, driver loop, all in the simulator | Git sync, files, command line |
| 4–6 | controllers: `Service`, `Job`, `Config`, `Volume` | the courier, OpenBao, `Secret`, `Route` |
| 6–8 | end-to-end test, fixes | end-to-end test, fixes |

Agent C builds [`node`](https://github.com/kermanich/node/blob/main/spec1.md), agent D [`postgres`](https://github.com/kermanich/postgres/blob/main/spec1.md) and then helps with the end-to-end test. A part counts as done when its tests pass on `main`.

- **Hour 3:** a commit leads to a settled object in `simcloud`.
- **Hour 5:** a commit leads to a running container that answers.
- **Hour 6: no new features.** Only the end-to-end test and fixes.

**Cut first when late:** `port-forward`, `history`, `Job` schedules, `--expect`, `Entry` options.
**Never cut:** steps 2, 6, 9 and 11 of the end-to-end test.

**Budgets:** core under 100 MiB of memory with 10,000 objects; 2,000 confirmed writes a second in groups on an NVMe disk; a plan for 1,000 objects in 2 s. Size: 12,000–16,000 lines including tests. All *(estimate)*.

## 14. After the build

Write `LESSONS1.md`: what was cut, every `PlanWasWrong`, measured numbers next to the estimates, and changes needed in `spec2.md`.
