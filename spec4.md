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

**Processor.** The agent says its own with every hello (`platform`, such as `linux/arm64`). A pod may say in `processors` for which ones its images exist. Then its copies and its disks go only to machines with one of them, and otherwise it waits and says which machines have what. A machine that says nothing counts as not known, never as `amd64`. Engines fill the field in for images of ours; today that is production PostgreSQL alone, which exists for `amd64`. The plan refuses a new database of `class: production` if no machine can run it. For images of others nothing is checked: their manifest list names the processors, so the core could read it before placing (planned).

**Target:** 10,000 copies on 500 simulated nodes in 5 s, including the commits.

## 6. New controllers

| Kind | Follows | Build 4 does |
|---|---|---|
| `StatefulService` | its design | names, addresses, volumes per copy, order of updates, `questions`, proofs 1, 3 and 5 of the cut-off list. Proof 2 comes with Ceph in build 5 |
| `NodeService` | its design | one copy per matching node, waves, host access under a signed grant |
| `NetworkPolicy` | its design | closed by default in an installation that begins with this release, `uses` gives permission. Older ones stay open until a policy covers a namespace. `mode: report` lifts the default for its namespace. `backup.to` of a database opens the way to that one port of that one server, for its own programs (`ways_out` in `network.rs`; the agent: `node/spec7.md`, section 7) |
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
- **OpenBao does not check who is left.** `RemovePeer` (`internal/physical/raft/raft.go`, openbao v2.7.4) takes out whom it is told to, and one that joined has no vote before `ServerStabilizationTime`, 10 s (`raft_autopilot.go`). Seen on machines: one of three off, a new one joined 14 s before, a third one taken out: no majority, and no secret could be written. So the core tells the courier which members take connections on port 8201, and the courier refuses if the votes that remain have no majority among them. It waits 20 s for a new vote first.
- **`up to date` counts OpenBao.** Each core asks its courier every 2 s which record its OpenBao has applied (`sys/leader`, `raft_applied_index`) and whether it is the active one, which also names the votes, and tells the others with its status. A member counts when it has a vote and every record that the active one had about 4 s ago. OpenBao's own rule for a vote is weaker: 10 s without a fault, last contact below 10 s, at most 1000 records behind (`defaultAutopilotConfig`). `sys/storage/raft/autopilot/state` would show it, but the policy of installations that exist does not allow that path, and only a root token could change it. The same number is not enough: before anything new is stored, one that is cut off has it too. So each also says whether its own raft sees one that leads (`GetConfiguration`, `LeaderWithID`, `internal/physical/raft/raft.go`). A follower drops that after one heartbeat timeout without contact, 5 s with OpenBao's `performance_multiplier`. `autopilot/state` calls the same `last_contact`, with 10 s. `retire` is refused while a member that stays and is heard does not count. Because OpenBao needs those seconds to notice, `retire` also tries port 8201 of each one that stays at that moment. etcd's `mayRemoveMember` (v3.6.7) asks the same of its connections, 5 s back (`HealthInterval`), and lets a missing answer count as "not connected", as we do.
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
- `kermanich member hand-over --to m2` gives the lead to that member and to no other, `--plan` only looks. The member needs a vote, has to have answered within the last 3 s, may be at most 100 records behind, and its disk must not be nearly full. Otherwise nothing begins, and the answer names the reason. The order is in the audit log, written by the one that still leads.
- During a hand-over nothing is written: the old leader first waits until the new one has the last record (1 s at most) and only then asks it. If the new one does not take over, the old one stands for election again after about 2 s, and the answer says who leads. Of two orders at once the first one counts, and the second is told who leads now.
- It is an order for once. The next election may choose another member.
- A leader that lost its vote but is still in the list gives the lead to a member that votes. As in etcd-io/raft `f35a0221`, `raft.go` (`switchToConfig`, `StepDownOnRemoval`: removed or made a learner), but there it only stops leading, and here another one is asked first, so nobody waits for an election. openraft's `Config::removed_leader_step_down` covers only a leader that is out of the list. Not before that change is confirmed by a majority, only to a member that has the last record and room on its disk, and at most every 10 s. Until then it leads on. Without this the store could stay at three votes of five.
- A member that was away while all others were replaced trusts none of the new ones and stays out. `member list` shows it as `silent`. It has to be taken out and to join again. That is no longer possible with one order after the other, see the next point.
- Nobody is taken out while a member that votes and stays is away or has not got the newest list of members. Members listen only to keys that they know. If one was off while those that it knows were replaced, and the last of these is lost, there are enough votes and still nobody leads (seen in the soak, seed 34517). `retire` waits 5 s for it and then refuses with its name. Several names go in one order (`RetireMembers`), so that two dead ones of five do not block each other; if only one new member could take a place then, three vote and it waits for a second one.
- What this does not cover: members that learn get their votes also while a voter is away, because that is still better than fewer votes. To get stuck then needs two more losses at the same time.
- The way out of that state is `member alone` on the member with the greatest last record, (term, number), the same pair that decides an election. As long as more than half of the members run, it has everything that was confirmed. The revision in `status` can be behind that record for a moment, so `status` shows the pair when nobody leads.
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
- **Disks of a number that was given up** (`operate StatefulService/<name> replace`, or fewer copies) on a machine that a person has confirmed dead go the way of a deleted `Volume`: a signature, `keepAfterDelete`, a second signature, and then they are out of the books and `node remove` works. If the machine comes back before the second step, the disk is kept again. Nothing is destroyed on a machine that is only lost.
- `node confirm-dead <name>` shows the last sign, the last boot, what would start elsewhere and which disks are on it, asks the neighbours at that moment, and wants the name typed. It warns if the machine was heard less than 5 minutes ago or a neighbour reaches it. `--boot` with `--why` is for scripts.
- A node elsewhere reaches the courier through the leader, which lets only `Envelope`, `Certificate` and `NodeKey` through, with the node's own ID.
- **No room for the extra copy of a change:** if `maxDown` allows one copy less, and one old copy whose end really makes room is found, that one ends first. Room that ending copies are about to free is waited for instead. Nothing ends when its end would not help. Without permission (`maxDown: 0`, the default with one copy) the rollout says what a copy needs, which machine comes closest and what it lacks, and that `maxDown: 1` helps. At its deadline it goes back; the version is not marked as rejected, because it was never tried.
- **Copies on machines that do not answer** make the numbers of a step incomplete, and an incomplete answer never passes. Only when the machine counts as lost are its copies left out.
- **One number for memory, on purpose.** `resources.memory` is reserved and is the limit. Kubernetes has two (`requests`, `limits`), so that a machine can promise more than it has; the price is that a copy can be killed for what another one does, and which one depends on the moment ([node-pressure eviction](https://kubernetes.io/docs/concepts/scheduling-eviction/node-pressure-eviction/), `oom_score_adj` by class in `pkg/kubelet/qos/policy.go`). With one number a copy dies only of its own use, and a plan that fits today fits tomorrow. The reason to want two was the full machine during a change, and the rule above solves that. CPU can be shared without killing anybody, so there the second number exists: `cpuMax`.
- The scheduler samples 100 machines that fit. Measured: 10,000 copies on 500 nodes in 0.7 s with commits, on an M4.

**People**
- `kermanich role grant|revoke|list`. A person is a login on the machines of the core. Without any grant, every member of the group `kermanich` may do everything, as in build 1. The first grant ends that and only root can give it.
- **The first grant or share says what it would stop.** From then on a namespace needs a share for each zone and account, also for those in use. The core compares what is in use (`Domain`s, and the namespaces of each target with an account) with what the new rules let, and refuses with `WouldStop` and the missing shares while something would stop. `--keep` writes them in the same transaction as the role, `--yes` goes on without. `share … --remove`, and a share with fewer rights in place of another, go through the same comparison. Taking a role or a person away can stop nothing: a share belongs to a namespace, and a person who still has a role cannot be removed. It is the answer of the core, so a program that uses the API gets the same one. The console gives no roles. Offered is the name itself and never the zone above it: without a list of public suffixes, `shop.co.uk` would become `co.uk`. A share also covers the names below its own and the namespaces below its own, so that much more than today is allowed; a smaller share does not exist. Not covered: a `Domain` that is applied in the same instant. Prior art: `kubectl auth reconcile` (kubernetes v1.34.0, `component-helpers/auth/rbac/reconciliation/reconcile_role.go`) computes missing and extra rules and writes only with `Confirm`, but does not know who uses them. [IAM Access Analyzer](https://docs.aws.amazon.com/IAM/latest/UserGuide/access-analyzer-access-preview.html) shows the findings of a policy before it counts, if somebody asks for it. Here nobody has to ask.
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
- **Shut out:** `kermanich person block <name>` is about the name, however somebody comes with it: sign-in, key, or login on a member. `people::is_blocked` is asked where a key becomes a person, where roles are read, and before every request, so a member that has not heard of it yet cannot let anybody past the one that leads. What is open is looked at every 5 s. The key gets the answer of an unknown key. A name with only a key or a role gets a row without issuer, which older cores read too. Nobody blocks `root`, `administrator` or themselves. The key of an approver is not touched: it opens nothing, and the answer names it.
- **When the provider is down**, whoever is signed in stays, nobody new comes in, and `kermanich ui`, keys and the administrator key work as before.
- Codes, begun sign-ins and people who wait are in the memory of the one that leads. After an election they begin again.
- After a restore from a backup, sign-ins from then count until their end. `kermanich person provider …` with the same settings ends all of them.

| Source for the sign-in | Taken | Different, and why |
|---|---|---|
| kubernetes/kubernetes `6554a3ac262b`: `staging/src/k8s.io/apiserver/plugin/pkg/authenticator/token/oidc/oidc.go` | required claims, groups by a named claim, names of the system refused | Kubernetes takes the token of the provider with each request, so nobody can end it early, and it makes a name from a claim. Here the store decides, and an owner gives the name |
| openbao/openbao `dea3e2b8`: `internal/vault/request_handling.go` (`entity.Disabled`) | looked at for every request and at sign-in, for all ways in of the same person | open streams are looked at too; there the row of the token stays, here sign-ins are dropped |
| kubernetes/website `cd0b9c3a`: `content/en/docs/concepts/security/hardening-guide/authentication-mechanisms.md`; kubernetes/kubernetes `1218fe6f`: `staging/src/k8s.io/apiserver/pkg/authentication/request/x509/x509.go` | a warning: client certificates cannot be revoked one by one | a key is a row in the store and is asked for each time, so it can be |
| github/docs `1811c7be`: `content/admin/managing-accounts-and-repositories/managing-users-in-your-enterprise/suspending-and-unsuspending-users.md` | suspending counts at once and for keys too | there an administrator has to lose that role first; here another owner or root on a member does it |
| coreos/go-oidc `6b5e2102c9c1`: `oidc/verify.go`, `oidc/jwks.go` | the order of checks, keys read again when none fits, Google's issuer without `https://` | written new, on `ring`; only RS256 and ES256 |
| RFC 7636, RFC 9207, OpenID Connect Core 1.0 section 3.1.3.7 | PKCE, `iss` in the answer, the list of checks | |
| RFC 8628 (device flow) | the letters of the code, 10 minutes, the text that warns of codes from others | the core is the authorization server for computers, because Google offers its device flow only to another type of client |

**Setup of a further machine**
- Section 21.

**Prior art read**

| Source | Taken | Different, and why |
|---|---|---|
| openraft `949610b8` (0.10.2): `openraft/src/storage/v2`, its simulated tests | the order of flush and callback, membership as joint change | our own log file, because the format of build 1 stays; our own simulator with faults of the disk |
| etcd-io/website `d9d123fa`: `content/en/docs/v3.5/learning/design-learner.md` | a new member learns first and does not count, so a wrong address or an overloaded leader costs nothing | two that learn become voters together, and by themselves. etcd leaves that to the operator |
| etcd-io/etcd `f5d605a9` (v3.6.0): `server/etcdserver/server.go` (`PromoteMember`, `promoteMember`) | only the member that leads knows whether one that learns has everything, so it alone is asked | `kermanich upgrade` replaces the programs of members that learn first, if they have nothing. etcd leaves the order of an upgrade to the operator |
| etcd-io/etcd `f5d605a9` (v3.6.0): `server/etcdserver/server.go` (`MoveLeader`), and etcd-io/raft `f35a0221` (v3.6.0): `raft.go` (`MsgTransferLeader`) | only a voter gets the lead; it gets the missing records first; nothing is written meanwhile; the order ends when that member leads, or after a time | who is silent, far behind or short of disk is refused before anything begins. etcd tries and runs into its time limit. A second order does not replace the first one. Every member takes the order; etcd's own command looks for the leader itself |
| etcd-io/etcd `f5d605a9` (v3.6.0): `server/etcdserver/server.go` (`mayRemoveMember`, `mayAddMember`), `server/etcdserver/api/membership/cluster.go` (`IsReadyToRemoveVotingMember`) | a member is not taken out if those that are connected would be too few then; one that is off may always go | etcd counts connections only. Its members trust everybody with a certificate of the same authority, so a member that was away takes the new ones for friends. Ours trust single keys, so we also ask whether each one that stays has the newest list. etcd's check can be switched off, ours cannot |
| kubernetes/enhancements `6621df1f`: `keps/sig-architecture/4330-compatibility-versions/README.md` | a new program acts like the one before (`--emulation-version`) and writes nothing that the one before cannot read (`--min-compatibility-version`) until a person ends that | see "The words of the store" in section 14 |
| etcd-io/etcd `f5d605a9` (v3.6.0): `etcdutl/snapshot/v3_snapshot.go` (`modifyLatestRevision`), `etcdutl/etcdutl/snapshot_command.go` | after a restore, numbers must not begin below what others have seen, or these pass over everything that is new | there a person adds a guessed amount to all numbers (`--bump-revision`). Here the machine says its last number for each volume, and the core goes above exactly that. An order to delete a disk is never raised, because the restored store may not know that it was taken back. See `builtin/newer.rs` |
| etcd-io/etcd `9d572027`: `server/etcdserver/version/downgrade.go`, `monitor.go`, `server/storage/schema/migration.go`; `30b5a81e`: `server/storage/wal/version.go` | every field and every word of a record knows the version that it needs | see "The words of the store" in section 14 |
| openraft `949610b8` (0.10.2): `openraft/src/raft/trigger.rs` (`transfer_leader`), `openraft/src/docs/cluster_control/leadership.md` | the transfer, and the advice to watch who leads, because the call returns once it is queued | openraft lets the new one wait for its records; here the old one waits, because it can go on at once if they do not arrive |
| etcd-io/etcd `2288f747`: `Documentation/postmortems/v3.5-data-inconsistency.md` | the number of the last applied record is written in the same transaction as its effect; content is compared all the time, at the same record | compared by default every 10,000 records. etcd's check was an option that nobody switched on, and passed when the question failed |
| (both etcd texts) | | read after the store was written, as a check. Nothing had to change |
| Kubernetes `1218fe6f`: `pkg/controller/nodelifecycle/node_lifecycle_controller.go` | nothing moves when many are silent; clocks start again when the controller was blind | the neighbours are asked before a node counts as lost |
| Kubernetes v1.34.0, Apache-2.0: `pkg/kubelet/kubelet_node_status.go` (`initialNode`, `updateDefaultLabels`) | the agent says the processor of its machine by itself, and says it again each time | there it is the label `kubernetes.io/arch`, and nothing compares it with the image: a copy on the wrong machine ends with `exec format error`. Here the scheduler looks, for images of ours |
| OpenBao 2.7.4 `d4c90227aed1`: raft storage, PKI | `retry_join`, `static` seal, roles that fix the name | the courier checks the placement before it asks for a signature |

## 14. Upgrades

**Two numbers** (`sdk/crates/proto/src/version.rs`), because they change for different reasons.
- A **release** is a set of programs that were tested together. Neighbouring releases work together, others refuse each other. Cores and agents say theirs whenever they connect. Whoever says nothing has release 1.
- A **format** is what stands on disks and in the store. The store holds in `_raft/format` which one may be written.

| What a new program wants to write | When it may |
|---|---|
| a new optional field of a row | at once. An old core passes over it, and loses it when it writes the row again. Each one has a line with the reason in `compat/fields.txt` |
| a new optional field that protects something | from the new format on, as losing it would be silent |
| a new table, a new word in a row, a new kind, or a new field, word or operation of a spec | from the new format on |
| a new message, or a new word in one | when the other side reads the format (`Program.format`) and, if there is one, names the feature |

**The way back is open until `kermanich upgrade finish`.** It raises the format, which is refused unless every member has said within the last 5 s that it reads it. The core also asks what each agent has said last and what each engine says now (`Program.format`), and names all that do not read it. A machine on the list whose agent has never ended its greeting is named too, unless a person has confirmed that it is dead. Release and version do not count: the programs of two published states can have the same ones. The record for it is an ordinary one, so members of both releases apply it alike. From then on the member file begins with another word. It is the first file that a core reads, so an old one stops there and has touched nothing. etcd raises its cluster version by itself as soon as all members are new, and has a command that prepares the way back. Here a person decides when the way back ends, so nothing has to be prepared for it. Before the first program is replaced, every machine gets a note of what it is to have (`awaits.json`: name and checksum of the bundle for its processor). `finish` refuses while a part is something else, so an upgrade that broke off is also seen on the only machine of its kind of processor, where there is nobody to compare with. A note that cannot be read counts as something else. `back` and `finish` remove it.

**The words of the store.** The format rises with every push that writes something which the last published programs cannot read, also if no release was made of them, because people have those programs. Kubernetes does the same with feature gates, each written by hand with its version, and leaves new fields of its API to the reader: they are not pruned. etcd writes a version at each field and word of its protocol, also by hand, and lets a test look for missing ones; its cluster version rises by itself. We write no versions by hand. `compat/run.sh` takes the types of the published programs out of Git and makes the lists (`known.txt` in control, proto and types), and whatever has no line there needs the newest format. The plan and each order say "finish the upgrade first". `Tx::write` looks at every row again, so a guard that somebody forgot ends in a refused write and not in a core that cannot read its store. What the core does by itself waits, and `kermanich status` says what. The proof is a machine's: the tests of the core run on a store of the format before, and the published programs then read every sort of row that was written.

**A feature compares with the format that it came with, as a number, and never with `FORMAT`.** Otherwise the next new format takes away from people what they have, until somebody finishes that upgrade. Found on 24 December before it could happen: with `FORMAT` at 4 and a store at 3, backups of volumes, test pools, captures and the role `tester` would have stopped. `FORMAT` is right only where "the newest" is meant: the lists of words, the end of an upgrade and who may take part in it. `what_came_with_format_3_does_not_wait_for_the_next_one` shows it for a store at 3, `nothing_waits_for_a_format_that_it_did_not_come_with` reads the sources, and in every test of the core whatever is written has to stand in the lists of `tests/before.rs`.

**What an engine adds for its parts.** The guard looks at every depth of a spec, also into `pod`, `uses`, checks and steps; a test puts an invented field at each place of each kind. A new version of an engine can want more in a pod than the one before. `pod.processors` is only a hint, so the core leaves it out until the end of the upgrade, and a part that is there gets it only with a new version that begins for another reason. Otherwise the upgrade would start the only copy of each database again.

**`kermanich upgrade --from <folder>`** runs on a member, or on any machine with a key for the cluster, and reaches the others over SSH as root.
1. It reads all programs and compares them with `manifest.json`. Each machine compares again what it got, before it replaces anything. The sums find broken copies. They do not prove who made the programs.
2. It looks at all machines and shows every step with its order. `--plan` ends here.
3. OpenBao first, the active one last, if this release has another one. Then core, courier, engines and console, member by member. The one that leads hands over and is the last. Then the node agents.
4. After each step everything has to be well twice in a row: services run and systemd did not start them again, OpenBao is open, every member votes and is at most 100 records behind, nodes that were ready are ready, and what was settled is settled. Otherwise it waits (`--patience`, 300 s), stops, and says on which machine and why.
5. At the end members with the same revision must have the same content.

It keeps no state. Before each step it looks at all machines and takes the next step from what it sees, so it can be cut off anywhere and started again. While one machine is ill, only work on that machine goes on, because it may be what heals it. While two are, nothing does.

**Members without a vote are the exception.** No majority needs them. If such a member has no whole store, its OpenBao and its core come first, one after the other, however many there are, and only while every member with a vote is well. The plan names them and says that a backup should be made first. Only the member that leads can tell who has a vote. One that had the store and lost touch still has its vote, so it is never taken for one of these. One of them alone that has everything holds up nothing: voters are added in pairs, so with two members the second one never votes. `upgrade back` does not wait for them, because they only get back what they had. `e2e/members/stuck.sh` shows all of this with the programs of release 1, whose members can stay without the store for ever.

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

**A member that has just joined has one copy of its beginning.** Who the members are stands in record 0. The member applies it, saves it as a snapshot and gives it up in the log, and only later the state file is safe. If the power goes before that, the state file is whole but empty, and it is built again from the snapshot (test `a_young_member_that_lost_both_copies_says_so`, seed 69636). If that snapshot has changed bits as well (seeds 9313, 10590), nothing is left: the member does not start, says so, and has to join again with an empty store. The others go on. In 6,183 seeds without changed bits every member started.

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

**Whether others still call its copies is decided by the callers.** The core does not take the copies out of the lists. Each agent asks each other one through the tunnel, and without an answer it sends nothing new to the copies there, unless no copy answers at all. It notices after 0.6 to 0.8 s that a kernel does not answer, and after 3 s in any other case ([`node/spec2.md`](../node/spec2.md), section 12). This is the better evidence:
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

## 21. Adding a member: how it gets the keys

A member needs what no machine can make for itself: the seal key of OpenBao, the courier's login, the key and certificate of the members, and the key that signs for the installation. Together they are the **kit**. Whoever has it and a disk of a member reads every secret.

Until now a person carried the kit as a file. That is safe against the network, and in practice the file passes through a laptop, a chat or a shared folder and stays there. Its way was up to the person, and so was deleting it.

**Decision: the keys go over the connection, after a person has compared a code.** One command goes from the first machine to the new one, and one code comes back. The kit as a file stays for those who do not want the keys on a network.

```
m1$ sudo kermanich member add m2
    Run this on m2 within 15 minutes:
      sudo kermanich setup --join kc1.…
    Waiting for m2 …
m2$ sudo kermanich setup --join kc1.…
    …
    The code of this machine: K7QM-2XWD-9R4T-HB3C
    Type it on the machine where you ran `member add`
m1  m2 asks to join as 192.0.2.12:14611.
    Type the code that the screen of m2 shows: _
```

**How**
1. The token names the installation, the addresses of its members and their public keys. The new machine speaks to nobody else, so nobody can pretend to be the installation. It is for one name, one machine and 15 minutes.
2. The new machine makes its keys: as a member, as a node, and one only for receiving. It asks with the three public halves (`AskMember`), over TLS that proves the first.
3. **The code** is 80 bits of a SHA-256 over the installation, the name, the token, the address and these three keys. The first machine never shows it. It only says that somebody asks, and which address they give for themselves. That address is part of the code.
4. The person types the code. `kermanich`, running as root on the first machine, works the code out itself from the keys that it is about to encrypt for. Only if both are the same does it read the kit, encrypt it (HPKE, X25519) for the receiving key, and hand it to the core.
5. The core passes the encrypted kit on to that machine. It is only in the memory of the leader, never in the store, its log or a backup. It is dropped once the new machine says that it has written everything, or when the time is over. Another leader does not have it, so the first machine gives it again.
6. The node key was part of the code, so the machine is accepted as a node by the same act.
7. The core lets a member into the store only if it proves that it has the keys: it signs its request with the key of the installation. The token alone is not enough any more.

**Who could get the keys**

| Who | What stops them |
|---|---|
| Somebody with a stolen token who asks first | they get a place in a queue and no key. Their code is not on the screen of the real machine. When the real one asks, two machines have used one token: it ends for both, the log says so, and nobody gets in |
| Somebody with a stolen token who asks later | the same. At worst the person begins again |
| Somebody with a stolen token, before this change | **was a member of the store at once**, without any person: they read everything except the values of secrets, and had a vote. Point 7 ends that |
| Somebody in between | the new machine accepts only keys that the token names, the core sees the key of the new machine, and the code covers all of them. To replace a key they need another one with the same 80 bits, within 15 minutes, for a token that they have not seen before |
| A person who accepts without looking | cannot: there is no yes. The code is on one screen only. A person who is sent a code by somebody else and types it does let that machine in. The question names the address that the machine gives |
| Whoever controls the core's process on a member, but not root | sees only the encrypted kit. It can show wrong names, but the code is worked out by the program of root from the key that it encrypts for |
| A member that was taken over (root) | has the kit already, from its own disk. `member retire` takes away its vote and its place, **not what it knows**. Replacing the keys of the installation is (planned). Until then every secret counts as known to them and has to be changed |
| A repeated request | the same machine gets the same encrypted answer, which only the same receiving key opens. That key is deleted once the keys are written. After "I have them" nothing is given any more |
| Somebody who records the connection and later gets a disk | the receiving key is in no file any more, and TLS has its own keys for each connection. The kit itself is on the disk of a member anyway: a TPM or an encrypted disk protects it there |
| A new machine that is not what it says | nothing stops a person from adding a machine that somebody else controls. Its own proof (TPM) helps only against a changed boot, and is (planned) |

**What is written down:** who made the token, which machine asked and the address it gave, who accepted it, that the keys were handed over and that they arrived, each with the fingerprint of the machine. A token that two machines used is its own entry.

**A token always names a member.** Right after `setup --address` the store may still know the machine as `local`. `member add`, `node add` and `node replace-key` wait for the address, up to 8 seconds, and then refuse. `setup --address` is finished only when the store has it, and `setup --join` refuses a token without a member before it changes anything.

**One machine that was alone.** Without an address it stands in its own store with a key of zeros. A new member copies the oldest records first, so it meets that entry before the one with the real key. It then lets in who sends the copy only by the keys that the token brought. Up to the first release it compared with the zeros and refused, so an installation that began without `--address` had only one copy of its store, and `kermanich member list` never showed the others as heard. The new program repairs such a member by itself once it runs there. Nobody can use the key of zeros to get in (it is one for which anybody can sign). Tests: `one_grows_to_three_and_one_leaves`, `a_member_that_got_nothing_gets_everything_with_this_release`.

**Setup says "Ready"** for a new member only when the member that leads hears its store. A long copy may still go on after that.

**Without a terminal:** `member add` ends after printing the command, and `sudo kermanich member accept m2 <code>` on any member does the rest. There is no option that takes every machine.

**Without the keys on the network:** `sudo kermanich member kit <file>` and `setup --join … --kit <file>`, as before. The new machine then proves that it has the kit (point 7), and a person accepts it as a node.

**Old and new releases.** A token says whether its installation knows this way. If not, setup asks for `--kit`. A new machine with a release from before has the kit and cannot prove it: the core holds its request and names the code, and `member accept` lets it in without giving keys. If a leader from before takes over in the middle of an upgrade, it does not know the question, and the new machine asks until one does.

### One command for every new machine

A machine that only runs programs comes the same way:

```
m1$ kermanich node add n4
    Run this on n4 within 15 minutes:
      sudo kermanich setup --join kj1.…
```

- **The token says what the machine becomes.** `kc1.…` from `member add`: a member of the store, which runs programs too. `kj1.…` from `node add`: a machine that only runs programs. `--member` is another name of `--join`.
- Such a machine gets three programs (`kermanich`, the agent and its holder), the packages that the agent needs, and the units of the agent. No OpenBao, no core, no user of ours, no key of the installation.
- **The code** stands for its name and its key. The core compares it, and not the program of the person: nothing is given away that a core which was taken over could not give away without this. `node accept` still takes the whole key (`SHA256:…`). `node list` no longer prints a line to copy that accepts a machine unseen.
- The same command can be given again, also when the token is used up. It then only puts right what is missing.
- `kermanich upgrade` treats it as before: it finds the machine through the cluster, replaces the agent, and now also `kermanich` itself there. With `upgrade back` that one program stays the newer one, until the next upgrade.
- The programs come from `--from` or from the signed release. From a member, over the connection that the token already secures: (planned), in spec 12.

**From one to the other, without a new installation**

| | Command | What happens |
|---|---|---|
| Programs only → member | `member add n4` on a member, `setup --join` on n4, the code | the same node with the same ID, key, labels, disks and running programs. The core refuses if the machine that asks does not have the key that it knows for this name |
| Member → programs only | `sudo kermanich member leave` on the machine | hands the lead over if it has it, is taken out of the store and of OpenBao, and then deletes its store, its secrets and every key of the installation. Its programs go on |

`member leave` deletes **only after another member has said that this machine is out.** That member asks the others first whether it still leads. No answer, an older release or an answer that does not fit: nothing is deleted. The usual rule holds that 1, 3 or 5 voting members stay, so add another one first. It stops while `recovery.txt` is on the machine, because that may be the only copy. The old part of the audit log moves to `/var/lib/kermanich-old`. It can be cut off and run again.

**A member that was retired, and comes back.** Its store disk died, or somebody retired it from another member: `member add` with the same name, and the printed command on the machine. Setup asks a member whether the old key of this machine is out. If so, it moves what is left of the old store and of OpenBao into `before-…` beside it, and begins anew as the same node. If the key is gone together with the store, the new token is enough: the members give none for a name that they still have.

**The last one goes on alone.** `sudo kermanich member alone` on the member that is left repairs both majorities, that of the store and that of OpenBao. It refuses while any other member still takes a connection, because then two halves could go on. It wants the name of the machine to be typed, stops the services, copies both stores into `before-…` beside them, and only then runs `store recover` and gives OpenBao its `peers.json`. **Before all that it proves itself on copies:** the store is recovered in a folder of its own and names every version that a row refers to; a copy of OpenBao starts alone, without a network (`PrivateNetwork`), and is asked for each. Only names are shown. What is missing, or cannot be asked, stops it before anything has changed, and `--without-secrets "<reason>"` goes past, with an audit entry. OpenBao cannot be asked in place: without a leader it lets nobody read. If the copy does not fit, nothing was changed. A member that is only cut off by the network looks like a lost one, so a person has to know that the others are off.

What the machine knew, it knew: leaving takes the files away and not what somebody copied before.

| Prior art | How it works | What we do differently, and why |
|---|---|---|
| kubeadm, kubernetes `082d04543b44`: `cmd/kubeadm/app/phases/copycerts/copycerts.go`, `app/discovery/token/token.go`, and its guide for high availability | a token, the hash of the CA key, and a key for the certificates. These lie encrypted in a Secret for 2 hours, and the three texts are in one command | the command carries everything that opens the keys, so whoever sees it has the cluster ("keep it secret!"). Here it opens nothing without the code. Nothing lies in the store. We take the pinned key |
| k3s `cff990fc3923`: `pkg/cluster/storage.go`, `pkg/clientaccess/token.go`, and its page on tokens | one server token, without an end. It joins servers and is also the passphrase of all keys in the store, so whoever has it is an administrator | one token for one machine, once, for 15 minutes. It encrypts nothing |
| Talos `f8e385e4d34a`: `pkg/machinery/config/generate/secrets/bundle.go`, `internal/app/trustd/internal/reg/reg.go`, `cmd/talosctl/cmd/talos/apply-config.go` | the file of a control plane machine has all keys, and a person sends it to the machine with `apply-config` | the same idea as our kit: as safe as the way that it takes |
| kubeadm, the same commit: `cmd/kubeadm/app/cmd/phases/reset/removeetcdmember.go`, `cleanupnode.go` | `reset` takes the member out of etcd, warns if that fails, and deletes all the same | here a failure ends it, and nothing is deleted |
| Consul, public documentation only ([certificates](https://developer.hashicorp.com/consul/docs/secure/encryption/tls/enable/new/builtin), [auto_config](https://developer.hashicorp.com/consul/docs/reference/agent/configuration-file/auto-config)) | servers get key and certificate by hand. Clients can show a signed token (JWT) and get certificate, gossip key and ACL token | the client's way shows that a proof can take the place of a person. We use one question for both, see below. For members a person stays |

### Machines of a group that join by themselves

Built: the messages (`sdk/crates/proto/src/proof.rs`), the core (`core/crates/control/src/proof.rs`), the engine (`aws/crates/engine/src/vouch.rs`), the agent (`node/crates/node/src/cloud.rs`) and `kermanich setup --join kg1.…`. The launch template with that command and the role of the machines are made by the group, see [spec7-aws.md](spec7-aws.md), section 6. All of it ran against the simulator only, and nothing in a real account.

A machine that a `NodeGroup` of the class `aws` made has nobody who could type a code. It proves which instance it is. This is only for nodes, never for members.

**One question for all.** A machine asks with its public keys, and something vouches for exactly these keys:

| Proof | Who vouches | For |
|---|---|---|
| `code` | a person has typed the code of these keys | nodes and members |
| `cloud` | AWS says which instance signed a text that contains the hash of these keys | nodes of a group |
| `tpm` | a key in the chip that was listed before signed that hash | nodes (planned) |

All three end in the same function, which takes in one machine with one key. Only what comes before it differs.

**Which proof from AWS.** Two are possible:

| | Identity document of the instance | A signed call of STS |
|---|---|---|
| What it is | a text signed by AWS: account, region, instance | the instance signs `GetCallerIdentity` with the credentials of its role, and the core sends it to STS |
| Bound to our keys | **no.** It never changes. Whoever has read it once, from a log or a program on the machine, can show it | **yes.** The hash of our keys is a signed header |
| Needs | a certificate of AWS per region in our program | a role on the instance, without any permission, and the core has to reach STS |

**The signed call**, because a proof that can be copied proves little. The document stays out.

1. The launch template carries the addresses and public keys of the members and the ID of the group, as text `kg1.…` for `kermanich setup --join`. **No secret**: every program on the machine can read this. Setup writes it down, starts the agent and ends. The agent asks, also after a restart.
2. A group takes part when its file names the role of its machines: `aws.role`. The agent makes its keys and signs `GetCallerIdentity` with the header `x-kermanich-join`: the hash of the installation, the group and its public keys.
3. The core checks that the header is among the signed ones, that its value fits the keys that TLS has proven, and that the time is at most 5 minutes from its own. It sends the call to the STS address of the group's region, which it knows itself. It never takes an address from the machine, follows no redirect, and reads only account and role session from the answer.
4. The session name of an instance role is the ID of the instance. The core takes the machine in only if **all** of this holds: this group made that instance (the handle from our own create, not a tag or a name), it is the account and role of the group, `DescribeInstances` shows it running, the connection comes from one of its addresses, and no machine has joined for it before.
5. It gets its name from its part of the group (`web-2`) and the labels `group`, `ec2-instance` and `zone` from the core, never from itself.

If one of these cannot be read, nothing happens and it asks again. The group is not ready while one of its machines has not joined or is not heard, and says which and why (`status.notReady`). If the core knows no reason after 15 minutes, it points to the log of the machine.

**The format**, the same for the agent, the core and the engine of AWS:

- `JoinRequest` gets one more field, `proof: Option<CloudProof>`. With it `secret` and `name` are empty: a core from before finds no such token and refuses. The core chooses the name.
- `CloudProof { cloud: "aws", installation, group, region, headers: Vec<(String, String)> }`. The core makes method, host, path and body itself: `POST https://sts.<region>.amazonaws.com/` with `Action=GetCallerIdentity&Version=2011-06-15`. `region` has to be that of the group.
- `content-type` and the body are constants (`FORM`, `BODY`), and the engine adds them.
- Exactly these headers, each once and in small letters: `authorization`, `x-amz-date`, `x-amz-security-token`, `x-kermanich-join`. Anything else, a second one, a line break in a value, or more than 8 KiB in all is refused before anything is sent. `content-type`, `host`, `x-amz-date`, `x-amz-security-token` and `x-kermanich-join` have to be the `SignedHeaders`, in this order, and the scope in `authorization` has to be this region and `sts`.
- `x-kermanich-join` is the SHA-256, in hex, over our wire format of `("kermanich: a node of a group, 1", installation, group, node key, tunnel key)`. One function in the crate `proto` makes it for both sides. The core takes the node key from TLS and the tunnel key from the `Hello` of the same request. The key for envelopes is not in it: the node registers that one after it has joined, over the connection that its node key proves.
- The engine answers `By(Instance { account, role, instance, running, zone, addresses })`, `Refused(why)` or `Unclear(why)`. It only reports; the core compares. `Unclear` becomes `Pending` for the agent, which asks again after 15 seconds with a fresh signature. After `Refused` it asks again after 5 minutes: a core of the release before, or one that has just been restored, says no as well, and a machine that nobody watches would stay outside for good.
- **Whose clock.** That of the core that leads. Each `Pending` brings its time, and the next signature has that time, so a machine whose clock is wrong at its first start gets in with its second question. Its own clock is not changed. If the clock of the core is wrong by more than AWS allows, AWS refuses the signature as expired; that is `Unclear`, and the group shows no reason, but the log of the machine does.
- The same key for the same instance once more is the same request and gets the same answer, because an answer can get lost. Another key for an instance that has joined is refused.

| Who | What stops them |
|---|---|
| A program on the instance that reads the credentials of the role | the instance joins only once, and before any copy runs there. Copies reach neither 169.254.169.254 nor fd00:ec2::254, whatever the policies say: the test `copies_do_not_reach_the_metadata_of_a_cloud` reaches both without our rules and neither with them. Programs in the network of the machine do not exist: `host-network` is refused by the schema and by the agent. Whoever is root on the machine can speak for it, before it joins |
| Somebody with other machines in the account | the instance has to be one that this group made |
| Somebody who has a recorded call | it is good for one set of keys, and TLS proves them |
| A machine that lost its keys | is refused, because nobody can tell it from a thief. It counts as not heard, so the group is not ready and says why. See below |
| Many strangers | at most four questions go to AWS at a time, the others are told to wait. Nothing is written about a machine before AWS has said that the group made it |

**A machine that lost its keys.** Nothing is deleted by itself. A person has two ways:
- `kermanich node replace-key web-2`, and `kermanich-node new-keys <token>` on the machine. It stays the same node with its disks.
- `node confirm-dead` and `node remove`. The core remembers that this instance has joined, so it never comes back, and the group makes another one under the same name once the old one is deleted. **That delete always needs a signature.** The exception for a smaller group does not apply, as nobody has seen the machine empty.

**What only a real account can show**, and no test here does:
- that the session of an instance role has the name of the instance, and that AWS takes our signature with exactly these headers (the simulation checks it with our own code, which is tested against botocore);
- the address of the connection. If the machine reaches the core through a NAT gateway or a load balancer, the core sees that address, which is none of the instance, and the machine does not get in. The group says so. The core then has to be reachable from the subnet itself, by a private address or a VPN;
- how long `DescribeInstances` lags behind, and the words with which STS refuses a signature that is too old.

| Prior art | Taken | Different, and why |
|---|---|---|
| kops `acf03d0bc1c6`: `pkg/bootstrap/awsbootstrap/verifier.go`, `authenticator.go` | the signed call with a hash of the request in a signed header, the check of host and path, the look at the instance | kops accepts every instance with a role of the nodes and reads the group from a tag. We know what we made. It calls the machine back on its private address; we compare the address of the connection, which needs no open port |
| spire `245f1ace`: `pkg/server/plugin/nodeattestor/awsiid/iid.go` | one joining for each instance, and `DescribeInstances` | it uses the document |

Tests: `aws/crates/trial/tests/joining.rs` (core, engine and simulated account), `proof.rs` in `proto`, `cloud.rs` in the agent, `traffic.rs` for the metadata address.

## 22. Who may attach a `Route` to an `Entry`, and who has a host

```yaml
kind: Entry
name: public
spec:
  allow: [/shop, /pay]      # these namespaces and everything below them
---
kind: Route
name: web
spec:
  hosts: [shop.example.com]
  share: [/pay]             # may serve more paths of these hosts
  to: Service/web
```

**`allow`**

| Question | Answer |
|---|---|
| No `allow` | every namespace, as before |
| `allow: []` | nobody. An empty list is an answer, a missing one is not |
| `/shop` | `/shop` and `/shop/eu`, not `/shopping`. `/` means all. What is no path (`shop`, `/shop/`) refuses the file. A namespace that does not exist yet is a note in the plan |
| A new `Route`, or a changed one, from another namespace | its plan is refused and names the `Entry` |
| A `Route` that was there before the list | goes on until the plan of the `Entry` is applied. That plan has a note with each `Route` that stops then, its hosts, and why. Nothing is deleted: the `Route` stays, does not serve, and says why. It serves again when the list has its namespace, also if a younger `Route` has got its host meanwhile. The plan names that one too |
| A list that an older release stored | does not count yet, because that release never read it. An upgrade, or a backup from then, cuts nobody off. See below |
| Other changes in the files of that team | go on. An unchanged `Route` never refuses a plan |

**When a list counts.** Applying a plan with the `Entry` writes the list a second time, into its private state, and only that one counts for Routes that are there. So the core does not compare versions. An installation that has stored `allow` for longer than it is read has no such mark, whether it was upgraded or restored:

- All Routes that are served go on, and their teams can change them. A new `Route` from a namespace that is not on the list is refused at once, because nobody loses anything by that.
- The status of the `Entry` says: "`allow` is not in force yet. It would take 2 out: Route/web in /old, … Apply Entry/public to put it in force".
- The next plan of these files has a line for it, also if no file has changed, and names each `Route` that stops. With a repository that is the next commit for this target, whatever it changes.

**A list that takes many out waits for a person.** The gate counts each `Route` that would stop like a delete. If that is too many ([`spec1.md`](spec1.md), section 6), the plan says which ones, the new list is stored, and the one before it counts until somebody runs `kermanich approve`. The question does not run out. New Routes have to fit both lists meanwhile. `kermanich cancel` leaves the old list in force. Taking a namespace out of `share` has no such brake yet.

**Who has a host**

- A host belongs to the namespace of the oldest `Route` that names it, until that one gives it up or is deleted.
- **In the same namespace** any number of Routes may name a host, each with paths of its own. An exact path wins over a prefix, and a longer prefix over a shorter one, whoever wrote it.
- **From another namespace** a `Route` may do that only if a `Route` of the owner names it in `share`. Otherwise the plan refuses it and names the owner. So nobody takes `/login` of a host from another team.
- The same host with the same path twice is refused in the plan, with the name of the other `Route`.
- A name below a wildcard of another namespace (`shop.example.com` below `*.example.com`) takes callers away from it, so it needs `share` as well. Names that were there before the wildcard stay.
- A host has one answer to plain HTTP. A `Route` that joins with another `http` is refused. When the owner changes it later, the answer of the owner counts.
- If two have the same host and path all the same (two plans at the same moment, or files from before this rule), the older one serves, then the one with the lower ID. The other one says who has it.

**Where it is checked:** in the plan, in the list that the core sends to the proxies (`control/src/routes.rs` for both), and by the agent, which gets `allow` and the namespace of each rule and leaves out what does not fit. An agent from before gets the same list as ever: Routes that share a host arrive as one entry with the rules of all.

**One mistake costs one `Route`.** The agent leaves out what it cannot serve, and brings everything else into force. What the `Route` served before goes on, except for hosts that somebody else has now. If only Envoy finds the mistake, the agent finds out by halves which entry it is (at most 40 attempts; what is still open then is left out). The agent tells the core which entries it left out and why, and the `Route` shows it.

**Before this section** the field `allow` was accepted and did nothing. The plan also let two Routes share a host with different paths, and the agent then refused the whole list, so one team could stop the changes of all.

**Limits:** `share` does not say which paths. An agent from before still refuses a whole list, but the core no longer sends one with such a mistake.

**Prior art**

| Source | There | Here |
|---|---|---|
| Gateway API, 18b906402d68, `apis/v1/gateway_types.go` (`AllowedRoutes`) | `from: Same` by default, or all, a selector of labels, or none | all by default, because there is one `Entry` for the installation and it works that way today. Paths and not labels: whoever may write labels could let themselves in |
| the same, `httproute_types.go` | Routes with the same host are merged: exact path, longest prefix, then method, headers and query, then the older Route, then the name. Also across namespaces, if the Gateway lets both in | the same order, as far as we have the fields. Not across namespaces without a word of the owner, because the more specific path is how one team takes `/login` from another. The same path twice is refused before it is there |
| OpenShift router, a1847159ae4f, `pkg/router/controller/unique_host.go` | the namespace with the oldest route owns the host; the others are not served and get `HostAlreadyClaimed` | the same rule, and already the plan refuses it |
| Gateway API, `ReferenceGrant` | the owner of a Service lets a Route of another namespace lead to it | the same idea for hosts: the owner says who else. For services it is not needed: a `Route` leads only to services of its own namespace |
| Gateway API, `apis/v1/shared_types.go`, `RouteConditionPartiallyInvalid` | an implementation may drop the rules that are wrong, or go on with the last good state, and has to say so | the last good state of that `Route`, and it says so |
