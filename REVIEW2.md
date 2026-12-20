# Review of builds 2 to 4, 2026-12-20

Read: the repositories at sdk 4d24a40, core cf117d1, node 66c77ae, aws 72acb8a, ui 00869e8.
Line numbers belong to these commits.

The reviewer was another agent, not a person, and found everything by reading; the proofs came later, from those who fixed it (see each status). This does not replace a review from outside.

No way was found to lose data without any signature over a loss that the system itself recognises. The gaps are in
who counts as whom (R1, R2, R3), in what the signer sees (R4), and in losses that are not recognised as such (R8, R9).

## High

### R1. A node may report on the copies of every other node
`core/crates/control/src/link.rs`, `Conversation::copy`, l.672–708. `volume()` just below compares `old.node` with `self.node`. `copy()` does not.
1. One accepted node is taken over. It knows IDs of foreign copies: every node gets them in `NetworkState.copies`.
2. It sends `FromNode::Copy {copy: <foreign>, revision: >= known, phase: Running, ready: true, address: <its own>}`.
3. The core stores the address. `traffic.rs` l.53 uses it for a `Service` (copies with a number keep their slot address), so all nodes and the edge send that service's requests to the attacker. With `ready: false` it takes any service down.
4. With `phase: Gone`, `CopyRow::is_over()` is true: the core thinks the copy has ended and starts a replacement while the old one runs. That breaks "never two copies of one number". A disk on an honest node is still protected by `held_by` in `node/volumes.rs`; a program without a local disk is not.
- Also: a node's own address is not checked against its own range of addresses.
- Proof: by reading.
- Fix: in the `change` closure return when `old.node != self.node`; drop an address outside the machine's /24.

**Status R1 (node, 07:06): right, fixed.** Tests `a_node_speaks_only_for_its_own_copies`, `only_those_who_were_asked_are_heard`, `a_node_cannot_take_the_tunnel_of_another`. Each rule was switched off once, and its test failed.
- Copies: `copy()` now ignores a report on a copy of another node. An address counts only if it is in the node's own 256 or is the copy's lasting one.
- The same gap elsewhere: *usage* (`Pulse.copies`, used by scaling) had it, closed. *Answers about neighbours* (`Seen`): any node could answer a question that was put to others; closed, one answer each. *Volumes* and *sessions* are bound to the node or its connection: sound. *Readiness* is part of the copy report.
- *Numbers* cannot be closed this way: the caller's node counts, also for copies elsewhere. A hijacked node can make a version look bad or good. Open.
- **New, found on the way (R1b, high):** the core passes `Hello.tunnel_key` unchecked to all nodes, and the agent writes it into the settings of WireGuard. With line breaks in it, a hijacked node adds a peer with all addresses on every node; with the key of another node it cuts that one off. Fix: the core refuses what is no key and what belongs to another node, the agent leaves out what is no key.

### R2. Retiring a member does not lock it out
Two separate faults.
- **(a) Its token works for ever.** `core/crates/control/src/nodes.rs` `use_member_token` l.348: `Some(k) if k == key => Ok(false)` looks neither at `until` nor at retirement, and `RetireMember` (`server/src/doors.rs` l.380) leaves the `TokenRow`. `setup/src/member.rs` l.172 writes the token to `/etc/kermanich/join`, and nothing removes it. `server/src/members.rs` `join()` asks again at each start while the machine is not in its own list of members. So whoever has the retired machine sends the same `JoinMember`, becomes a learner, then a voter, has the whole store, and may say `As {person: "root"}` (`doors.rs` l.202). It may even happen by itself when a retired machine is started again.
- **(b) Other members go on listening to it.** `core/crates/store/src/net.rs` `belongs` l.268–279 accepts any key in `peers.told`. That set only grows (`note`, l.154) and `retire_members` does not clean it. Until each member restarts, the retired key may send `Vote`, `Append` and `Chunk` under an unknown member number, so it can disturb elections and possibly, as a pretended leader, write records (the Raft part was not followed to the end).
- Proof: by reading. The existing test `a_member_token_admits_one_key` shows that the second use is accepted.
- Fix: (a) drop the token row in `RetireMember`, refuse after `until` unless the key is still a member, delete `/etc/kermanich/join` after joining. (b) Remove retired keys from `told` and remember them as refused; use `told` only while this member has no membership of its own.

**Status R2 (cluster, 07:16): both right, fixed.** Each fix was switched off once, and its test failed.
- (a) `RetireMember` first deletes the token of that machine, and a used token counts after its time only for a key that is still a member. Tests `a_member_token_admits_one_key` and `two_of_three_gone` (real processes: the retired key sends `JoinMember` and gets `BadToken`).
- (b) `told` now holds only the newest list of members that another member had, and only while it is newer than the own state. Tests `a_member_that_was_taken_out_is_not_known_for_ever` and `two_of_three_gone`: without the fix, m1 answered the retired key over TLS.
- Not done: `/etc/kermanich/join` stays on the retired machine. Its token opens nothing any more.
- Not followed to the end: whether a retired key could have written records as a pretended leader. It is refused before that now.
- The simulator ran again after the change in `net.rs`: seeds 700001 to 703000, no violation.

### R3. A Developer of one namespace can take over a target of another
`core/crates/control/src/api.rs` `load` l.290 asks for the role only in the namespace that stands *in the files*. `plan.rs` `spaces` l.424 accepts a known target ID with another path (a move).
1. `/bank` was applied by hand (targets from Git are refused for `Apply`). Its ID stands in its files and in `status`.
2. A Developer of `/shop` applies files with `target: <ID of bank>`, `namespace: /shop`.
3. The namespace is renamed to `/shop`. The Developer now reads and changes it, and objects that are missing in the files are ordered away. Data still needs a signature, but now from approvers for `/shop`.
- `Plan` goes the same way, also for targets from Git, and shows old values of foreign objects.
- Proof: by reading.
- Fix: in `load`, if the target or one of its namespaces is stored, also ask for the role at each stored path.

**Status R3 (cluster, 07:10): right, fixed.** Test `a_target_stays_with_those_who_may_change_it`. Without the fix it fails: the Developer of `/shop` gets a plan that moves `/bank` to `/shop`.
- `load` (apply and plan) asks for Developer at every stored namespace of the target and at the one that the files name. Namespaces inside a target are always below its path, and `plan.rs` already refuses an ID that belongs to another target.

### R4. The signer does not see the namespace, and a move changes who may sign
`sdk/crates/proto/src/approval.rs` `Lost` has object ID, kind, name and text, but no namespace. CLI (`cli/src/approve.rs` `show`) and console show `Volume/data` without a place. `operations.rs` `approve` l.529 takes the namespace of *now*.
1. An approver is limited to `/shop`. Somebody who may write the files of `/bank` changes `namespace: /bank` to `/shop`; a move is no loss.
2. The next commit deletes a volume. The approver of `/shop` may sign for it and sees nothing unusual.
- Proof: by reading.
- Fix: put the namespace path into `Lost`, so that it is signed and shown. Let a move wait for a signature from an approver of the old path if the target holds data.

**Status R4 (change, 07:25): right.** `Lost` has the path of the namespace, signed and shown (purpose `kermanich-approval-2`). A move does not wait, but whoever signs afterwards must also be allowed for every earlier path. Tests: `a_move_does_not_change_who_may_sign`, `signatures_that_do_not_count`.

### R5. Anybody who reaches port 14610 can stop the core
`core/crates/server/src/doors.rs` `network` l.96–109 and `guest` l.121; `sdk/crates/proto/src/wire.rs` `receive`.
- Any self-made key passes TLS. The first message is read and decoded before the key is looked up. It may have 64 MiB, the number of connections has no limit, and neither TLS nor the first message has a deadline. Some hundred connections fill the memory.
- `Request::As {request: Box<Request>}` is recursive, the CBOR decoder has no limit of depth, and `on_behalf` refuses nesting only after decoding. A stack overflow ends the process; no `catch_unwind` helps. The next leader is hit in the same way. Local users of `client.sock` can do it too.
- Proof: by reading. No limit of depth was found in the source of minicbor-serde 0.7.2; the overflow itself is expected, not shown. rs`, `N=100000`.
- Fix: for strangers: 64 KiB for the first frame, 5 s for TLS and first message, a cap on connections whose key is unknown. Do not nest: `As {person, request: Vec<u8>}` decoded once, or refuse depth before decoding.

**Status R5 (node, 07:06): mostly right, fixed.** Tests `strangers_get_little` (a real core), `nesting_has_an_end`. Switched off once each, and the test failed: size limit (both ways in), limit for one address, the whole treatment of strangers, nesting. Not tested: the limit of 256 in all.
- Not right: the TLS handshake has a deadline of 5 s (`tls.rs`, `Answerer::accept`).
- Before its key is known: 64 KiB for each message, 10 s for the first one, 256 connections in all and 32 from one address. A known key gives its place back at once. A machine whose request to join was refused is cut off after 2 s; before, it could stay for ever.
- Nesting: `wire::decode` refuses more than 128 lists in lists before decoding. This covers `As`, `Value`, and `client.sock`.
- Open: strangers with 8 or more addresses can fill the 256 places, and then a known node or person gets in only by luck. Existing connections stay.
- Open: users of this machine may still send 64 MiB for each connection to `client.sock`, without a limit of connections.

### R6. The console commits for people who have no role
`ui/crates/ui/src/change.rs` `commit` takes `person` only as the author. Reading and planning run as `kermanich-ui`, which is a Viewer of everything (`people.rs` l.126). The core is never asked whether this person is a Developer there.
1. A repository has `direct: true` in `ui.yaml`.
2. Somebody with the role Viewer in `/shop`, or with no role at all, signs in (`kermanich ui`, group of the login socket) and commits to any listed folder, with the console's credentials.
3. The core applies it. A commit without a pull request counts as "somebody who may push has decided" (`pulls.rs` l.475), so deletes do not even wait as a surprise. Data still needs a signature.
- Without `direct` the same person can only push a branch.
- Proof: by reading.
- Fix: before the commit ask the core, in the name of the person, for `Developer` in the namespace of every target that the change reaches.

**Status R6 (console, 07:08): fixed.** As soon as one role existed, the way was closed, but only by accident: the console's own login could not plan. Now the console plans in the name of the person and asks the core (`Question::MayDeploy`) right before a direct push. No answer within 5 s is a no. Each of seven rules was switched off once, and a test failed.

## Medium

### R7. Two signatures for a new approver can be reduced to one
`operations.rs` l.560–564. Adding needs `min(2, approvers for /)`, removing needs 1. With A, B, C for `/`: A signs the removal of B, then of C, then `need` is 1 and A adds anybody alone.
By reading. Asking for these operations needs an Owner of `/`. Fix: removal of an approver for `/` needs as many signatures as adding.

**Status R7 (change, 07:25): right.** Removing an approver for `/` needs as many signatures as adding. Two approvers of whom one lost the key are stuck: have three.

### R8. AWS: losses by a change in place are only known for a short list
`aws/crates/engine/src/depth.rs` `loses` ends with `_ => Loss::Nothing`. Not in it, although `data-types.yaml` says that they hold data: `AWS::ECR::Repository` `LifecyclePolicy` (deletes images), `AWS::DynamoDB::GlobalTable` TTL, point-in-time recovery and replicas (only `DynamoDB::Table` is listed), `AWS::Timestream::Table` `RetentionProperties`.
Such a change runs without a signature. `decide.rs` `correctable` uses the same function, so with `drift: correct` it can even happen without a commit. The list of reviewed types does not cover this: it is about deletes.
By reading. No effect today, because writes to a real account are locked. Fix before unlocking: for types that hold data, an in-place change of a property that is not known to be harmless counts as a possible loss; properties with `Lifecycle`, `Retention`, `TimeToLive`, `Expir`, `Backup`, `Recovery` in their name always do.

**Status R8 (aws, 07:45): right, fixed.** For types that hold data every change counts as a loss, except a short list that somebody has looked at (`HARMLESS` in `engine/src/depth.rs`). 350 types let unknown changes pass before.

### R9. A secret can be destroyed without a signature in two steps
`core/crates/control/src/builtin/secret.rs` l.102: a generated secret with `onLoss: reissue` has `Loss::Nothing` when it is deleted. Changing `onLoss` from `ask` to `reissue` is an ordinary edit. Commit 1 changes the field, commit 2 removes the object, and the only copy of, for example, an encryption key is gone (`max_versions: 1`, metadata deleted).
By reading. Fix: treat `ask` → `reissue` as a named loss, as `DeletionProtection` is in AWS. Check other fields that switch a protection off in the same way.

**Status R9 (change, 07:25): right.** A secret that once was `ask` stays a named loss for ever, whatever the field says later. Changing the field back does not need a signature.

### R10. AWS: after a lost answer a foreign object with the same name is taken over
`engine/src/act.rs` `find` l.377–393 returns an object without any mark if its type cannot carry tags at creation. `control/src/driver.rs` l.1118 accepts it (`is_none_or`).
1. The files create an object of such a type with a name that somebody else uses already.
2. The answer to the create is lost (`Unclear`). With an answer, `AlreadyExists` is handled correctly.
3. `find` gives the foreign object, it becomes ours, and the next change or delete hits it, without a signature if the type holds no data.
By reading; locked today. Fix: a find without a mark asks the person ("is this ours?"), or look before the first create and refuse when the name exists.

**Status R10 (aws, 07:45): right, fixed in the core.** Something with the right name and without our mark becomes ours only if a person says so, and it is not overwritten then.

### R11. Pull requests that were never planned pass without the stop for surprises
`pulls.rs` l.219: forks are left out, and only the first 50 open ones are planned; one merged within the 60 s between two looks, or while the core was down, is never seen. Then there is no `PullRow`, `Expect::of` returns `None` and its deletes run as if somebody had pushed them on purpose. The limit of the gate (10 objects or 20 %) and signatures for data still hold.
By reading. Fix: for a commit without a row ask GitHub for its pull requests (`/commits/{sha}/pulls`). If there is one, answer with an unknown hash.

**Status R11 (change, 07:25): right.** Commits since the last apply are looked up on GitHub; one from a merged pull request without our plan makes deletes wait. More than 50 commits count as unknown. Tested with the simulated GitHub only.

### R12. A promotion takes its rules from the installation that asks
`promote.rs` `answer` l.382–408. `policy`, `commit` and `targets` come from a run file that any installation in `state.yaml` may sign. A `dev` that was taken over writes a run with `policy` other than `pullRequest`, and `prod` pushes the pin to its own branch without a pull request and without the health of earlier groups.
It is limited: `state.rs` `raise` takes only repositories under `commits`, commits that are on the branch, never an older one, and only targets of `prod` itself.
By reading. Fix: `pullRequest` also per repository in the own `state.yaml`, or use the policy of the own copy of the `Promotion`; a config of `prod` says who may ask.

**Status R12 (change, 07:25): right.** `pullRequest: true` for each repository in the own `state.yaml`. Open: who may ask at all (CUT2.md).

### R13. Whoever may push to the state repository, without any key, can stop all cores
`gitsync/src/state.rs` `branch` l.284–297 reads every file of a branch, up to 4 MiB each and any number, whoever signed it; `all` l.277 fetches all branches without the limit of size that `fetch_branch` has (`MAX` is not used here). A branch `run/x` with a few thousand equal files of 4 MiB is small in Git and needs many GB in memory. The core dies, starts, reads it again.
By reading. Fix: return early with `by: None` and no files if the signature does not fit; limit number and total size (for example 1,000 files, 32 MiB); use `too_large` in `all`.

**Status R13 (change, 07:25): right.** Nothing is read from a branch without a known signature; at most 1,000 files and 32 MiB from others; the fetch stops at 1 GiB (this last limit has no test).

## Checked and found sound
- **Signatures**: strict ed25519, own namespace `NAMESPACE`, presence bit, no trailing data; hardware and software keys kept apart. Content has one encoding and holds installation, operation, plan hash, losses and time (at most 24 h). A signature counts once. A changed plan drops permits, and the loss is compared again when the call runs. Another operation or installation does not fit. The first approver: only local `root`, only for `/`.
- **Gate**: no plan, no delete; unknown and data need a permit; workflows, promotions, `replace`, AWS operations and AWS replacement go through the same gate.
- **Roles**: checked on every request including logs, terminals and streams; a stranger by network is never root and may not say `As`; names with ` (ui)` or `/` are refused. `AcceptHistory`, approvers and members need an Owner of `/`.
- **Joining a node**: 15 minutes, first key only, a second key blocks the token, a person compares the fingerprint.
- **Courier**: a node gets envelopes and certificates only for copies that the placement table puts on it; its key is fixed at first use. Names in a request for a certificate are ignored (`use_csr_sans: false`, `use_csr_common_name: false`). The policy for daily work cannot delete.
- **Missing input**: empty, unreadable or partial folders, a missing `sources.yaml`, rewritten history and an unreachable repository change nothing; a removed folder only detaches. AWS: only `ResourceNotFoundException` means gone; an object without properties or half an answer is an error; a failed sweep keeps what was known.
- **Disks on a node**: one holder, written before mounting; a volume that existed and is missing is never made again; an old order changes nothing.
- **Git**: no shell, options and odd addresses refused, branch names checked, `--` before paths, hooks and settings of the machine off, lease on every push of state.
- **GitHub**: a webhook only wakes; signature in constant time, 1 MiB at most. Words from files appear as code; in public repositories only counts. Commands that run are never built from outside text.
- **AWS lock**: engine, `empty` and trial runs use one client that refuses every call that is not on the list of reads while one type is unreviewed. "Simulation" is only a numeric loopback address. Changing one answer in a group breaks its seal. Secrets are `Hidden` and do not appear in errors, plans or session names.
- **Import** writes nothing, says `manage: false`, leaves out objects with a foreign mark. An object with the mark of somebody else is never touched.
- **Console**: token only in a header, no cookies; `Host`, `Origin` and content type checked; strict content policy; listens only on loopback; sessions end.

## Not examined
- core: store engine internals (log, snapshots, simulator; `recover.rs` only in part), `engines`, `remote`, `watch`, `rollout`, the builtin controllers except `secret` and part of `stateful`, `cloud` drift, budget and status, most of the CLI.
- node: `sessions`, `edge`, `mesh`, `tunnel`, `neighbours`, `closed`, `copy`, so also sandbox, proxy and firewall rules.
- aws: `compare`, `sim`, most of `trial`, the library behind `empty` (only its `main.rs`: it checks the lock before deleting).
- the Postgres engine, page scripts of the console, dependencies.
