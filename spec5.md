# core, build 5: lose everything, get it back

Status: scope, interfaces and final test are fixed, 2026-12-19. Details follow from `LESSONS4.md`.

Build 5 adds production services without a cloud: [`postgres`](https://github.com/kermanich/postgres/blob/main/spec5.md), [`bucket`](https://github.com/kermanich/bucket/blob/main/spec5.md), [`registry`](https://github.com/kermanich/registry/blob/main/spec5.md). This document covers what they need from the core, and the test that all of it must pass together.

`sdk` has no spec for this build. If an add-on needs a new message, that is a finding about the interface and goes through the coordinating agent.

## 1. Scope

**In:** add-ons installed from the root repository, backup and restore of the control plane, `Telemetry` with the classes `local`, `small` and `standard`, alerts, promises compared with requirements, upgrades of the core itself.
**Out:** cells, `Cache`, `Stream`, `Queue`, web console, cloud classes.

## 2. Add-ons

```yaml
kind: AddOn
name: ceph
spec: {package: registry.internal/kermanich/bucket@sha256:…, settings: {…}}
```

- The package holds the engine, its types and classes, and the list of images it runs.
- Installing it is a planned change and adds trust, so it is signed.
- Its engine runs beside the core. Its services run as ordinary workloads.
- **Removing an add-on deletes nothing.** Its objects keep running and are shown as "nobody looks after this".
- An add-on sees only objects of its own kinds and their children.

## 3. Promises

Classes state `survives`, `maxDataLoss`, `maxDowntime` and `restoreWindow`. The plan compares them with `requires` and fails with the missing promise. A promise can be **broken** at run time, for example when no restore test succeeded for 14 days. Then the object shows it, an alert goes out, and new plans that need it fail. Running programs are not touched.

## 4. Backup of the control plane

- Every 15 minutes, and after every signed operation: first a snapshot of the store and the log since then, **then** a snapshot of OpenBao, in this order, so that every secret the core names is in it. OpenBao's snapshot is also taken after a new value is stored. Both go encrypted to an `external` bucket in another place. **OpenBao's snapshot cannot be opened without the seal key from the recovery kit.**
- Not included, because it can be rebuilt: status of nodes, metrics, images.
- Once a day a backup is restored into an empty process and compared by checksum. Without success for 3 days: alert.

**Restore** onto empty machines:
1. `kermanich setup --restore` with the installation bundle, the recovery kit and the address of the backup.
2. OpenBao is restored and unlocked, then the store.
3. **Everything starts in mode `observe`.** Schedules are paused, no engine writes, nothing is deleted.
4. A comparison is shown: what exists, what is missing, what is newer than the backup.
5. A person releases it in parts: nodes, storage, databases, programs, schedules.

The old installation may still be alive somewhere. So a restored installation gets a new generation number, nodes and engines refuse the lower one, and release requires a signature that the old one is gone.

## 5. Telemetry

Follows [`telemetry.md`](https://github.com/kermanich/design/blob/main/base-resources/telemetry.md) for logs and metrics. **Built already: traces of the proxy.** A `Telemetry` with `alsoSend: [{to: "http://10.0.0.5:4317"}]` makes the proxy of every node send one span for each request over OTLP (`grpc` or `http`), for the share `traces.sample`. `auth` is refused until the proxy can get a secret. A collector inside the cluster is named by an address that nodes reach. A span that cannot be sent is lost.

- A worker per node sends to two independent copies of VictoriaMetrics and VictoriaLogs.
- The health question gets a second source, the store. Standard checks of rollouts continue to use the live path and work without it.
- Every minute a numbered test line and number is sent and looked for at the other end.
- **Alerts: built**, see below. Not yet: an overdue restore test and a broken promise.

### Alerts, as built

`crates/control/src/alerts.rs`. The built-in ones are always on, also without a `Telemetry`: `kermanich alert`, `kermanich status` and the console show them. `Telemetry.alerts` says who is told.

| Alert | When | Urgent |
|---|---|---|
| `machine` | lost for 1 min, or silent for 5 min, or the core on it silent for 5 min. Not while it is drained or a person said that it is off | yes |
| `machine:<name>/keys` | the keys of a machine do not open for 1 min ([`spec4.md`](spec4.md), section 20) | yes |
| `ready` | an object is not ready for 15 min, one in a cloud for 1 h | yes |
| `full` | disk for volumes 80 %, disk of the machine 90 %. It ends 5 % below | from 95 % |
| `renewal` | a certificate or token of a copy is due and could not be renewed for 10 min | yes |
| `backup` | something was written and the last backup is older than 3 h, any is older than 26 h, or there is none 26 h after `Telemetry` was made | no |
| `question` | something waits for a person for 30 min | no |
| `alert` | an own rule, kind `Alert`: failed requests or time of a `Service`. No numbers at all for 15 min are an alert too, too few requests are none | as it says |
| `receiver` | somebody cannot be told for 10 min. The others hear of it | yes |

- **Few messages.** There is one group. A message waits 30 s for more that belongs to it, and 5 min pass between two to one receiver. What goes on is told again after `repeat`, 24 h by default. A lost machine keeps back what is not ready because of it, a parent keeps back its children, and a question keeps back the object that waits.
- **Short things in a row are not one long thing.** The time of the table counts up while something is there, and down while it is away. So a gap of a few seconds every half minute is never told, and what is there most of the time is.
- **No flapping.** Something ends after it was away for 5 min. Meanwhile `kermanich alert` and the console say since when it was not seen any more. Until then it is the same alert, however often it comes back. The end is a message of its own, to whoever heard of the beginning.
- **Quiet.** `quiet` in `Telemetry` keeps back every day what is not urgent, until its end. `kermanich alert quiet [<alert>] --for 2h --why …` keeps back one or all, urgent ones too, for at most 30 days.
- **Told once.** Only the member that leads sends. It writes down that it is about to, under the number of its term, so one that leads no more fails there and sends nothing. Then it sends, then it writes down that it was told. **A message comes twice only if** the member dies or loses its lead between sending and writing, or if the receiver took it and the answer was lost. The second one has the same ID (`id` in the body and `idempotency-key`, or `Message-ID`).
- **What stands in a message:** names, reason codes, numbers, our own words, and `next` of an own rule. Never the text of a condition, of a log or of an answer from outside, because nobody knows what stands there. A receiver that fails is described with a status number and never with its address.
- **When the core itself is down** nobody in here can say so. With `alive` the leader calls an address outside every minute, after a majority has agreed that it leads, and only if it has looked at everything within the last two minutes. Use a service that tells you when the calls stop. A restored installation that waits for `backup release` does not call either.
- The value of an address or login is read from the courier for each message and not kept. The `Secret` has to list the `Telemetry` in its `access`.
- An idle installation writes nothing for it. At most 500 alerts are kept at once, and a message shows 20.

Different from [`telemetry.md`](https://github.com/kermanich/design/blob/main/base-resources/telemetry.md): receivers stand in `Telemetry` and not in each `Alert`, and grouping and quiet times are built in, because without them the few alerts would be many messages.

| Prior art | Taken | Different, and why |
|---|---|---|
| Prometheus `032e10b20723`: `rules/alerting.go` | a finding is pending, fires, and is kept for a time after it was last seen | no language of rules: the numbers are ours, and there are few |
| Alertmanager `448acfea2e7a`: `notify/notify.go`, `notify/email/email.go` | waiting for a group, a pause, repeating, a log of what was told, STARTTLS as a must | one group. The log is in the replicated store and not in gossip, so two members do not tell the same after a cut |
| kubernetes-mixin `0203361ce21e`: `alerts/apps_alerts.libsonnet` | 15 min for what is not ready | one rule for all kinds |

## 6. Upgrade of the core

One store member at a time, the leader last. New formats are written only when all members can read them, and that step can be taken back for 24 hours by restoring the snapshot made before it. Agents may be one version older than the core.

## 7. Final test of build 5

On the AMD machine, with three VMs, 64 GB of memory in the host, Ceph below its recommended size:

1. Install from the bundle without internet access.
2. The shop runs with production `Postgres`, `Bucket`, `Registry` and `Telemetry`. A client writes orders all the time, and a program notes every confirmed order.
3. Cut the power of each machine in turn. No confirmed order is lost. The shop answers again within 60 s each time *(target)*.
4. Upgrade the core and the agents under load.
5. **Destroy all three VMs and their disks. Restore on empty VMs** from the outside bucket, the bundle and the recovery kit, following only the written instructions. The shop is back, and at most 15 minutes of changes to the control plane and 90 s of orders are missing *(target)*.
6. No cloud account, outside registry or name server was used.

The outside bucket runs in a container on another machine, or on the host outside the VMs.

## 8. Prior art to read before coding

etcd and OpenBao on restoring snapshots and why members get new identities; Velero, for what a restore leaves out; kubeadm's order of upgrades. Record file and commit here.

## 9. Order of work and cut list

| Hours | A | B | C | D |
|---|---|---|---|---|
| 0–2 | add-ons, promises | postgres | bucket: proxy, `external` | node: raw disks, holders |
| 2–4 | backup of the core | postgres | Ceph | registry |
| 4–6 | restore | postgres | Ceph, volumes | telemetry |
| 6–8 | final test and fixes, everyone | | | |

**This is the fullest of the five builds.** If it does not fit, cut in this order: alerts by e-mail, `VictoriaLogs`, upgrade of the core, `Volume` class `replicated`, Ceph itself (then `external` takes its place). **Never cut:** final tests 3 and 5 for `Postgres` and the control plane.

Size: 6,000–8,000 lines including tests *(estimate)*.
