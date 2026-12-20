# What builds 2, 3 and 4 taught us

Built in one night, 2026-12-20, on one Mac with 32 GB, by five builders at once. arm64 only. GitHub and AWS were simulated. What is missing is in `CUT2.md` and `CUT4.md` here and in `node`, `CUT3.md` in `aws`, `CUT2.md` in `ui`. The review is in `REVIEW2.md`.

## Numbers

| What | Measured |
|---|---|
| A good version through three installations | 14 min, 0 of 257,583 requests failed |
| Five kinds of bad version | stopped on the first installation within 1 to 2.5 min; the other two never got one |
| 200 random faults on three machines | 0 of 57,771 confirmed changes lost, the same content on all three after each part |
| Power cut of all three | whole after 49 s |
| Leader killed | next confirmed write after 2.7 s |
| Core, node agent in the build 1 test | 30 MB, 27 MB |
| Node agent on a fresh machine after 100 copies came and went | **53 MiB, the limit is 40. Open** |
| Core with 50,000 simulated AWS objects | 2.5 GiB |

## What only real machines and random faults showed

1. **The parts around the store broke, not the store.** Programs killed at a bad moment left LVM half active, and a disk never came back. An agent waited for ever for a core that vanished during the greeting. *Every wait needs an end, every multi-step command of the system a way back from the middle.*
2. **Old information looked true.** Without a leader, dead machines were shown as `ready`. *Whoever cannot know must say so, with the time of the last news.*
3. **Good versions were sent back** because numbers arrived late, and because HTTP 200 counted as a gRPC fault. A thousand simulated worlds did not notice the first one.
4. **A password was destroyed before the disk that needs it**, while the disk still waited for a signature. `keepFor` ties them together. *What belongs together in use has to go together.*
5. **1,000 waiting calls held 995 old pictures of the whole store** in memory.

## What the review showed

Seven serious faults that all tests had passed. Most had one form: **the sender was known, but not whether it may speak about this thing.** A node reported on foreign copies, a Developer sent files with a foreign ID, the console committed for anybody. *For each message: who says it, about what, and where is that compared?*

## Tests that were wrong

- Whole runs broke when one phase left the machines in another state than the next one needs. In the last run "two of three off" had 10 minutes of silence, because the phase before had emptied the third machine.
- A check for "whole" that asked too early read old information.
- Version numbers written into a script.

## Work with several builders at once

- One program of ours took about 260 GB and macOS ended other programs of the owner. Never explained. *Every test program has its own limit of memory, and something from outside watches.*
- Measurements and builds disturb each other. A queue that lets measurements run alone, with a pause after each, worked.
- The long simulations belong into one run at the end, in a release build.
