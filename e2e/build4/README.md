# The final test of build 4, on three machines

Three VMs (Debian 13, 4 CPUs, 3 GiB), each a member of the store, an OpenBao and a node. They reach each other over one network.

```sh
../../e2e/build4/build.sh <folder>         # kerm-e2e and shop, next to the Linux programs of kermanich
./run.sh <folder> [faults] [seed]          # everything; 200 faults take about three hours
tool/target/release/kerm-e2e drive <phase>…  # single phases, with KERM_OUT=<folder>
```

| Phase | Final test in `spec4.md`, section 10 |
|---|---|
| `up one grow` | 1: from one machine to three while 10 requests a second must not fail |
| `disks` | adds numbered copies with a disk each |
| `policy` | 6: an unlisted connection is refused, and `why` says so |
| `people` | a person on another machine with a key: nothing without a role, then what the role allows, then nothing |
| `spread` | 1: copies move to the new machines by themselves, after a calm minute |
| `volumes` | 5: a copy with a disk on a dead machine does not start elsewhere with an empty one |
| `minority 10` | 3: two of three off for 10 minutes |
| `power` | 7: all three cut at once |
| `faults 200 1` | 2: 200 times at random: power cut, restart, freeze, cut off, kill. The last number is the seed |
| `drain replace` | 4: empty a machine, throw it away, take in an empty one. The last phases: the others know only `m1` to `m3` |

**How it looks at the result**
- The load enters each machine on port 80 with the host name of the `Route`, like a person's request. Every failed one is written down with its time. A check that saw too few requests fails.
- During the faults, a writer changes a label and remembers the last change that was confirmed. At the end every member must show that one or a newer one.
- A node that falls silent counts as `ready` for 15 s more. So after every other fault the test waits 16 s before it asks whether everything is whole, also the machine that was hit. The other faults are followed by the next one at once.
- `kermanich member check` reads the whole content of a member and prints one hash. All three must be equal.

Final test 8, the simulator, is in `crates/store/src/sim`.

## Results of 2026-12-20

On a Mac with an M4, three VMs, while other work kept the Mac busy (its load was between 3 and 101). Most phases ran twice: one by one during the night with earlier programs, and from 07:30 in one run from empty VMs with the programs of 07:27. That run left out the 10 minutes of test 3 and was ended before it threw a machine away, because others needed the memory.

| Final test | Result |
|---|---|
| 1 one to three | none of 253 requests failed (earlier run: none of 265). The shop had spread by itself after 19 minutes, none of 34,865 failed |
| 2 random faults | 135 with seeds 1, 2 and 3, and the last 65 of the 200 with seed 4; see below. No confirmed change lost, the same content on all three |
| 3 two of three off, 10 minutes | earlier programs only: 10 of 6,167 requests failed, all in the first 3 s, when the edge still sent some to copies on the dead machines. Whole 3.2 s after both were on |
| 4 drain and replace | earlier programs only: none of 191 requests failed while draining, none of 3,099 while another machine took the place |
| 5 a disk on a dead machine | the copy waits, `why` says for which machine, and it has its own data afterwards. 4 of 1,374 requests failed, longest silence 0.2 s |
| 6 an unlisted connection | refused, and `why` explains it |
| 7 power cut of all three | whole 42 s after the order to switch them on, the same content (earlier runs: 36 s and 41 s) |

| Faults | Programs | Confirmed changes kept | Failed requests | Longest silence | Whole again, middle / longest |
|---|---|---|---|---|---|
| 25, seed 1 | 05:22 | 4,559 of 4,559 | 625 of 4,704 | 10.3 s | an agent did not come back |
| 60, seed 2 | 05:46 | 20,221 of 20,221 | 369 of 32,498 | 0.8 s | 0.7 s / 4.8 s, but for round 24: never |
| 50, seed 3 | 07:27, with R2, R3 and R6 of the review | 11,316 of 11,316 | 278 of 19,422 | 0.8 s | 0.7 s / 8.6 s |
| 65, seed 4 | 08:15, with all fixes of the review | 21,675 of 21,675 | 196 of 21,677 | 0.5 s | 0.4 s / 13.6 s |

With seed 1 all copies of the shop still ran on one machine, hence the long silence. Two of the 135 were not whole faults: systemd refused to freeze some units (seed 2 round 34, seed 3 round 50, where the same machine's programs had been killed a moment before).

**The whole run with the last programs** (08:15, seed 4, 09:04 to 10:07) passed but for one check:

| Final test | Result |
|---|---|
| 1 one to three, spreading | none of 276, none of 42,636 requests failed |
| 3 two of three off, 10 minutes | **failed: 10 minutes of silence.** The phase `volumes` had switched m3 off just before, so all three copies ran on m1 and m2, the two that went off next. Repeated by hand with a copy on the third machine: 2 of 5,858 failed, longest silence 4.3 s. The phase now waits until the third machine has a copy; it has not run in this form |
| 4 drain and replace | none of 9,627 and none of 590 failed |
| 7 power cut of all three | whole after 49 s, the same content |

This also shows a limit of the product: for about 10 minutes after a machine is back, the copies of a `Service` may share two machines.

**What the faults found**
- An agent waited for ever for a core whose machine vanished during the greeting. It gives up after 30 s now.
- An agent that was killed while LVM activated the pool left it half active, and the volume never came back (seed 2, round 24). It repairs that now. The state was made again on a VM: `vgchange` alone refuses, the new agent had the pool back within 2 s.
- Without a leader, dead machines were shown as `ready`.
- In this test itself: it asked too early whether all was whole, and gave machines an address that `systemd-networkd` removes when it starts again.
