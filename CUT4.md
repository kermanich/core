# core, build 4: what is missing

Written by the one who built it. "Not built" means that nothing exists; a file that asks for it is refused with a reason.

## Promised in `spec4.md` and not built

| Part | State |
|---|---|
| OpenID Connect | built for the console and the command line (`kermanich person provider`, spec4.md section 12, "Sign-in"). Left out: hearing from the provider that somebody was blocked there (back-channel logout), more than one provider, accepting people at the console, and people without the role `viewer` in `/`, who cannot use the console |
| Administrator key inside the recovery kit | it is a folder of its own (`kermanich key administrator <folder>`) that a person puts beside the kit. Its use stands in `status` and in the console for a week. No alert is sent for it |
| Signatures for `store skip` and `store recover` | not built. Both say what may be lost and want `--yes`; whoever may write the files may run them |
| Recovery kit typed back as three shares | not built. The kit for a new member is one file that a person carries. Whoever has it and a disk reads every secret |
| TPM | a node's keys are sealed by its TPM since ([node/spec7.md](https://github.com/kermanich/node/blob/main/spec7.md), section 6). The seal key of OpenBao is still a file on each core machine |
| `Domain` with public names and ACME | since item 11: public names with the class `aws`, see [spec7-aws.md](spec7-aws.md). Wildcards, other DNS services and names without a class are not built |
| `Identity`: `spiffe` socket, `external`, `provider`, sessions for AWS | not built. Certificates and tokens work (`spec4.md` 19) |
| `StatefulService`: `questions`, "leader last" | not built. Order is by number |
| `NodeService`: host access under a signed grant, waves larger than one rule | not built |
| `NetworkPolicy`: `deny`, names outside the cluster, a report of what would be refused | not built. `mode: report` opens the namespace and lists nothing |
| `near`, and moving a copy with a disk to another zone | not built. Copies with disks never move; `spread` of a `StatefulService` decides only about new ones |
| Displacing `low` copies | not built |
| Repair of OpenBao after losing two of three | `kermanich member alone` repairs it together with the store |

## Works, with a limit that one should know

- **Limits of namespaces:** the plan does not know what a new add-on or a `Job` will take. Those wait with the reason when their copies start. Disks in a cloud, objects and calls to clouds are not counted, and the web console does not show limits yet.
- **Tokens:** the node keeps no reserve of 24 hours. Without signing for more than half an hour they end, and programs go on with the old file. Nobody pushes the public files or changes the key every 90 days: both are a person's steps, and `kermanich identity` says when the files outside are not right. An OpenBao that was set up before there were tokens has no key for them, and only a root token could add one.
- **Zones:** with two zones nothing moves when one is lost, because nobody can tell it from a broken link. The label `zone` can be changed at any time by an owner; copies follow one at a time.
- **The core vouches for nodes.** A node on another machine reaches the courier through the core, which checks its key and lets it ask only for itself. On one machine the courier saw by itself that root asks. An attacker who controls a core could now register a key for a node that does not exist yet.
- **One login key and one certificate for all three couriers and OpenBao members.** A stolen machine means new keys on all of them, by hand.
- **The root of the workload certificates lives 5 years** and nothing renews it yet.
- **A key of a person is a file** on their machine, without a password and without an end. `kermanich key remove` ends it.
- **Roles and the console.** The console reads once for everybody who is signed in, so a narrow role hides nothing from them there. What they change is checked.
- **A developer may write `access` in files.** The role `owner` is asked for `exec` and roles, not for a changed `access`.
- **Between two refreshes of the courier's table**, a copy that was just moved may get its secret a moment later than its start.
- **A leader whose own courier or OpenBao is down** waits with new secrets until it leads no longer.
- **A mistake that two of three members share** is the truth for the store. The comparison finds a member that differs, not a wrong majority.
- **`/etc/kermanich/join` stays** on a machine that was taken out. Its token opens nothing any more.
- **redb panics when the length of its file changes while it opens it** (5.0.1, `page_manager.rs:973`). The core used to end there again and again, because its panic hook ran before the place that catches this. Now the state is built again from the newest whole snapshot and the log, which always reaches back to the older one of two. Only if the state and both snapshots are damaged does the member say so and not start: replace it, or restore a backup if it is the only one.
- **An upgrade needs SSH as root.** It runs from one place. Programs are compared with checksums, and nobody has signed them.
- **OpenBao does not go back** with `kermanich upgrade back`.
- **Requests may fail in the first seconds after a machine lost its power.** One that only reads is sent again to another copy after 3 s without any sign of life. One that may have changed something (`POST`, all of gRPC) fails, because nobody can know whether it was done. Plain TCP has no second attempt.
- **A program with its own protocol over kept TCP connections** has to end them right after an answer when it gets `SIGTERM`. If it closes at any moment, a request may be on its way, and nothing outside the program can help.
- **Copies that the proxy leaves out because they fail** are not shown in `why` or the console.
- **A copy that answers with errors is found after about five of them, at each proxy.** Until then its requests fail: with one copy of three broken for a minute, 297 of 41,369 (connections broken) and 555 of 41,416 (answers `503`/`UNAVAILABLE`) failed, all POST and gRPC calls, which are not repeated. A gRPC error that follows after a message counts as success.
- **Where all copies fail, each request arrives twice at most** (measured ×1.52 with three copies). The budget for second attempts counts what is open at one moment, so it holds only under load.
- **Alerts:** a message can come twice in one case, and says so with its ID (`spec5.md`, section 5). Own rules look only at requests of a `Service`, not at CPU, memory or numbers of the program itself. A target that Git holds back, and an object that does not get deleted, raise no alert. The core now reads a few values itself: the addresses and logins of receivers. Real services (Slack, a mail server with a public certificate) were not tried.
- **`Telemetry` waits for `kermanich upgrade finish`** on an installation that was upgraded from the release before. Spans have no `auth` yet, and a collector behind a closed network was not tried.
- **A machine that burnt down** can be forgotten only after `kermanich node confirm-dead`, the permits for its disks, and the days for which they are kept (7, or `keepAfterDelete`).
- **After a machine comes back**, copies return to it one by one, after one calm minute, or 10 when the `Service` already runs on as many machines as it can.

- **A member that loses its power within a few disk operations of its very first start** may not start again: openraft finds record 0 given up and nothing applied (simulator seeds 9313 and 10590 of 1,600). Nothing that anybody saw is wrong. Remove the member and add it again. Open, and the soak counts it apart.
- **Credentials that `sources.yaml` names** are not in the kit for a new member. A member that leads without them says `Unreachable`.
- **Local users have no limit of connections** to a socket that they may use. The group `kermanich` decides who may.

## Not tested

- The end of a deletion on a machine that is confirmed dead: in the simulated world only.
- More than three real members, more than three real nodes. Five members and 500 nodes were simulated.
- A real power cut. Killing a VM loses what the guest had not flushed, and the Mac's own disk cache stays.
- Members on different CPU types.
- An upgrade that brings another OpenBao: this release has the same one as the release before. The order of the steps is tested without machines.
