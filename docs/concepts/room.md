# Room on a machine

How much fits on a machine, which one a copy goes to, and what happens when memory runs out.

## What a program asks for

```yaml part
resources: {cpu: 100m, memory: 128Mi}
```

| | Reserved | Limit |
|---|---|---|
| `memory` | yes | **The same number.** A program that wants more is ended and started again |
| `cpu` | yes | None. What nobody needs goes to whoever wants it. `cpuMax` sets a limit |

If you say nothing, it is 100m and 128Mi for each container. `100m` is a tenth of a processor.

**A machine never promises more memory than it has.** So nothing is thrown out when it gets tight, and one program cannot take the memory of another. The price: memory that is reserved and not used lies idle. Write what the program needs at its peak, and look now and then in [the console](../operate/console.md) what it really takes.

## What the machine keeps

| | Machine without a core | Member |
|---|---|---|
| Memory | 5 %, from 512 MiB to 4 GiB, at most a quarter | in addition 10 %, from 768 MiB to 8 GiB, together at most half |
| CPU | 100m, at most a tenth | 500m, at most an eighth |

And 192 MiB for the proxy and the holders. `reserve` in [node.yaml](../reference/settings.md#etc-kermanich-node-yaml) changes it. `kermanich node list` shows what is left.

An example: a member with 8 GiB keeps 512 MiB and 819 MiB. With the 192 MiB, about 6.5 GiB are left for programs.

The programs of kermanich are protected from yours: they have memory that nobody takes from them, and come first at the processor and the disk.

## Which machine a copy goes to

1. **Where it fits:** enough CPU and memory, the processor if [`processors`](../reference/kinds/Pod.md) names one, the volume that it needs, a machine that is neither closed nor being emptied.
2. **Apart from the others:** first another zone, then another machine. Without room it gives way, unless `requires: {survives: machine}` says that it must not.
3. **Of these, the emptier one.**

If no machine fits, the copy waits, and `kermanich why` says what is missing. Nothing that runs is stopped for it.

## When memory runs out in a program

The container is ended by the kernel, and started again: after 1 second, then 2, 4, up to a minute. `kermanich why` says `OutOfMemory`. Raise `memory`, or find out why the program grows.

## Disks

| | Limit |
|---|---|
| [Volumes](storage.md) | A machine promises only what its pool has |
| `scratch`, and what a program writes beside it | Its size, and 1 GiB more. Then its writes fail, and nobody else notices |
| Images | Unused ones go when the disk is 80 % full |
| Logs | 64 MiB for each container, then the oldest go |

## For a whole team

`kermanich limit set /shop --memory 16Gi` limits a namespace and all below it: [Limits and zones](../operate/limits.md).
