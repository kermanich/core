# Protection of the control plane, machines without programs, and limits

Status: built. What is missing is at the end. Code is in this repository and in `node`.

**Goal:** programs on a machine can never hurt the control plane on it, and the core stays small.

## 1. What a machine keeps for itself

The agent offers less than the machine has. The core places by what is offered, so it needs no rule of its own.

| | Machine without a core | Machine with a core |
|---|---|---|
| Memory kept | 5 %, at least 512 MiB, at most 4 GiB, never more than a quarter | in addition 10 %, at least 768 MiB, at most 8 GiB, together never more than half |
| CPU kept | 100m, at most a tenth | 500m, at most an eighth |

- All copies lie in one control group, `/sys/fs/cgroup/kermanich`, with the rest as its hard upper limit. 192 MiB between that limit and the offer are for Envoy and the holders, which nobody counts.
- The same group may use four fifths of all process numbers.
- The programs of kermanich are in `kermanich.slice`: memory that the kernel does not take from them (`MemoryMin`), ten times the weight for CPU and disk, and an OOM score that makes them the last to go.
- Nothing is evicted. Every container has a limit and the sum of the limits fits, so there is nothing that an eviction would have to repair.
- An agent that is updated on a full machine goes on offering what its copies have already. It stops nothing.
- `/etc/kermanich/node.yaml` can say it differently: `reserve: {cpu: 1, memory: 4Gi}`.

## 2. The disk

- **Scratch space** of all copies lies in one file system inside a file, `scratch.img`, whose blocks are taken when it is made: a quarter of what is free, 512 MiB to 200 GiB. Each copy has a quota: what it declares and 1 GiB more. `scratch: 40Gi` in `node.yaml` sets the size, `scratch: 0` goes back to no limit. Copies made earlier keep their old folder until their next version.
- **A program that writes a lot with a small memory limit** used to be killed. What it writes stays in its memory until it is on the disk. If the disk pauses, the whole limit can be on its way there, and then the kernel does not wait but kills. Two things together repair it; each alone does not:
  - The file that serves as the disk for volumes (without `volumeGroup`) is opened with direct access. Otherwise its data is in memory a second time and counts against the program. One that exists already is switched when the agent starts, while volumes are in use. Where the file system below cannot do it, the volumes work as before and the agent says so in its log. On ramfs programs were still killed (2 of 5 writes finished). That direct access is what helps is **not shown**: with a pausing disk 12 of 12 writes were killed without the softer limit, with direct access and without it, and 0 of 84 with the softer limit, again both ways (23 December, 64 MiB limit, one VM; four patterns of pauses). It stays on, because it keeps the data from being in memory twice.
  - Each container gets `memory.high` below its limit: a sixteenth, at least 4 MiB, at most half. 16 MiB has 12, 64 has 60, 256 has 240, 1 GiB has 960. Above it the kernel makes the writer wait. The agent looks every half second. It takes it away when the program needs the memory for itself, and gives it back when it does not (`node/crates/node/src/soft.rs`).
    - *A program that really needs more than its limit* is not held up by it. Six kinds were watched on a machine with two CPUs, 7.5 minutes in all: at once, slowly, very slowly, while reading files, four processes together, and with 1 GiB. All ended with `OutOfMemory` and started again. All of a program stood still for at most 0.44 s before that. Until it ends it counts as ready.
    - *The price:* that sixteenth is missing for files. Programs with 64 MiB that hold 48 to 56 MiB themselves and read a file of 16 MiB again and again read it 7 to 12 times a second instead of 12 to 22 times. At 44 MiB the file no longer fits, and it is 18 times instead of 178. At 36 MiB there is no difference. One run of 40 s each.
- **Images** are not pulled with less than 12 % of the disk free. The store refuses new objects below 10 %, so it is the last to suffer.
- **A disk for the store alone:** `kermanich setup --store-disk /dev/…` puts the store, OpenBao and its audit files there. It refuses a device with partitions, a known signature, a user, or any byte that is not 0 in its first and last 4 MiB. What exists is copied, and one flag file switches all three folders at once. `doctor` says when store and programs share a disk.

- **Weights for the disk** do nothing on most machines, because the kernel uses no scheduler for fast disks. Where a core runs, the agent switches on `io.cost` for the disk, unless somebody has set it already. In a VM with four endless writers beside the store, 99 of 100 flushes took 43 and 60 ms instead of 174 and 93. **The slowest stays above half a second**, because all files share the journal of one file system. Only a disk of its own helps against that. systemd has a tool for the same (`iocost`), and it sets only disks that somebody has measured.

- **Disks of programs** (`Volume`): a node promises only what its disk has. The core chooses a node with room, and the node itself refuses what does not fit, so an old number does no harm. `volumesPromise: 1.5` in `node.yaml` allows more on purpose. `status` warns from 80 % of real data on, and from 90 % the node makes and grows nothing, because at 100 % every volume there fails together.

### What else a program may not use up

| Thing | Limit |
|---|---|
| Open questions to the resolver | 1,024 in all and 64 for each copy. Our own names are answered without a place |
| TCP connections to the resolver | 512 in all, 16 for each copy, 60 s long |
| Answers of a registry | a manifest 8 MiB, a layer what the manifest says, an image 20 GiB and never more than the free disk |
| Memory of the agent | 1 GiB |
| Every system program that the agent starts | 120 s, work on file systems 2 h. One volume that hangs holds up only its own copy |

## 3. Machines without programs

`kermanich setup --no-programs`, `member add --no-programs`, `node add --no-programs`, and later `kermanich node close <name> --why …` and `node open <name>`. It is a property of the machine in the store, with who, when and why. `node list` shows it.

- No new copy goes there. Copies that are there stay, like with `NoSchedule` in Kubernetes. `drain` moves them away.
- A copy whose disk lies on the machine may start there again, because it can run nowhere else.
- During an upgrade a machine cannot be closed ("finish the upgrade first"): a core of the release before would drop the mark when it writes the row again. The same holds for the removal of audit entries from the table below.
- A `NodeService` runs there only with `nodes: {alsoClosed: true}`. Without it, a copy that is there ends with the next version.

## 4. The audit log

- Each member writes one file for each finished day, from its own copy of the table: `/var/lib/kermanich/audit/2026-12-20.jsonl`, and the checksum beside it in the format of `sha256sum`. A file without a correct checksum counts for nothing.
- The leader removes whole days from the table: older than 30 days, or the oldest ones while there are more than 100,000 entries. It is an ordinary change.
- **Every member looks before it applies such a change.** An entry that is in no checked file on this machine is written to one first. If that fails, the member stops and does not apply the change. The same happens before the state of another member takes the place of its own. So no message between members has to be true, and a change of the leader needs no rule.
- The leader waits for members that lag behind, so that they write whole days themselves, but only until the table has twice its limit.
- `history` and the activity list go on in the files where the table ends, at most 256 MiB for one question.
- Files stay 400 days or 5 GiB. `/etc/kermanich/audit.yaml` can set `table-days`, `table-entries`, `file-days` and `file-megabytes`.

**Known limit:** a new member has the files from its own first day on. Older ones are on the others, and `history` shows what the leader has.

## 5. Memory of the core

Measured with `crates/control/src/tests/scale.rs` (`bytes_for_each_object`) and, for cloud objects, `aws/crates/trial/tests/bytes.rs`, which drops the core, the store and the simulated account one after another. MEASURED

Bytes for each small `Config`, everything in one process with the store on a disk:

| Objects | | Before | After |
|---|---|---|---|
| 10,000 | quiet | 5,605 | 4,998 |
| 10,000 | most, while they settle | 44,997 | 8,658 |
| 10,000 | most, after a change of 9,000 | 41,703 | 10,643 |
| 50,000 | quiet | not possible: one commit was larger than a record, and the store said that the disk was full | 1,033 |
| 50,000 | most | | 3,352 |
| 50,000 | a core that has just started | | 527 |

Bytes for each cloud object (a log group that is adopted, 20,000 of them). The store is in memory in this test:

| | Before | After |
|---|---|---|
| The core while all of them are looked at for the first time | 23,700 | 2,080 |
| The core when all is quiet | 550 | 550 |
| The store | 2,980 | 2,980 |
| The simulated account and its log, which grows | 2,400 to 3,100 | the same |
| The whole process at that time | 688 MiB | 275 MiB |

**What it was:** objects that waited for their turn. Each one held the 24 KiB that a turn needs while it runs, and an old view of the store. What waits now holds neither. So 1 million cloud objects need about 2 GiB in the core while all come at once, and about 0.6 GiB later. This is calculated from 20,000, not tried.

**Speed:** 1,000 changes among 10,000 objects settle in 0.46 s, before in 1.2 s. The 5 s in `LESSONS1.md` were gone already when this work began: `owners` read the whole namespace for each child then, and uses an index today. That this was the cause is read from the code, not measured again.

**The next largest** are fixed sums: 32 MiB cache and 16 MiB of changes for watchers in the store, and 56 MiB for the descriptions of all AWS types in the AWS engine. After them comes the row of an object itself.

## 6. Prior art read

| Source | Taken | Different |
|---|---|---|
| Kubernetes `1218fe6f`: `pkg/kubelet/cm/node_container_manager_linux.go` | one limit for the group of all pods, and a smaller number that is offered | a default that fits the machine; `kube-reserved` is empty there unless somebody sets it |
| the same: `pkg/kubelet/eviction/defaults_linux.go` (10 % of the disk, 15 % for images, 5 % of the inodes) | a threshold for the disk before it is full, and images stop earlier | nothing is evicted; scratch space has a hard quota |
| the same: `pkg/controller/daemon/util/daemonset_util.go`, and the taint effect `NoSchedule` | new copies do not go there, old ones stay; a per-node workload has to say that it wants to | one mark, not a language of taints |
| the same, below `staging/src/k8s.io/apiserver`: `plugin/pkg/audit/log/backend.go`, `pkg/server/options/audit.go` (`--audit-log-maxage`, `-maxsize`) | files with limits for age and size | every member has all entries, and the recent ones stay in the store |
| Kubernetes, KEP-2570 `keps/sig-node/2570-memory-qos/README.md` at `a6a23fabd279`, and `pkg/kubelet/kuberuntime/kuberuntime_container_linux.go` in v1.37.0 | `memory.high` below the limit | there it is set once and stays. An early version (factor 0.8) slowed down programs that always use most of their memory, such as Java, and since 1.37 the factor is empty by default, so that existing programs do not change. Here it goes away when a program needs the memory for itself |
| `senpai` of Meta at `c51e8e21de5c`, `README.md` | changes `memory.high` while a program runs | there to find out how much memory a program needs |
| systemd: `systemd.resource-control(5)`; kernel: `cgroup-v2.rst` | protection has to be named in every group from the top | |

## 7. What is missing

| Part | State |
|---|---|
| Small writers on a file system without direct access | still killed: 2 of 5 writes finished |
| An agent that hangs | cannot take `memory.high` away. Programs that hold 58 to 62 of 64 MiB took 2.7 to 5.0 s instead of 1.4 to 2.5 s. With a fixed `memory.high` and nobody to take it away, an earlier test outside the product took up to 30 s instead of 0.1 s. Programs that need more than their limit stand still for more than half of the time instead of ending, and count as ready. A program that reads many files at the same time was not measured. An agent that dies is started again after 0.2 s |
| A limit for each client at the edge | only one for each port (`edgeConnections`, 4,000) and 60 s without traffic. Behind a NAT or a load balancer all clients have one address, so a limit for an address needs to be chosen by somebody |
| A start that hangs in the kernel | holds up the other work of the same holder for at most 60 s, and no other copy |
| Logs of containers | 64 MiB for each container, on the disk of the machine. Very many containers can still use much of it |
| Offering again what `reserve` gives back | only when the agent starts |
| Removing a closed machine's copies by itself | on purpose: `kermanich node drain` |
| Sending the audit files to another place | not built. They are ordinary files, and the backup can take them |
| The audit files of a member that is replaced | gone with its disk. The other members have their own |

## Proof: small programs that write a lot, 22 December

Two VMs (2 CPUs, 3 GiB) with a core each. One has a second disk as `volumeGroup`, the other a file. A program writes a file of 0.6 to 1.6 GB again and again. "Pauses": the disk below the volume stands still for 0.3, 1 or 3 s, every 0.7 s.

| | before | with both parts |
|---|---|---|
| 64 MiB, a file as the disk, no pauses | 1 of 25 writes finished; 47 of 61 with direct access alone | 16 of 16 |
| 64 MiB, a second disk, no pauses | 65 of 65 | 24 of 24 |
| 64 MiB, pauses, both kinds of disk | 0 of 28 | 45 of 45 |
| 16, 32, 256 MiB, 1 GiB, and two containers of 64 MiB, pauses, a second disk | some killed | 155 finished, none killed |
| Jobs that hold 40 to 61 of 64 MiB | 0.3 to 0.7 s | 0.4 to 0.9 s |
| the same, 62 MiB | 0.6 s | 2.4 s |
| Postgres with 512 MiB, `pgbench`, 8 clients | 324 and 383 transactions a second | 388 and 376 |
| Postgres with 256 MiB | 373 and 320 | 290 and 436 |
| flushes of the store beside four endless writers with 256 MiB, 99 of 100, mean of 8 and 7 rounds | 66 ms (49 to 96) | 69 ms (47 to 117) |
| the slowest flush of a round, mean | 174 ms | 118 ms |
| what the four writers wrote in these rounds, and how many were killed | 265 MiB/s, 16 | 569 MiB/s, 0 |

- Postgres, 6 restarts of the agent under load and then a kill: 3,548 and 3,360 confirmed rows, none gone.
- Direct access switched on 15 times while a program wrote: it was never interrupted, and the 59 files that were left had the right checksum when read from the disk.
- **The softer limit has a price for the store.** Compared with direct access alone (not published in that form), 99 of 100 flushes took about 10 ms longer: 72 ms in 7 rounds and 62 in 8 with mirrored order, 66 and 56 in 5 rounds each before that. Two shorter series came out the other way, 80 against 151 ms (2 rounds each) and 84 against 154 (3 and 4 rounds, cut short), because of single bad rounds without it. Rounds differ by more than that. It was accepted on purpose, because programs that are killed are worse. Why it is so is open.
- `io.cost` is not the reason for the kills: with it off, the numbers were about the same.

## Proof on a VM (3 GiB, 4 CPUs), 21 December 02:03–02:11

`e2e/protect/run.sh <out> on|off 4`: hogs that each keep memory just below their limit, spin 8 threads and write until the disk is full, while `kermanich status` and a secret read run in a loop.

| | protection on | protection off |
|---|---|---|
| hogs at the end | 7 | 14 |
| memory available | 1,263 MiB | 117 MiB |
| disk | 28 % | 100 % |
| load | 58 | 120 |
| status: 99 % / slowest | 9 ms / 13 ms | 30 s / 30 s (socket refused) |
| secret: 99 % / slowest | 25 ms / 93 ms | 30 s / 30 s |
| core started again | 0 | 88 |
| failed steps | 0 | 6 |
