# Limits

What does not go beyond a number, and why. A limit that you set yourself, such as memory for a team: [Limits and zones](../operate/limits.md).

## Tried, and not only allowed

Sizes that installations of our tests have had. More may work. Nobody has seen it.

| | |
|---|---|
| Machines | 5 virtual ones |
| Members | 3 |
| Small objects in one installation | 50,000, in one test on one machine |
| Objects in a cloud | 20,000, in a simulated account |

## Files

| What | At most |
|---|---|
| One file | 1 MiB |
| All files of a target with its packages | 10 MiB |
| Files in a target | 10,000 |
| Name of an object | 63 letters, digits and dashes |
| Parameters of a package | 100. A text has 4,096 bytes |

## Programs

| What | At most |
|---|---|
| Copies of a `Service` | 10,000 |
| Copies of a `StatefulService` | 1,000 |
| Containers in one copy | 20 |
| Copies on one machine | 252. Each machine has a range of 256 addresses |
| An image, unpacked | 20 GiB, 1,000,000 files |
| Values of one version of a secret | 64 KiB together |
| Logs that are kept | 64 MiB for each container |
| Lines that `--tail` of `kermanich logs` shows | the last 100,000 of each copy. If you ask for more, you get these, and nothing says so |
| Steps of a workflow | 200, with those of the workflows that it calls. At most 4 deep |
| Runs of a job that are kept | `keepRuns`, 50 by default |

## The installation

| What | At most |
|---|---|
| Members | 5. One, three or five are of use |
| Machines | about 250. Each needs one of 255 ranges of addresses |
| Machines of one `NodeGroup` | 50 |
| Deletes for one target within an hour, without a signature | 10, or a fifth of its objects |
| A signature | is valid for an hour |
| A token for a new machine | 15 minutes |
| `connect` | 8 hours, or up to 12 with `--for` |
| `pause`, `freeze`, `hold` | 7 days. 24 hours if you say nothing |

## Time

| What | How long |
|---|---|
| Git is read | every 30 seconds |
| No new call goes to a machine without power | after 0.6 to 0.8 seconds with up to 300 machines, 2.4 to 3.2 with 1,000 |
| A machine is silent, and lost | after 15 and 30 seconds, if no neighbour sees it either |
| Another member leads | 1 to 1.5 seconds of silence, and then a vote. Both together were not measured |
| A faulty step is tried again | after 1 second, then longer, at most 5 minutes |
| A rollout without progress stops | after 10 minutes, `rollout.deadline` |
