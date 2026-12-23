# Jobs and schedules

A `Service` runs for ever. A `Job` runs to its end: a report every night, new tables before a release, something that you start by hand.

## 1. One by hand, one by the clock

```yaml m1:/root/reports/targets/home/target.yaml
target: 01kd1zq8m4s6v0x2y4z6a8b0d8
installation: home
namespace: /reports
```

```yaml m1:/root/reports/targets/home/jobs.yaml
kind: Job
name: report
spec:
  parameters: {day: today}
  deadline: 5m
  pod:
    containers:
      main:
        image: docker.io/library/busybox@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
        command: [sh, -c, 'echo "report for $day"']
        user: 1000
        resources: {cpu: 10m, memory: 16Mi}
---
kind: Job
name: tick
spec:
  schedule: {cron: "* * * * *", timeZone: Europe/Berlin}
  deadline: 1m
  pod:
    containers:
      main:
        image: docker.io/library/busybox@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
        command: [date]
        user: 1000
        resources: {cpu: 10m, memory: 16Mi}
```

```sh m1
cd /root/reports
kermanich apply targets/home
kermanich run Job/report --set day=2027-01-31
```

```sh m1 until=2m
kermanich logs Job/report
```

```out
…
report for 2027-01-31
…
```

The other one starts by itself at the next full minute:

```sh m1 until=3m
kermanich logs Job/tick
```

```out
…
…:…:…
…
```

## When a machine is lost in the middle

Nobody can always say whether the job had ended. You decide what is worse, twice or not at all:

| `guarantee` | What happens | Fits |
|---|---|---|
| `atLeastOnce` (default) | It starts again elsewhere. The old one may still run for a while | Jobs that may run twice: a report, a cache |
| `neverTwiceAtOnce` | It starts again only when the old one has ended for certain | New tables, a clean-up |
| `atMostOnce` | It never starts again | Sending mail, taking money |

## Rules

- **A run that fails starts again**, three times in all: `attempts`. `noRetryOn` names exit codes with which that makes no sense.
- **`deadline` ends the whole run**, waiting and repeating included. One hour if you say nothing.
- **A run that is still active when the next one is due:** the next is left out. `overlap` can change that.
- **Once per release:** `runOnce` with a new word in each, or `rollout.before` of a Service. That one runs the job before the first new copy starts.

All fields: [Job](../reference/kinds/Job.md).
