# What build 1 taught us

Build 1 ran on 2026-12-19, in an arm64 Debian 13 VM on a Mac. amd64 was compiled for the node, and never run.

## Estimates against measurements

| What | Estimate | Measured |
|---|---|---|
| Setup of an empty machine | under 5 min | 53 s, with downloads |
| From a commit to a shop that stores an order | 3 min | 11 s |
| Requests that failed during 50 kills of the core | 0 | 0 of 2,268 |
| Shop answers after a power cut, with the core disabled | – | within 10 s |
| Plan of 1,000 new objects | 2 s | 0.03 s |
| Plan of 9,000 new objects next to 1,000 | – | 0.6 s |
| Memory of the core with 10,000 small `Config` objects | 100 MiB | **250 MiB after a change of 9,000 objects**, 92 to 113 MiB after a restart |
| Change of 1,000 objects in a namespace of 10,000 | – | **5 s** |
| Confirmed writes a second, in groups | 2,000 (NVMe) | 8,700 for 50 callers on a Mac SSD with full flush, 235 for one |
| Node agent with 30 copies | 40 MiB | 14 MiB, 31 after pulling images |
| Holder of a copy | 2 MiB | 0.6 MiB |
| Postgres engine | – | 10 MiB |
| OpenBao | – | 60 to 145 MiB, the largest of all |

## What only the whole system showed

The parts had more than 100 tests of their own and passed them. Put together, they failed on:

1. **Names.** The core called scratch space `postgres/tmp`, the node takes no `/`. The fake node of the core's tests accepted everything. *A fake must refuse what the real one refuses.* The node's check of an `Assignment` should move into `kermanich-proto`, so that both sides and all fakes use it.
2. **Packages.** Setup was tested without the final node, which needs LVM tools and a unit for an orderly shutdown.
3. **Stale news.** "Unreachable" from before the first commit stayed for ever, so the installation never counted as settled.
4. **OpenBao's socket mode** is ignored unless user and group are set as well. Setup said "Ready" while the courier was locked out. *Ready must mean that the caller was answered, not that a program runs.*

Three problems were mistakes in the test itself. A check also passed without testing anything: "no request failed", while no request was sent. *Every "nothing happened" check needs proof that it could have seen something.*

## Protections that a simulator found

- A `Refused` after an unclear create must not clear the intent. The first attempt may have worked.
- An answer of a person is valid for one `Next` that saw it. An engine that could not be reached must not use it up.
- `NotFound` has to last as long as the slowest call plus the delay of listings.

## Plans that were wrong

None in the end-to-end test. The simulated worlds count them, but nobody has looked at each kind yet. Do so in build 2.

## For spec2

1. **Memory** (done, see [`spec6-protection.md`](spec6-protection.md)): the history for watchers keeps whole values, also of one very large batch. Keep keys and revisions, and read the value again.
2. **Speed** (done, see the same): find out why 1,000 changes take 5 s among 10,000 objects. First suspect: `owners` reads the whole namespace for each child, and the placement table does so for each `Secret` after changes.
3. **A first version that can never start** shows "nothing to do: it goes on by itself". `why` should say what to correct, as it does for a stopped rollout.
4. **Engines without a list:** Postgres has no way to list strays. `list` needs a list of known servers.
5. **`Next` cannot set a condition,** so "storage is full" shows up only as a failed call.
6. **Backups.** There is none of the store or of OpenBao. No data that matters may go in before that exists.
7. **Network policy.** Copies can reach each other and open ports of the machine. Build 4 closes this. Until then, run only programs that you trust.
8. **amd64** needs a whole run, as soon as a machine is there.
