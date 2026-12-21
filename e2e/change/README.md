# No request lost while something changes

Three VMs (Debian 13, 4 CPUs, 3 GiB), each with the store, an OpenBao and a node. On them runs `shop` with three copies, and `caller`, a program that calls it without a break.

```sh
./build.sh <folder>                      # kerm-e2e and kerm-flow, next to the Linux programs of kermanich
KERM_OUT=<folder> ./run.py up prepare one grow rollouts 10 cut failing once traces full down
```

| Phase | What has to hold |
|---|---|
| `rollouts 10` | ten new versions, one after the other; **no** request fails |
| `cut` | one machine loses its power: how many requests fail, and for how long |
| `failing` | one copy of three goes bad in two ways: it soon gets hardly any requests, and gets them again when it is well. With all copies broken, second attempts do not multiply what arrives |
| `once` | nothing that has an effect ran twice, whatever happened before |
| `traces` | `traceparent` arrives without tracing; spans go out only with a `Telemetry`, at the wanted share |
| `full` | no machine has room for a second copy: without permission the rollout says what is missing, with `maxDown: 1` it gets in |
| `programs` | puts other programs of kermanich from `KERM_OUT` on all machines, and raises the format of the store as `kermanich upgrade finish` would |

**The load** (`kerm-flow load`) goes through the edge of every machine and from program to program, about 600 requests a second altogether: HTTP/1.1 over new and over kept connections, `POST`, gRPC, plain TCP with a new connection each time, and lines over one kept TCP connection. It waits 5 s for an answer and **never tries again by itself**. Each failure is printed with its time and reason.

`POST` requests carry a number that the copy writes down, so a request that ran twice is found.

**What a program has to do**, and `kerm-flow serve` does: after `SIGTERM` take no new connections, finish what is under way, and tell callers on kept connections that it was the last answer (HTTP/1.1 `Connection: close`, HTTP/2 `GOAWAY`). With a protocol of its own over plain TCP it closes right after an answer.
