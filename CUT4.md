# core, build 4: what is missing

Written by the one who built it. "Not built" means that nothing exists; a file that asks for it is refused with a reason.

## Promised in `spec4.md` and not built

| Part | State |
|---|---|
| OpenID Connect | not built. People are logins of the machines, or have a key (`kermanich key`) that the log notes once an hour when it is used. Roles exist (`kermanich role`) |
| Administrator key inside the recovery kit | it is a folder of its own (`kermanich key administrator <folder>`) that a person puts beside the kit. Its use is an alert in `status` and the console for a week; nothing is sent to anybody |
| Signatures for `store skip` and `store recover` | not built. Both say what may be lost and want `--yes`; whoever may write the files may run them |
| Recovery kit typed back as three shares | not built. The kit for a new member is one file that a person carries. Whoever has it and a disk reads every secret |
| TPM | not built, neither for the seal key nor for a node's key. Both are files |
| `Domain` with public names and ACME | not built. Internal names work |
| `Identity`: tokens (JWT), `spiffe` socket, `external`, `provider` | not built. Certificates work |
| `StatefulService`: `questions`, "leader last" | not built. Order is by number |
| `NodeService`: host access under a signed grant, waves larger than one rule | not built |
| `NetworkPolicy`: `deny`, names outside the cluster, report mode per namespace | not built |
| Spreading by zone | copies are spread over machines, not zones. A `Service` moves one copy at a time when another machine has at least two fewer and all have been calm for 10 minutes. Copies with disks never move |
| Displacing `low` copies | not built |
| Counting "more than a third" and the 10% per zone | counted over the whole cluster |
| Repair of OpenBao after losing two of three | by hand, with `peers.json` as OpenBao describes it |

## Works, with a limit that one should know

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
- **redb panics on some files after `kill -9`.** It is caught, and the state is built again from the log.

- **A request may fail in the first 3 s after a machine lost its power**, when the edge of another one still sends it there. It is not tried again at another copy.
- **A machine that burnt down** can be forgotten only after `kermanich node confirm-dead`, the permits for its disks, and the days for which they are kept (7, or `keepAfterDelete`).

## Not tested

- 200 random faults on three machines: 135 ran (see `e2e/build4/README.md`), none of them with the fixes R1, R4, R5 and R7 to R13 of the review, which came later.
- Drain, replacing a machine, and two of three off for 10 minutes ran with programs of 05:46, before the fixes of the review.
- The end of a deletion on a machine that is confirmed dead: in the simulated world only.
- More than three real members, more than three real nodes. Five members and 500 nodes were simulated.
- A real power cut. Killing a VM loses what the guest had not flushed, and the Mac's own disk cache stays.
- Members on different CPU types or program versions.
