# Alert

Tells people when a Service does not do what it should. Who hears of it stands in the `Telemetry` of the installation.

## Example

```yaml
kind: Alert
name: shop-errors
spec:
  about: Service/shop
  check: {errorRate: {max: 1%}}
  for: 5m
  next: "Look at the last rollout: kermanich history Service/shop"
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `about` | `Service/name` | **required** | in place | A Service next to it with an http or grpc port. |
| `check` | fields below | **required** | in place | Exactly one of these. The built-in proxy counts it, so the program needs nothing for it. |
| `check.errorRate` | {max: …} |  | in place | Share of the requests that may fail. |
| `check.errorRate.max` | text | **required** | in place | A share such as 1% or 0.1%. |
| `check.time` | {max: …} |  | in place | How long an answer may take. |
| `check.time.max` | time, such as `30s` | **required** | in place | Within which 95 of 100 requests are answered. |
| `window` | time, such as `30s` | `5m` | in place | The time over which is counted, from 1m to 15m. |
| `for` | time, such as `30s` | `5m` | in place | So long it has to be bad before anybody is told. |
| `minRequests` | number, 1 to 1000000 | `20` | in place | Fewer requests within the window say nothing about a share, and are no reason for an alert. |
| `urgent` | true or false | `true` | in place | Also sent in the quiet time. |
| `next` | text |  | in place | What to do, or where that is written. It stands in the message. |

On the command line: `kermanich explain Alert`. Version of this kind: 1.0.0.
