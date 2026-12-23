# Moving a volume to another machine

A local volume stays on the machine where it was made. To empty a machine for good, or to get a bigger disk, a person has to copy the content by hand today, with the program stopped for the whole time. This page says how kermanich does it, with the program away for seconds to minutes. **Nothing here is built yet.**

## 1. What a person does

```
kermanich operate Volume/shop-data move --to m4 --plan
kermanich operate Volume/shop-data move --to m4
kermanich operate StatefulService/db move 2 --to m4
```

The plan is free of side effects and says:

- what moves: this volume, and every other local one that the same program uses, because a program runs on one machine;
- whether the machine has room for the disks and for the program, and what else stands in the way: labels, `spread`, an agent that is too old, no encryption;
- how much has to be copied, and about how long that takes with the limit;
- **how long the program will be away.** Before the first copy only an upper bound can be given. After the second round it is measured: see 4;
- what does not come along: snapshots of the volume stay with the old disk (section 7).

| Option | Default | Meaning |
|---|---|---|
| `--to` | required | The machine. We do not choose it, because somebody who empties a machine has a plan |
| `--limit` | `100Mi` a second | For reading, the network and writing together |
| `--away` | `2m` | Longer than this the program is not stopped without asking. The operation then waits, goes on copying differences, and asks a person |
| `--at` | at once | A time from which on the program may be stopped, such as `02:00`. Everything before that goes on in the background |

`kermanich operation cancel <id>` breaks it off until the switch. After the switch there is `move --to <old machine>`, which is a new move.

## 2. The steps

| Step | On | What | Broken off or killed here |
|---|---|---|---|
| `prepare` | target | An empty thin volume of the same size, under the name `coming-<id>`. The key envelope of the volume is there | It is removed |
| `copy` | both | Snapshot `move-<id>-1` on the source. All blocks that it has go over | The next try goes on at the last block that was confirmed |
| `round-N` | both | Snapshot `move-<id>-N`. Only the differences to the one before go over. Then that one is deleted | The same |
| `stop` | source | The program ends as with any stop, the volume is unmounted and closed. **The source writes down that it does not start it again** (section 5) | The core gives the volume back to the source, and the program starts there |
| `last` | both | The last difference | The same |
| `check` | both | Section 6 | The same |
| `switch` | core | One write to the store: the volume belongs to the target | From here on it goes forward only |
| `start` | target | The program starts there | As with any start |
| `aside` | source | The old disk becomes `moved-<id>-<day>`. After `keepAfterDelete` it is deleted | Repeated |

Rounds go on until the last difference takes less than 5 seconds, or does not get smaller any more. At most 8, because a program that writes faster than we copy never gets there. Then the plan's question comes: how long may the program be away?

Every step is written down before it begins and can be repeated. The state is a row of its own for each move, so that a new leader goes on. One move at a time for each machine, source or target.

## 3. What goes over

**Blocks of the thin volume, below the encryption.** So:

- An encrypted volume is never decrypted for it. What goes over the network is what is on the disk, and the same key opens it on the target. The core lets the courier make an envelope for the target, as it does for each machine that gets a volume.
- Any file system will do, also `none`. File rights, sparse files, hard links and open files need no care.
- Blocks that nobody has written, and those that `fstrim` gave back, do not go over.

**The differences come from the pool itself:** `thin_delta --metadata-snap` compares the maps of two snapshots and reads no data. It gives `different` and `right_only` (copy them) and `left_only` (give them back on the target with `BLKDISCARD`). thin-provisioning-tools are installed already, because LVM needs them. The snapshots are never switched on while they are compared, as its manual asks.

- **There is one metadata snapshot for each pool.** `heal` in `volumes.rs` uses it too. Both take the same lock.
- **The size of a block may differ between two pools.** Everything that goes over is given in bytes, with its place. A discard on the target is made only for whole blocks of its pool, and zeros are written for the rest.
- **The volume grows during the move:** refused, as is a change of `snapshots`. The message says how to break the move off.

## 4. How long the program is away

`stop` + last difference + `check` + `start`. The last difference is known only at the end, so it is estimated from what the rounds have shown: bytes that changed in a second, times the length of the last round, divided by the speed. The status says it, with the speed that was measured:

```
Volume/shop-data moves to m4: round 3, 41 MiB left, the program would be away for about 9 s
```

An estimate is no promise. If the last difference takes more than three times as long and more than `--away`, the move breaks off by itself and the program starts on the source again.

## 5. The program never runs in two places, and never on the old disk

This is the part that can lose data, so it rests on what is written down and not on time.

- **The agent starts programs without the core,** for example after a restart of the machine. So before the last difference is read, the source writes into the file of the volume: `leaving: <number of the move>`, with fsync. From then on `attach` refuses, also after a restart. Only an order of the core with a higher number takes that away.
- **The switch is one write in the store,** which demands that the target has confirmed the whole content with the number of this move, and that the source has confirmed `leaving`.
- **The source dies after `stop`:** if the target has everything and `check` was right, the switch goes on. It does not need the source any more. If not, the volume belongs to the source, and it waits for that machine like any other volume.
- **The target dies before the switch:** the core gives the volume back to the source. The program is away for as long as it takes to notice that. After the switch it is a dead machine with a volume, and the old disk is still on the source for `keepAfterDelete`. `kermanich why` says so and how old it is. It is never used by itself.
- **The core is away after `stop`:** the program stands still until a leader is there. That is why the core asks before `stop` whether all members are up to date, and refuses if one more loss would stop it.

## 6. The check

It must not make the program wait for a whole disk to be read.

1. Every piece of 1 MiB goes over with its SHA-256, and the target compares it before it writes.
2. **While the program still runs,** the target reads each round back from the disk, past the memory (`O_DIRECT`), and compares.
3. The last difference is read back in the same way. It is small.
4. At the end both compare the list of blocks that are in use: a block that the source does not have must not be on the target, and the other way round.

A piece that is wrong is sent again once. Wrong twice: the move stops, and says which machine and which disk. That is a sign of bad hardware, and not of a bad network.

## 7. What does not come along

- **Snapshots of the volume** (`Volume/x@…`) stay on the old disk and go with it after `keepAfterDelete`. The plan says how many and how old. They can be moved too, from the oldest to the newest, each as a difference to the one before. (planned)
- **`--to` the same machine**, for a bigger disk in it: a machine has one pool, and LVM can move it to another disk while it runs (`pvmove`). A page about that is still to be written. (planned)
- `class: aws` and `class: ceph` move by themselves. NFS has nothing to move.

## 8. The way between the machines

- **Inside the tunnel** (WireGuard, 14600/udp), which exists between all machines. So everything is encrypted, also a volume that is not, and no port is opened to the outside.
- The target asks and the source answers, on a TCP port of the tunnel's address that is open only during a move. The core gives both a random word for this move, which is never logged. The source answers nobody without it, and it gives only the snapshots of this move.
- Nothing is run through a shell or SSH. The machines have no login on each other today, and must not get one for this.
- **The agent does it in a child process** with the lowest class for disk and CPU, as `trim.rs` does, so that a disk that hangs does not stop the agent.

## 9. Limits on the load

- The limit in bytes a second counts on the source, for what is read. The target slows down by reading more slowly from the network.
- Snapshots cost room: what the program overwrites during a round stays in the pool. **From 70 % of the pool on** no new round begins, and from 80 % on the snapshots of the move go and the move breaks off. These are the marks at which `volumes.rs` lets other snapshots go. A full pool stops every program of the machine, and a move is never worth that.
- On the target the whole size counts as promised from `prepare` on, so that nobody else gets the room.

## 10. Who may do it

`move` is an operation of the kind, for an `Operator` of the namespace. It loses nothing: the old disk stays. **Its end does lose something:** the old disk is deleted after `keepAfterDelete` without another signature, because the content is on the target. If the volume on the target is `Missing` or `Failed` at that time, the old disk stays and an alert says so.

## 11. In which order it is built, and how it is tested

1. **The copy alone, on the node:** `prepare`, `copy`, `round-N`, `last`, `check`, between two pools. Tests on real LVM in a Linux machine with two groups on loop devices: a program writes at random during the rounds, and at the end the SHA-256 of both devices is the same. With pools of different block size, with discards, with a kill after each piece, with a flipped bit on the target.
2. **The core:** the row, the steps, the plan. Tests with the simulated nodes: a kill of the core, the source and the target after each step. At every moment at most one machine may attach the volume. That is an invariant of the checker, as for `holder` today.
3. **End to end** on three machines: a Postgres that takes writes the whole time moves, and no confirmed write is missing. The measured time away is in the docs. Then the same with a power cut of each machine at the worst moment.
4. `StatefulService … move`, and `node drain` that offers it for what it cannot move today.

## 12. Questions for the owner

1. **May the old disk be deleted after `keepAfterDelete` without a signature?** Recommended: yes, as in 10. Otherwise each emptied machine waits for signatures, for content that is elsewhere.
2. **Shall `node drain` move volumes by itself?** Recommended: no. It would copy for hours when somebody only wants to restart a machine. It shall name the volumes and the command.

## Prior art read

| What | Where | Taken | Different |
|---|---|---|---|
| dm-thin tools (GPL-3.0, run as a program) | `jthornber/thin-provisioning-tools` `32d994b7`, `src/thin/delta.rs`, `man8/thin_delta.txt` | Differences from the maps, with a metadata snapshot | — |
| thin-send-recv (GPL-3.0, read only, no code taken) | `LINBIT/thin-send-recv` `9500857b`, `README.md`, `thin_send_recv.c` | The idea of a full copy and then differences. Discards that are smaller than a block of the target need zeros | It is a pipe through SSH, without a check and without a limit. It knows nothing of who may use the volume |
| Ceph | `ceph/ceph` `aa913ced`, `doc/dev/rbd-diff.rst` | Records for data and for zeros with place and length, and an end record, so that a cut stream is not taken for a whole one | A checksum for each piece, and an answer for each, so that it can go on in the middle |
| Longhorn | `longhorn/longhorn`, `enhancements/20210216-volume-live-migration.md` | "The initial consumer will never write again once the new consumer takes over" is an assumption there | Here it is written down on the source before the last difference |
| VMware | Mashtizadeh and others, "The Design and Evolution of Live Storage Migration in VMware ESX", USENIX ATC 2011 (from memory, to be read again before it is built) | Rounds of dirty blocks do not always end, so they need a limit and a way out | They ended with a mirror of every write, which needs no stop. Our program has to start anew on another machine anyway, so a mirror would save only the last difference |
