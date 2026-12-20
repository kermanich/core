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
| `spread` | 1: copies move to the new machines by themselves, after 10 minutes |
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

On a Mac with an M4, three VMs, while other work kept the Mac busy (its load was between 3 and 101). The phases ran one by one over the night, with programs of three builds, not as one run of `run.sh`.

| Final test | Result |
|---|---|
| 1 one to three | none of 265 requests failed; the numbered copies were there after 6.4 s. The copies of the shop had spread after about 17 minutes, none of 1,352 failed |
| 2 random faults | **85 of the 200**: 25 with seed 1, 60 with seed 2. No confirmed change lost (4,559 and 20,221), the same content on all three. Seed 2: 369 of 32,498 requests failed, longest silence 0.8 s, whole again in the middle after 0.7 s. Seed 1 was silent for 10.3 s, because all copies still ran on one machine |
| 3 two of three off, 10 minutes | 10 of 6,167 requests failed, all in the first 3 s, when the edge still sent some to copies on the dead machines. Whole 3.2 s after both were on |
| 4 drain and replace | none of 191 requests failed while draining, none of 3,099 while another machine took the place. The old *node* stays in the list as long as a deleted disk on it is kept (7 days) |
| 5 a disk on a dead machine | the copy waits, `why` says for which machine, and it has its own data afterwards. 56 of 4,483 requests failed, longest silence 3.0 s |
| 6 an unlisted connection | refused, and `why` explains it |
| 7 power cut of all three | whole 36 s and 41 s after the last was on, the same content |

**What the faults found**
- An agent waited for ever for a core whose machine vanished during the greeting. It gives up after 30 s now.
- An agent that was killed while LVM activated the pool left it half active, and the volume never came back. It repairs that now; tried by hand on that machine.
- Without a leader, dead machines were shown as `ready`.
- In this test itself: it asked too early whether all was whole, and gave machines an address that `systemd-networkd` removes when it starts again.
