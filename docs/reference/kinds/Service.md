# Service

Copies of a program that run all the time, with one stable address.

## Example

```yaml
kind: Service
name: shop
spec:
  copies: 3
  ports:
    - {port: 80, to: http, protocol: http}
  pod:
    containers:
      main:
        image: registry.example.com/shop@sha256:…
        ports: {http: 8080}
        resources: {cpu: 100m, memory: 128Mi}
        checks:
          ready: {http: /ready}
  uses:
    - {ref: Postgres/orders, as: DB}
    - {ref: Secret/session-key, as: SESSION}
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `copies` | number, 0 to 10000 | `1` | in place | How many copies run. The start value when there is a `scale`. |
| `ports` | list: fields below |  | in place | What callers use. Each one leads to a named port of a container. |
| `ports[].name` | text |  | in place | Default: the protocol. |
| `ports[].port` | number, 1 to 65535 | **required** | in place | The port that callers use. |
| `ports[].to` | text | **required** | new version | Name of a port of the main container. |
| `ports[].protocol` | `http`, `grpc`, `tcp`, `udp` | `tcp` | new version | With http and grpc each request goes to the copy with the least to do, failed ones are counted, and rollouts can look at them. With tcp and udp each connection goes to one copy. |
| `pod` | [Pod](Pod.md) | **required** | new version | The containers. See `explain Pod`. |
| `uses` | list: [Uses](Uses.md) |  | new version | What the program connects to. See `explain Uses`. |
| `maxDown` | number or share, such as `25%` | `0` | in place | Copies that may be down during a change. |
| `maxExtra` | number or share, such as `25%` | `25%` | in place | Extra copies during a change, at least one. |
| `oneVersionOnly` | true or false | `false` | in place | Stop all old copies before a new one starts. |
| `rollout` | fields below |  | in place | How a new version replaces the old one. |
| `rollout.firstCopyFor` | time, such as `30s` | `1m` | in place | How long the first new copy must stay healthy alone. |
| `rollout.deadline` | time, such as `30s` | `10m` | in place | The rollout stops after this time without progress. |
| `rollout.before` | list: {run: …} |  | in place | Jobs that must succeed once before the first new copy. |
| `rollout.before[].run` | `Job/name` | **required** | in place | Such as Job/migrate, of the same namespace. |
| `rollout.after` | list: {run: …} |  | in place | Jobs that run once when the version is stable. |
| `rollout.after[].run` | `Job/name` | **required** | in place | Such as Job/migrate, of the same namespace. |
| `rollout.steps` | list: number or share, such as `25%` |  | in place | Shares of the traffic before 100%, such as [5%, 25%]. Default: copies are replaced in batches. |
| `rollout.hold` | time, such as `30s` |  | in place | Shortest time of a step. Default: 5m. |
| `rollout.watch` | time, such as `30s` |  | in place | Time at 100% until the version is stable. Default: 30m. |
| `rollout.checks` | list: fields below |  | in place | Limits for a new version. Default: at most 1% failed requests of an http or grpc port. |
| `rollout.checks[].errorRate` | {max: …} |  | in place | Share of the requests that may fail. |
| `rollout.checks[].errorRate.max` | text | **required** | in place | A share such as 1% or 0.1%. |
| `rollout.checks[].time` | {max: …} |  | in place | How long an answer may take. |
| `rollout.checks[].time.max` | time, such as `30s` | **required** | in place | Within which 95 of 100 requests are answered. |
| `rollout.onFailure` | `goBack`, `pause` |  | in place | Default: goBack, and pause when it writes to a Volume. |
| `scale` | fields below |  | in place | The number of copies follows the load. Excludes `copies`. |
| `scale.min` | number, 1 to 10000 | **required** | in place | Never fewer copies, also when nobody calls. |
| `scale.max` | number, 1 to 10000 | **required** | in place | Never more copies, whatever the load. |
| `scale.on` | list: fields below |  | in place | What to look at. The highest result wins. Default: cpu 60%. |
| `scale.on[].cpu` | number or share, such as `25%` |  | in place | Share of the CPU that the copies reserved. |
| `scale.on[].inFlight` | number, 1 to 100000 |  | in place | Open requests per copy. |
| `scale.on[].fallback` | number, 1 to 10000 |  | in place | Copies when the number is missing for 3 minutes. |
| `spread` | `zone`, `machine` |  | in place | Where copies should lie apart, `zone` if nothing is said. With `zone` first in different zones and then on different machines. It gives way when there is no room. |
| `requires` | {survives: …} |  | in place | What is kept also when that costs copies. |
| `requires.survives` | `process`, `machine`, `zone` |  | in place | What may be lost while some copies go on, `process` if nothing is said. With the others `spread` does not give way: a copy that cannot lie apart is not started. |

## Planned

These names are kept for later. A file that uses one is refused: `near`.

On the command line: `kermanich explain Service`. Version of this kind: 1.0.0.
