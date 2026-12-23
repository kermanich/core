# Numbers

What kermanich measures, and where you see it.

> **You cannot take the numbers out yet.** No program of ours answers for Prometheus, and none sends numbers over OTLP (planned). What you see here is for the console, for `scale`, for rollouts and for alerts.

## What is measured

| What | For | How often | Where you see it |
|---|---|---|---|
| CPU, memory, disk | each machine | 15 seconds | Console |
| CPU, memory, its limits, ends because of memory | each copy | 15 seconds | Console, `kermanich why` |
| Requests, failed requests, open requests, time of the answer | each version of a `Service` with `http` or `grpc` | 15 seconds | Console, rollouts, `scale`, [Alert](kinds/Alert.md) |
| Connections: opened, answered, refused | each version with `tcp` | 15 seconds | `kermanich why` |
| Room in the pool for volumes | each machine | seconds | `kermanich status`, alerts |
| Temperature, errors of memory, wear of disks | each real machine | minutes | `kermanich doctor`, alerts |

They are kept for an hour, in the memory of the member that leads. When another one leads, they begin anew. **Nothing is written down for later.** A number that is missing is shown as missing, never as 0.

## What counts as failed

- **`http`:** an answer from 500 on, a connection that breaks, or a time that runs out.
- **`grpc`:** a status that means a fault of the server.
- Answers from 400 to 499 are the fault of the caller, and are counted apart.

One request counts once, also if the proxy tried it twice.

## What you can do today

- **Alerts without anything else:** the [built-in ones](../alerts/index.md) tell you what is wrong with machines, disks and programs. An [Alert](kinds/Alert.md) of yours watches failed requests and the time of answers.
- **Numbers of your own programs:** they can answer for Prometheus as they always did. Run it as a [Service](kinds/Service.md) with a [Volume](kinds/Volume.md), and allow it the way with a [NetworkPolicy](kinds/NetworkPolicy.md).
- **Numbers of the machines:** an exporter as a service of the system, beside kermanich and not in a container, because containers cannot see the machine.
- **Traces** can be sent out: [Follow a request](../operate/tracing.md).
