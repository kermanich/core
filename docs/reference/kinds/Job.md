# Job

A program that runs to its end, by hand or by schedule.

## Example

```yaml
kind: Job
name: nightly-report
spec:
  schedule: {cron: "30 2 * * *", timeZone: Europe/Berlin}
  deadline: 30m
  guarantee: neverTwiceAtOnce
  pod:
    containers:
      main:
        image: registry.example.com/shop@sha256:…
        args: [report]
        resources: {cpu: 200m, memory: 256Mi}
  uses:
    - {ref: Postgres/orders, as: DB}
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `pod` | [Pod](Pod.md) | **required** | in place | The containers. See `explain Pod`. |
| `uses` | list: [Uses](Uses.md) |  | in place | What the program connects to. See `explain Uses`. |
| `schedule` | fields below |  | in place | When it starts by itself. Without it only by hand or by a workflow. |
| `schedule.cron` | text | **required** | in place | Minute, hour, day, month, weekday. |
| `schedule.timeZone` | text | `Etc/UTC` | in place | Such as Europe/Berlin. The hours of `cron` are those of this place, also in summer. |
| `schedule.startWithin` | time, such as `30s` |  | in place | How late a missed start may still happen. Default: no limit. |
| `overlap` | `skip`, `allow`, `replace` | `skip` | in place | What to do when a run is still active. |
| `runOnce` | text |  | in place | A key. One that was never used here starts one run. |
| `deadline` | time, such as `30s` | `1h` | in place | Limit for a whole run, with waiting and retries. |
| `guarantee` | `atLeastOnce`, `neverTwiceAtOnce`, `atMostOnce` | `atLeastOnce` | in place | What happens when a machine is lost in the middle of a run. atLeastOnce: it starts again elsewhere, and the old one may still run for a while. neverTwiceAtOnce: again only when the old one has ended for certain. atMostOnce: never again, for what must not happen twice. |
| `attempts` | number, 1 to 100 | `3` | in place | Always 1 with atMostOnce. |
| `noRetryOn` | list: number, 0 to 255 |  | in place | Exit codes that end the run at once. |
| `parameters` | by name: text |  | in place | Inputs with defaults that `run` may set. |
| `keepRuns` | number, 1 to 1000 | `50` | in place | Runs that are over and still shown. |

## Planned

These names are kept for later. A file that uses one is refused: `schedule.spread`, `interruptible`, `copies`, `atOnce`, `maxFailed`, `startTogether`.

On the command line: `kermanich explain Job`. Version of this kind: 1.0.0.
