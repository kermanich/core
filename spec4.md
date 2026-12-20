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
| `NetworkPolicy` | its design | closed by default, `uses` gives permission, report mode for existing namespaces |
| `Domain` | its design | internal names and aliases, public names through RFC 2136 or Cloudflare, certificates through ACME |
| `Identity` | its design | an ID for each workload, certificates and tokens from OpenBao through the courier |

## 7. People and roles

- Sign-in through OpenID Connect, and one local administrator key for emergencies, kept in the recovery kit. Its use raises an alert.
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
- `kermanich member check` reads everything that a member has and prints one hash, to compare members by hand.
- `store skip` and `store recover` need no signature yet.

**The leader**
- Everything that acts (driver, syncer, links to nodes) is made anew for each term. What is left of an older term cannot write: the store refuses its number.
- Every member answers people. It passes the question on, and answers questions that only read by itself when there has been no leader for 8 s (`status`: 1 s). These answers say that nobody leads: nodes are `unknown`, nothing is `settled`.
- Taking a member out deletes the token that let it in. The others listen to the newest list of members, not to everyone who was ever one.
- A target belongs to the namespace where it is stored, not to the one that the applied files name: changing or planning it needs `developer` in both.
- Each member keeps the courier's table from its own copy of the store, so a node may ask any courier.

**Nodes and placing**
- One third is counted over the whole cluster, not per zone.
- When a machine has at least two copies of a `Service` more than another that would fit, one copy moves, the new one first. All copies have to be ready for 10 minutes, with no rollout going on and nothing frozen. Copies with disks stay.
- A node elsewhere reaches the courier through the leader, which lets only `Envelope`, `Certificate` and `NodeKey` through, with the node's own ID.
- The scheduler samples 100 machines that fit. Measured: 10,000 copies on 500 nodes in 0.7 s with commits, on an M4.

**People**
- `kermanich role grant|revoke|list`. A person is a login on the machines of the core. Without any grant, every member of the group `kermanich` may do everything, as in build 1. The first grant ends that and only root can give it.
- Setting a secret needs `operator`. `exec` needs `owner`.
- From a machine outside, a person proves a key over TLS: `kermanich key new` there, `key add <login>` by an owner, `key use` there. A key without a role opens nothing, also when there are no grants at all.
- `kermanich key administrator <folder>`, as root on a member, makes the key for emergencies: it needs no role and no working sign-in. `status` shows its use to everybody for a week.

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
