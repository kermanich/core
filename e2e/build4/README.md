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
| `drain replace` | 4: empty a machine, throw it away, take in an empty one |

**How it looks at the result**
- The load enters each machine on port 80 with the host name of the `Route`, like a person's request. Every failed one is written down with its time. A check that saw too few requests fails.
- During the faults, a writer changes a label and remembers the last change that was confirmed. At the end every member must show that one or a newer one.
- `kermanich member check` reads the whole content of a member and prints one hash. All three must be equal.

Final test 8, the simulator, is in `crates/store/src/sim`.
