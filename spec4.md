# core, build 4: three machines, no single point of failure

Status: built, 2026-12-20, except for what [`CUT4.md`](CUT4.md) lists. Section 13 says where the program differs from this text. The results of the final test are in `e2e/build4/README.md`.

## 1. Scope

**In:** the store on three or five members, joining and losing nodes, scheduling over many nodes, drain, `StatefulService`, `NodeService`, `NetworkPolicy`, `Domain`, `Identity`, OpenBao with three members, people's accounts and roles.
**Out:** several cells, store members in different regions, automatic scaling of nodes.

## 2. The replicated store

- `openraft` (Apache-2.0, 0.10.2) behind the `Store` trait of build 1. The log format and the state file stay.
- Three members by default, five possible, never two or four. `setup` refuses those numbers.
- A commit is confirmed after a majority has it **flushed to disk**. No option switches the flush off.
- Reads for plans and the gate come from the leader after it has confirmed its leadership. Lists for people may come from any member and carry their revision.
- Election after 1 s of silence, with a vote in advance, so that a member that returns does not disturb the others.

**What goes wrong with Raft in practice, and the rule for it**

| Danger | Rule |
|---|---|
| A member comes back with an empty disk under its old identity and votes again | identity is created with the data. Empty disk means new member, with a new ID, that has to be added |
| Two changes of membership at once | one at a time, the next only when the new member has caught up |
| A member applies something differently | checksums every 10,000 records. A member that differs stops and is rebuilt |
| One record crashes every member | records are checked before they are proposed. `kermanich store skip <number>` exists, needs a signature, and works on a stopped store |
| Majority lost for good | `store recover --from <member>` on one machine, with a signature. It gets a new generation number and shows what may be missing |
| Full disk on the leader | it hands over before it stops accepting writes |

**One machine stays possible.** Growing from one to three is an operation: add, catch up, add, catch up.

## 3. Work that must run once

Driver loops run only on the leader in this build. Each lease number rises with the Raft term, and the store refuses a write with an older one. An engine call that started under an old leader is protected by its written intent, as before. Spreading work over members comes when it is needed.

## 4. Nodes

Follows [`node.md`](https://github.com/kermanich/design/blob/main/base-resources/node.md): joining, labels, drain, loss and return.

- Silent after 15 s without a pulse. Lost after 30 s, **and only if none of three neighbours sees the node**. If one does, it is `unreachable` and nothing moves.
- `Service` replaces copies at once when a node is lost. `StatefulService` waits until 60 s and then needs a proof. `Job` follows its own `guarantee`.
- **If more than a third of a zone goes silent within two minutes, nothing moves** and an alert goes out, because the core is probably the one cut off. With three machines that means: two silent nodes move nothing.
- After a new leader takes over, all nodes get 60 s of grace.
- At most one node, or 10% of a zone if that is more, is being replaced at a time.

## 5. Scheduler

Two steps on a compact table in memory: filter (CPU type, room, groups, devices, volumes, spreading rules), then score a sample of 100 nodes that fit. The store refuses a placement whose room has gone.

Spreading is counted per version, looked at again after 10 minutes, and corrected one copy at a time. `low` copies may be displaced, others never.

**Target:** 10,000 copies on 500 simulated nodes in 5 s, including the commits.

## 6. New controllers

| Kind | Follows | Build 4 does |
|---|---|---|
| `StatefulService` | its design | names, addresses, volumes per copy, order of updates, `questions`, proofs 1, 3 and 5 of the cut-off list. Proof 2 comes with Ceph in build 5 |
| `NodeService` | its design | one copy per matching node, waves, host access under a signed grant |
| `NetworkPolicy` | its design | closed by default in an installation that begins with this release, `uses` gives permission. Older ones stay open until a policy covers a namespace. `mode: report` lifts the default for its namespace |
| `Domain` | its design | internal names and aliases, public names through RFC 2136 or Cloudflare, certificates through ACME |
| `Identity` | its design | an ID for each workload, certificates and tokens from OpenBao through the courier |

## 7. People and roles

- Sign-in through OpenID Connect (as built: section 12), and one local administrator key for emergencies, kept in the recovery kit. Its use raises an alert.
- Roles: `viewer`, `developer` (change in a namespace), `operator` (operations), `owner` (access), each on a namespace and everything below. Guardrails from above can only be tightened.
- Reading a secret, `exec` and changing `access` are rights of their own and part of no role but `owner`.
- AI agents get their own identity with at most `developer`. They can never sign.
- The core listens on the network from now on, with certificates, and only for nodes and signed-in people.

## 8. OpenBao with three members

- One per core member, outside the cluster, as tested in `secret.md`: `static` seal with the same key everywhere, sealed by each machine's TPM.
- Members join from a fixed list. Dead members are removed by `node retire` only.
- `setup` makes the recovery kit, and finishes only after three shares have been typed back.
- The test VMs have virtual TPMs. Unlocking with a real chip stays untested until the AMD machine tries it once by itself.

## 9. When things fail

| Failure | Result |
|---|---|
| One store member dies | a new leader within 3 s *(target)*. Open requests are repeated by the client with the same key |
| Two of three die | no changes, no new placements. Everything running continues. Reading works on the last member and says how old the data is |
| A node dies | its copies start elsewhere, except those whose volume cannot be taken safely |
| Network split | the side with the majority goes on. Nodes on the other side keep running what they have |
| OpenBao has no majority | as in build 1: only new envelopes and new certificates wait |

## 10. Final test

Three VMs, each store member and worker:

1. Grow from one to three under load. No failed request from the shop.
2. 200 times at random: kill, freeze, cut off or restart a machine, never more than one at a time. The shop answers, no confirmed change is lost, and the checksums are equal.
3. Two of three off for 10 minutes: programs on the third keep running. Afterwards everything recovers without a person.
4. Drain a machine: no failed request. Remove it and join an empty one.
5. A copy with a local volume on a dead machine does **not** start elsewhere with an empty one.
6. An unlisted connection between two programs is refused and shown by `why`.
7. All three power cut at once. Everything is back within 5 minutes *(target)*, without a person.
8. In the simulator: 10,000 seeds with five members, membership changes, lost messages and torn writes. Every history is checked for linearizability.

## 11. Prior art

| Source | Take |
|---|---|
| Kubernetes `1218fe6f`: `pkg/controller/nodelifecycle/node_lifecycle_controller.go:1057-1140` | stop everything when all nodes look dead, and start the clocks again when the controller itself was blind |
| Our [measurements](https://github.com/kermanich/design/blob/main/LESSONS.md), section 11 | 1 million copies on 50,000 nodes in about 1 s with a sample of 100 |

**Read before coding:** etcd's notes on learners, pre-vote and its data corruption of 3.5; openraft's documented guarantees and open issues about membership. Record file and commit here.

## 12. Order of work and cut list

| Hours | A | B | C | D |
|---|---|---|---|---|
| 0–2 | sdk | store on openraft, in the simulator | node: tunnel | node: joining |
| 2–4 | scheduler, node loss, drain | store: faults, growth | node: addresses, names, services | node: protocol, loss and return |
| 4–6 | `StatefulService`, `NodeService` | OpenBao cluster, `Identity`, roles | node: policy rules | node: proofs, host access |
| 6–8 | final test and fixes, everyone | | | |

**Cut first:** `Domain` with public names, OpenID Connect (the administrator key stays), `NodeService` waves, five members.
**Never cut:** final tests 2, 3, 5 and 8.

Size: 9,000–12,000 lines including tests *(estimate)*.

## 13. As built

**Store** (`crates/store`)
- Every batch goes through the log with its conditions, which are decided when it is applied, by all members alike. The revision is the number of the record, so revisions have gaps.
- "A leader with a full disk hands over first" holds for a leader that other members can replace. A single one still takes deletes and status.
- Replacing a member: the new one is added first and learns, then `member retire` takes the old one out. Two that learn become voters together, so that there are never two or four for long.
- A failed flush stops the member for good. It is opened again from the log.
- What people ask is answered after a majority has confirmed the leader. Plans use the plain view: they write under the number of the term and with conditions, so a plan on old data is refused.
- `kermanich member check` reads everything that a member has and prints one hash, to compare members by hand.
- `store skip` and `store recover` need no signature yet.

**The leader**
- Everything that acts (driver, syncer, links to nodes) is made anew for each term. What is left of an older term cannot write: the store refuses its number.
- Every member answers people. It passes the question on, and answers questions that only read by itself when there has been no leader for 8 s (`status`: 1 s). These answers say that nobody leads: nodes are `unknown`, nothing is `settled`.
- Taking a member out deletes the token that let it in. The others listen to the newest list of members, not to everyone who was ever one.
- A target belongs to the namespace where it is stored, not to the one that the applied files name: changing or planning it needs `developer` in both.
- Each member keeps the courier's table from its own copy of the store, so a node may ask any courier.

**Nodes and placing**
- One third is counted per zone, and over the whole cluster for machines without the label `zone`. With two zones nothing moves when one is lost, because nobody can tell it from a broken link. More in section 18.
- A lost node waits at most 10 minutes for the replacement of the one before it. So a wrong picture of the world moves the copies of one node (or a tenth of them) at once, and those of a further one every 10 minutes. It never moves more than a third that went silent together.
- A `NodeService` and a `StatefulService` pass over a node on which a copy does not fit, go on with the others, and name it in the status.
- `Job` on a lost node: with `atLeastOnce` (the default) and without disks the next attempt starts elsewhere, and the old copy is stopped when its node comes back. With the other guarantees nothing starts until the node is back or confirmed dead. One minute after the deadline the run ends as `Unknown`, so that a schedule goes on: an agent ends its copies at their deadline by itself. If that agent is dead and the program still runs, two could run at once.
- Claiming copies (`kermanich claim <object> scale`): at most `scale.max`, or 10,000 without one, and only as many as fit now and as the limits of the namespace allow (section 17).
- When a machine has at least two copies of a `Service` more than another that would fit, one copy moves, the new one first. All copies have to be ready for 10 minutes, with no rollout going on and nothing frozen. Copies with disks stay. **One minute is enough while the `Service` runs on fewer machines than it could**: then the next loss hurts more than a move. The machine that takes the copy must have been there as long.
- A node elsewhere reaches the courier through the leader, which lets only `Envelope`, `Certificate` and `NodeKey` through, with the node's own ID.
- **No room for the extra copy of a change:** if `maxDown` allows one copy less, and one old copy whose end really makes room is found, that one ends first. Room that ending copies are about to free is waited for instead. Nothing ends when its end would not help. Without permission (`maxDown: 0`, the default with one copy) the rollout says what a copy needs, which machine comes closest and what it lacks, and that `maxDown: 1` helps. At its deadline it goes back; the version is not marked as rejected, because it was never tried.
- **Copies on machines that do not answer** make the numbers of a step incomplete, and an incomplete answer never passes. Only when the machine counts as lost are its copies left out.
- **One number for memory, on purpose.** `resources.memory` is reserved and is the limit. Kubernetes has two (`requests`, `limits`), so that a machine can promise more than it has; the price is that a copy can be killed for what another one does, and which one depends on the moment ([node-pressure eviction](https://kubernetes.io/docs/concepts/scheduling-eviction/node-pressure-eviction/), `oom_score_adj` by class in `pkg/kubelet/qos/policy.go`). With one number a copy dies only of its own use, and a plan that fits today fits tomorrow. The reason to want two was the full machine during a change, and the rule above solves that. CPU can be shared without killing anybody, so there the second number exists: `cpuMax`.
- The scheduler samples 100 machines that fit. Measured: 10,000 copies on 500 nodes in 0.7 s with commits, on an M4.

**People**
- `kermanich role grant|revoke|list`. A person is a login on the machines of the core. Without any grant, every member of the group `kermanich` may do everything, as in build 1. The first grant ends that and only root can give it.
- Setting a secret needs `operator`. `exec` needs `owner`.
- From a machine outside, a person proves a key over TLS: `kermanich key new` there, `key add <login>` by an owner, `key use` there. A key without a role opens nothing, also when there are no grants at all.
- `kermanich key administrator <folder>`, as root on a member, makes the key for emergencies: it needs no role and no working sign-in. `status` shows its use to everybody for a week.

**Sign-in with a provider (OpenID Connect)**
- One provider for the installation. `kermanich person provider` sets it, only as `owner` of `/` and not from a sign-in. It is no object in files, because whoever may commit could otherwise name a provider of their own and become anybody. The client secret is a `Secret`; the core reads it from the courier for each sign-in and keeps it nowhere.
- The core does the flow, and the console only shows pages. Authorization code with PKCE (S256), `state` and `nonce`, good once and for 10 minutes. The browser keeps a word whose hash the core knows from the beginning, so an answer that belongs to another browser is refused. Checked on the ID token: signature (RS256 or ES256, chosen by the key and not by the token), `iss`, `aud`, `azp`, `exp`, `iat`, `nbf`, `nonce`, with 60 s for clocks, and the claims named with `--require`. An unknown key makes the core read the keys again, at most every 10 s. The token is thrown away afterwards.
- **Who somebody is:** issuer and subject. The e-mail address is only shown. Somebody unknown gets a code; an owner says who that is with `kermanich person accept <code> --as <name>`. If a group of the token has a role (`kermanich role grant group:<name> …`), they come in by themselves, under a name that ends with a part of a hash. The groups are those of the last sign-in.
- **What they may do:** only what a role gives, also when there are no roles yet and everybody on the machines may do everything. The log shows `ann (sso)`. A name is also a login: with the same name both have the same roles. The console shows one picture to all, so it needs the role `viewer` in `/`.
- **What a sign-in never opens**, whatever the role: adding a key that approves deletions, adding a key of a person, a machine or a member, and changing the provider. An approval stays a signature.
- **How long:** 12 hours, or 5 minutes to 7 days (`--for`), and 30 minutes without use at the console. A sign-in is a row in the store. Without the row a request is refused, so signing out, `person block`, `person remove` and taking the role away count for the next change at once, and within 5 s for what only looks (pages, logs, terminals, open connections). **Somebody who is blocked only at the provider stays until the sign-in ends**: we do not hear of it. Block them here as well.
- **Another computer:** `kermanich signin` there shows a code, and the person types it at the console, which shows name and key of the computer. That key is theirs until the sign-in at the console would have ended. So there is one client at the provider, and no secret on computers.
- **When the provider is down**, whoever is signed in stays, nobody new comes in, and `kermanich ui`, keys and the administrator key work as before.
- Codes, begun sign-ins and people who wait are in the memory of the one that leads. After an election they begin again.
- After a restore from a backup, sign-ins from then count until their end. `kermanich person provider …` with the same settings ends all of them.

| Source for the sign-in | Taken | Different, and why |
|---|---|---|
| kubernetes/kubernetes `6554a3ac262b`: `staging/src/k8s.io/apiserver/plugin/pkg/authenticator/token/oidc/oidc.go` | required claims, groups by a named claim, names of the system refused | Kubernetes takes the token of the provider with each request, so nobody can end it early, and it makes a name from a claim. Here the store decides, and an owner gives the name |
| coreos/go-oidc `6b5e2102c9c1`: `oidc/verify.go`, `oidc/jwks.go` | the order of checks, keys read again when none fits, Google's issuer without `https://` | written new, on `ring`; only RS256 and ES256 |
| RFC 7636, RFC 9207, OpenID Connect Core 1.0 section 3.1.3.7 | PKCE, `iss` in the answer, the list of checks | |
| RFC 8628 (device flow) | the letters of the code, 10 minutes, the text that warns of codes from others | the core is the authorization server for computers, because Google offers its device flow only to another type of client |

**Setup of a further machine**
- `kermanich member add <name>` prints a token; `kermanich member kit <file>` writes the keys; `kermanich setup --address … --kit … --member …` on the new machine uses both; then a person compares the fingerprint: `kermanich node accept`.

**Prior art read**

| Source | Taken | Different, and why |
|---|---|---|
| openraft `949610b8` (0.10.2): `openraft/src/storage/v2`, its simulated tests | the order of flush and callback, membership as joint change | our own log file, because the format of build 1 stays; our own simulator with faults of the disk |
| etcd-io/website `d9d123fa`: `content/en/docs/v3.5/learning/design-learner.md` | a new member learns first and does not count, so a wrong address or an overloaded leader costs nothing | two that learn become voters together, and by themselves. etcd leaves that to the operator |
| etcd-io/etcd `2288f747`: `Documentation/postmortems/v3.5-data-inconsistency.md` | the number of the last applied record is written in the same transaction as its effect; content is compared all the time, at the same record | compared by default every 10,000 records. etcd's check was an option that nobody switched on, and passed when the question failed |
| (both etcd texts) | | read after the store was written, as a check. Nothing had to change |
| Kubernetes `1218fe6f`: `pkg/controller/nodelifecycle/node_lifecycle_controller.go` | nothing moves when many are silent; clocks start again when the controller was blind | the neighbours are asked before a node counts as lost |
| OpenBao 2.7.4 `d4c90227aed1`: raft storage, PKI | `retry_join`, `static` seal, roles that fix the name | the courier checks the placement before it asks for a signature |

## 14. Upgrades

**Two numbers** (`sdk/crates/proto/src/version.rs`), because they change for different reasons.
- A **release** is a set of programs that were tested together. Neighbouring releases work together, others refuse each other. Cores and agents say theirs whenever they connect. Whoever says nothing has release 1.
- A **format** is what stands on disks and in the store. The store holds in `_raft/format` which one may be written.

| What a new program wants to write | When it may |
|---|---|
| a new optional field | at once. An old core passes over it, and loses it when it writes the row again |
| a new optional field that protects something | from the new format on, as losing it would be silent |
| a new table | at once, if nothing breaks when an old core leads and does not look at it |
| a new kind of row or a new word in an old one | from the new format on: `View::format()` |
| a new message, or a new word in one | when the other side has the release or names the feature |

**The way back is open until `kermanich upgrade finish`.** It raises the format, which is refused unless every member has said within the last 5 s that it reads it. The record for it is an ordinary one, so members of both releases apply it alike. From then on the member file begins with another word. It is the first file that a core reads, so an old one stops there and has touched nothing. etcd raises its cluster version by itself as soon as all members are new, and has a command that prepares the way back. Here a person decides when the way back ends, so nothing has to be prepared for it.

**`kermanich upgrade --from <folder>`** runs on a member, or on any machine with a key for the cluster, and reaches the others over SSH as root.
1. It reads all programs and compares them with `manifest.json`. Each machine compares again what it got, before it replaces anything. The sums find broken copies. They do not prove who made the programs.
2. It looks at all machines and shows every step with its order. `--plan` ends here.
3. OpenBao first, the active one last, if this release has another one. Then core, courier, engines and console, member by member. The one that leads hands over and is the last. Then the node agents.
4. After each step everything has to be well twice in a row: services run and systemd did not start them again, OpenBao is open, every member votes and is at most 100 records behind, nodes that were ready are ready, and what was settled is settled. Otherwise it waits (`--patience`, 300 s), stops, and says on which machine and why.
5. At the end members with the same revision must have the same content.

It keeps no state. Before each step it looks at all machines and takes the next step from what it sees, so it can be cut off anywhere and started again. While one machine is ill, only work on that machine goes on, because it may be what heals it. While two are, nothing does.

- `kermanich upgrade back` brings programs and units from `/usr/local/lib/kermanich/before` back, agents first. OpenBao stays: it gives no promise that an older one reads its files.
- Copies go on under the `kermanich-hold` that started them. An upgrade restarts no program.
- `kermanich setup --from` refuses another release than the one that is installed.
- With one member there is no core for some seconds. Programs go on.

| Source, read for this | Take | Different here |
|---|---|---|
| etcd `2288f747`: `server/etcdserver/version/monitor.go:66-104`, `downgrade.go:41-60` | the lowest version of all members decides. A server that is older than the cluster version refuses to start | raised by a person, and not as soon as it is possible |
| Kubernetes `5a0d3e2f`: `cmd/kubeadm/app/phases/upgrade/staticpods.go:190-280`, `health.go:70-105` | look before anything, control plane before nodes, keep what was there, wait for each part | it stops and leaves the decision to a person. kubeadm puts a component back by itself |
| k0sctl `8ce01759`: `phase/upgrade_controllers.go` | over SSH, one controller after the other, ready before the next | the one that leads is last, and the cluster as a whole is asked |
| OpenBao `212185b8`: `website/content/docs/guides/upgrade/{index,ha}.mdx` | standbys first, never from a newer one to an older one, no way back with the same data | |

**Files and programs of earlier releases** stay as tests: see `compat/README.md`.

## 15. How we know that the store is correct

**The simulator** (`crates/store/src/sim`) runs the real store with one, three or five members in one thread, with its own clock, network and disks. All chance comes from one seed, which a failure prints.
- Faults: lost, doubled and late messages, cuts in one or both directions, frozen machines, clocks that run 5% too fast or slow, killed programs, lost power also between any two operations of a disk, torn writes, failed flushes, full disks, changed bits, machines replaced by empty ones, two of five members taken out, and power lost right after a snapshot of another member was taken over.
- Clients write with conditions on what they saw, read with confirmation, look without it, and watch.

**The checker** (`sim/check.rs`) does not search for an order. The store names one, the revisions, and the checker proves that it explains everything that clients saw: each write had its conditions at its place, each read saw exactly the content of its revision, nothing that had ended before another thing began has a higher revision, every watch got each change once and in order, and an unclear write happened once or never. Searching, as porcupine does (`97cd067d`, `checker.go`), would be needed only if the store named no order. `crates/server/tests/cores/register.rs` checks real programs from outside, without trusting revisions.

**Planted mistakes.** Twelve are in the code for tests only (`sim::Flaw`), and a test each shows that it is noticed: a disk that lies, reads without a majority, a lost identity, commits before a majority has them, missing flushes, votes only in memory, conditions decided too early, an old leader that writes, a gap in a watch, a watch that goes on over a snapshot, a view that is ahead of its revision, and a state that is ahead of its log.

**Real mistakes that this found**
- After a failed flush the kernel may forget what it could not write and still show it. The store read its log again at the next start, found it whole and flushed it with success, and a later loss of power left a hole. Now everything after the last record that is known to be safe is written anew first.
- `close` gave the folder free before redb had written for the last time.
- The panic hook of the core ended the program where a panic of redb should have been caught.
- Nothing asked for a confirmed read. A leader that woke up after others had chosen a new one answered people with old data. Now it asks a majority before it answers.

**Known faults of what we build on**, looked up on 2026-12-20. These are the newest releases.

| Fault | Can it touch us? |
|---|---|
| redb 5.0.1 panics when the file has another length than a moment ago (`page_manager.rs:973`) | two users of one file do it, 34 times in our race without a lock. None in 500 kills and 2,300 simulated losses of power. Caught, and the state is built again |
| redb opens a file with a damaged header at the commit before | yes, 39 of 800. The revision in the same transaction shows it, and the log fills the rest |
| redb #1717, #1721 to #1726 | speed of repair and of writing, or parts that we do not use |
| openraft 0.10.2, fixed after it in `6185951e`: a crash between taking over a snapshot and shortening the log leaves a log that does not fit | yes. Simulated on purpose, see above |
| openraft `184a9025`, `cce681fd`, `9241ffe1`, `22f7100d`, `5d63eed1` | an assertion of debug builds, delays, and calls that we do not make |
| openraft `729b4875`: a snapshot that was begun before another one was taken over ends after it | no: one lock for both |
| openraft #2806: a reader of the log gets a gap when the log is shortened meanwhile | it could. Reading what is gone is now an error on our side |

Take openraft 0.10.3 and redb 5.0.2 when they are released.

**Open:** 2 of 1,600 new seeds (9313, 10590) leave a member that does not start: power lost right after its first start, a snapshot at revision 0, and openraft finds record 0 given up but nothing applied. No client saw anything wrong. Two plain attempts made it worse and were taken back.

**Is building the state again always possible?** The state file is only a cache of snapshot and log. Two snapshots are kept, and the log back to the older one. So it works with the state damaged, with the newest snapshot damaged too, and after the log was shortened. It does not if the state and both snapshots are damaged. A member that has just taken over a snapshot has only that one, but then there are others to fill it again. In these cases it refuses to start and changes nothing: an empty store must never look like a whole one. The test is `snapshots_clean_up_and_keep_the_audit`.

## 16. Limits for callers, files of each member, and a lost disk

**Who may make the core work how much**

| Who | First message | Connections | Then |
|---|---|---|---|
| A key that nobody knows, on any port | 64 KiB, 10 s | 256 in all, 32 per address, for each port | one question. A node with a token goes on |
| A known key, or a local user, that may only look | 64 KiB, 10 s | 64 per key | |
| A person who may change what runs | 64 MiB, 60 s, 1 million values | 64 per key | |
| A node | 8 MiB per message | 64 per key | |
| A member, for what people asked it | 64 MiB | 1024 per key | |
| The courier's socket | 8 MiB, 60 s | only the core and engines are read at all | |
| An engine's socket | 64 MiB, 60 s | only `KERMANICH_CALLERS` are read at all | |

The number of values is limited before anything is made of them: 64 MiB of empty texts would need 1.6 GB.

**`sources.yaml` and `state.yaml` lie on each member**, and the one that leads goes by its own. The store notes which digests the last leader had (`member_files`, from format 2). Another member that begins to lead with other files holds all syncs, and `status` says so. A change of the file on the one that leads counts. Comments do not. The kit for a new member has both files. A `state.yaml` that cannot be used holds the syncs and promotions until it can, and nothing else.

**A folder without a store** becomes one only where `kermanich setup` left `new-store`, or with a token to join.

**A snapshot that cannot be written** is tried again after 10 s, then less often, up to every 10 minutes. Until then the log stays longer.

## 17. Limits of namespaces

`kermanich limit set /shop --cpu 8 --memory 16Gi --disk 100Gi --copies 50`, `limit list [/shop]`, `limit remove /shop`. `set` changes only what is named; `--cpu none` lifts that part.

- **A limit holds for the namespace and everything below it.** Every limit on the way up counts, so a namespace below can only be tightened.
- **It is set by an owner of the namespace above.** An owner of `/shop` divides what `/shop` has among the namespaces below, and cannot raise the limit of `/shop`.
- **Counted:** CPU and memory that copies reserve, copies, and the sizes of `Volume`s on our own machines, those in the trash too. A container without `resources` counts with its defaults, so nothing gets past a limit by leaving a number out.
- **Not counted:** jobs that have ended, copies of a `Service` that still may run on a lost machine, and those that the installation itself moves from a machine that is emptied. Otherwise a broken machine would keep a full namespace from getting its copies back.
- **The plan** adds up what the files ask for all the time, under every limit that they touch. More than allowed is refused with the missing amount, unless it is no more than before. A `scale.max` that the limit does not reach is a note.
- **Placing** counts again from the rows, in the same change that adds the copies, and two such changes cannot both take the last room. So scalers, claims, jobs, add-ons and rollouts are held as well. The code of the refusal is `OverLimit`.
- **During a change at the very limit** it is as with a full machine: with `maxDown` an old copy goes first, without it the rollout waits, says so, and goes back at its deadline.
- **Lowering a limit stops nothing.** The plan notes it, and nothing more starts.
- The rows are written from store format 2 on, because an older core would lead without looking at them.

| Prior art (Kubernetes `1218fe6f`) | Taken | Different, and why |
|---|---|---|
| `staging/src/k8s.io/apiserver/pkg/admission/plugin/resourcequota/controller.go`: `checkQuotas`, `CheckRequest` | a refusal names what is asked, taken and allowed; two requests cannot both take the last room | counted from the rows each time. The stored sum there is corrected by a controller, and can be wrong until then |
| `pkg/quota/v1/evaluator/core/pods.go`: `QuotaV1Pod` | what has ended, or is stuck on a lost machine, is not counted | copies that are being moved are not counted either |
| `ResourceQuota` as a whole | hard limits on what is reserved | it holds for one namespace there, and here for the tree. There a Deployment is accepted and only its Pods fail; here the plan refuses |

## 18. Zones

A zone is what fails together: a room, a rack, a place. It is the label `zone` of a machine, and the core keeps it: `kermanich node add n4 --zone b`, `kermanich node label n4 zone=b`. What a node says about itself does not count.

**Where copies go**
- **`Service`: `spread: zone` is the default** (`machine` switches it off). A new copy goes to the zone with the fewest copies of its version, and there to the machine with the fewest. It is a wish: without room there it goes elsewhere.
- **`requires: {survives: zone}` makes it a condition.** Zones then differ by at most one copy, and a copy that cannot be placed so waits and says in which zone it needs room. It needs at least two copies and machines in two zones. `survives: machine` asks for the same with machines: two copies are never all on one.
- **A lost zone does not count** for the condition, so its copies are replaced in the others. When it is back, copies move there one at a time, after 10 calm minutes.
- **Fewer copies:** the fullest zone gives one first, in it the fullest machine.
- **`StatefulService`: `spread: zone` only decides where the disks of new copies are made.** Disks on machines, and the copies that use them, stay where the data is.
- The defaults are not written into the objects. An engine of the release before compares the parts that it made with what is stored, and waited for ever for a `spread` that it did not know.
- Machines without the label are all in one zone without a name. A cluster without labels works as before.

**When machines go silent**
- **More than a third of a zone, and more than one machine: nothing moves there.** A single machine is always a fault of its own, however small its zone is.
- **A whole zone counts as lost** when it has been silent for 30 s, neighbours in at least two other zones do not see any of it, and the rest of the cluster is well. With two zones that is never so.
- **Replaced at a time:** one machine or a tenth of the zone, whichever is more, counted for each zone.
- `kermanich node list` and the log say in each of these cases why something moves or not.

| Prior art (Kubernetes `1218fe6f`) | Taken | Different, and why |
|---|---|---|
| `pkg/scheduler/framework/plugins/podtopologyspread/{filtering,common}.go` | the difference to the emptiest zone, counted for each version (`matchLabelKeys: pod-template-hash`); a wish by default | a zone that is lost is not the emptiest one, so a condition does not block its replacement. There that needs `nodeTaintsPolicy: Honor`. And copies move back, which there needs another program |
| `pkg/controller/nodelifecycle/node_lifecycle_controller.go`: `ComputeZoneState`, `handleDisruption` | a state for each zone, and a slower pace in one with many faults | when all of one zone is silent, Kubernetes evicts at full speed, and only stops when all zones are. Here neighbours in two other zones have to agree first |

## 19. Tokens

A copy that has to prove to an outsider who it is asks for a token in its files:

```yaml
spec:
  pod:
    identity:
      tokens: [{audience: sts.amazonaws.com, file: aws}]     # /run/identity/aws
```

- **What it is:** a JWT with RS256 that is a JWT-SVID as well. `sub` is the name that certificates have too (`spiffe://<installation>.internal/w/<id>`), with exactly one audience, for one hour. The names of workload, copy and node are in `kermanich`, for logs only.
- **Who signs:** OpenBao, with the key `signing/workload-token` (RSA-2048), which cannot be taken out. The courier decides what is signed from the placement table: only for copies on the node that asks, and only for audiences in their files. It names the version of the key and writes each token to its log with number and audience.
- **On the node** the file is replaced in one step at 40–50% of its life. If that fails, the old one stays, an alert goes out, and the next attempt is a minute later. No program is ever stopped for it. A program has to read the file again for each use.
- **A copy does not start without its tokens.** An agent of the release before refuses it (`needs: tokens`), and files that ask for tokens are refused until `kermanich upgrade finish`.

**What outsiders need:** `kermanich identity issuer https://id.example.com` once, then `kermanich identity files <folder>`, and the two files on any web host: `.well-known/openid-configuration` and `keys.json`. Nobody from outside has to reach the installation. `kermanich identity` reads them back and says what is wrong.

**Changing the key**, without a token that somebody cannot check:

| Step | What it waits for |
|---|---|
| `kermanich identity new-key`, then publish the files again | – |
| `kermanich identity use-key 2` signs with it | 48 hours since it was made, and both keys readable at the public address |
| `kermanich identity drop-keys`, then publish the files again | 65 minutes, when the last token of the old key has ended |

After a theft both last steps take `--now`. The old tokens are then refused by everybody who reads the new files.

| Prior art (Kubernetes `1218fe6f`) | Taken | Different, and why |
|---|---|---|
| `pkg/serviceaccount/claims.go`: `Claims` | bound to copy and node, only the audiences asked for | the subject is an ID that is never used again, not a name; one audience; an hour at most, without the extension to a year |
| `pkg/serviceaccount/openidmetadata.go`: `NewOpenIDMetadata` | the same two documents | static files outside. There outsiders have to reach the API server or a copy of its answer |
| `pkg/kubelet/token/token_manager.go`: `requiresRefresh` | early renewal with some chance in the time; the old one is used while there is no new one | at half of the life instead of 80%, so that a fault of half an hour is not noticed |

Checked with OpenBao 2.7.4 and PyJWT 2.15 (`crates/courier/tests/openbao.rs`, `check_token.py`). No cloud has accepted one yet.

## 20. A machine that cannot open its keys

A node has three keys: who it is, the one for its envelopes, and the one of its tunnel. A TPM can refuse them for a while, for example when it takes several power cuts for guesses. The agent of a machine with a core talks to it over the local socket, without any key. So the node counted as `ready`, although it had no secret, no certificate and no tunnel, and callers on it lost their requests.

- **The agent says it:** `Hello.locked` has the reason, worked out once at its start. Every 30 s it tries again. When all keys open it starts anew, which stops no program, and its new hello ends everything below by itself.
- **The core writes it down** (`MachineRow.locked`), so it also holds after a change of leader. An agent from before this field only leaves its key out: over the local socket that counts as the same, if the core knew its key before.
- **Nothing new goes there**, neither copies nor moves, not even for a `NodeService` with `alsoClosed`. `kermanich node list` shows `locked` and the reason, and what waits for such a machine says it too (`kermanich why`).
- **What runs there stays.** It is not stopped or moved for this. The machine answers, so it is neither silent nor lost, and what it says about its copies counts as before.
- **Alert** `machine:<name>/keys`, urgent, after a minute. Its text does not have the reason, because a machine wrote that.
- **Updates and drains of other machines** do not begin meanwhile. An update after whose reboot the keys do not open is stopped, and the machine stays drained.
- **An address that moves**, and the balancer of an `Entry` in AWS, use other machines. An address stays if there is no other machine.

**Whether others still call its copies is decided by the callers.** The core does not take the copies out of the lists. Each agent asks each other one through the tunnel, and after 3 s without an answer it sends nothing new to the copies there, unless no copy answers at all. This is the better evidence:
- If only the agent has started again, the kernel still has the tunnel, and calls get through. Taking the copies out would be a fault of our own.
- After a reboot there is no tunnel, and all callers notice within 3 s, also without a core.

For that the others have to go on asking. They did not: an agent that cannot read its key sends an empty tunnel key, the core stored that, and the machine vanished from the lists of all others. Without an entry nobody asked, and its copies counted as any other. **Now an empty tunnel key never replaces a known one.**

**Limits**
- A machine without a core needs its key to reach one. It becomes silent and then lost, as when it is off, and its agent says why only in its own log.
- Callers on the locked machine itself reach only copies on the same machine.
- A rollout still counts a copy there as ready, if its own check says so.

| Prior art (Kubernetes `1218fe6f`) | Taken | Different, and why |
|---|---|---|
| `pkg/controller/nodelifecycle/node_lifecycle_controller.go`: `nodeConditionToTaintKeyStatusMap`, `doNoScheduleTaintingPass` | the condition `NetworkUnavailable` becomes a taint with the effect `NoSchedule`: nothing new, nothing is evicted. It goes when the condition goes | one field and one reason instead of conditions, taints and tolerations. No program can ask to be placed there all the same |
| `pkg/controller/daemon/util/daemonset_util.go:70-100` | | a DaemonSet with host network tolerates that taint, because it may be what brings the network. Our network is part of the agent, so a `NodeService` waits as well |

Tests: `crates/control/src/tests/locked.rs`, and `joining.rs` in the agent.
