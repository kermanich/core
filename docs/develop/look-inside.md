# Look inside a program

See what a program prints, run a command in it, and reach a port of it from your computer. None of this opens anything to the network.

This page needs a running installation, such as the one from [First service on one server](../try/first-service.md).

| You know from Kubernetes | Here |
|---|---|
| `kubectl logs -l app=shop --prefix` | `kermanich logs Service/shop` |
| `kubectl exec -it pod -- sh` | `kermanich exec -it Service/shop -- sh` |
| `kubectl port-forward` | `kermanich connect Service/shop` |
| `kubectl describe`, events | `kermanich why Service/shop` |

## A program to look at

It prints a line every second and answers requests. There are two copies of it.

```sh m1
kermanich id
```

```out
<clock>
```

```yaml m1:/root/clock/targets/home/target.yaml
target: <clock>
installation: home
namespace: /clock
```

```yaml m1:/root/clock/targets/home/clock.yaml
kind: Service
name: clock
spec:
  copies: 2
  ports:
    - {port: 80, to: http, protocol: http}
  pod:
    containers:
      main:
        image: docker.io/library/busybox@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
        command: [sh, -c]
        args:
          - |
            mkdir /tmp/www; echo "a clock" > /tmp/www/index.html
            httpd -p 8080 -h /tmp/www
            while true; do echo "tick $(date +%T)"; sleep 1; done
        user: 1000
        ports: {http: 8080}
        resources: {cpu: 50m, memory: 16Mi}
        checks:
          ready: {http: /, every: 1s}
  rollout: {firstCopyFor: 5s, watch: 1m}
```

```sh m1
kermanich apply /root/clock/targets/home
```

```out
…
…Applied…
```

```sh m1 until=3m
kermanich get Service/clock
```

```out
Service/clock in /clock: ready
…
```

## What it prints

```sh m1
kermanich logs Service/clock --tail 3
```

```out
…  tick …
…
…  tick …
```

You see all copies together, in the order of the time. Each line begins with the end of the ID of its copy. With a single copy that is left out.

| Option | What for |
|---|---|
| `--follow` | go on with new lines, also of copies that start later. Ctrl-C ends it |
| `--times` | with the time of each line |
| `--copy <id>` | one copy. The IDs are in `kermanich get Service/clock` |
| `--one` | the copy that has a problem, or the newest |

For a Job you see its newest run.

## Run a command in it

```sh m1
kermanich exec Service/clock -- cat /tmp/www/index.html
```

```out
a clock
```

For a shell, add a terminal:

```sh skip="needs somebody at the keyboard"
kermanich exec -it Service/clock -- sh
```

It runs in one copy, with the rights of the program. What you change there is gone when the copy ends. This needs the role `owner`, because whoever is in a program sees its secrets.

## Reach a port of it

```sh m1
kermanich connect Service/clock --local 18080 --for 1m &
sleep 2
curl -sS --fail --retry 10 --retry-connrefused http://127.0.0.1:18080/
kill $!
```

```out
…
a clock
…
```

Without the `&` it stays open until you press Ctrl-C, and you use a second window. It also works from your own computer if you have [a key](../operate/people.md) to the installation, and with a database: `kermanich connect Postgres/shop`.

- **Every new connection goes to a copy that works.** If one goes away, only its open connections end.
- **It ends by itself**, after 8 hours or what `--for` says, at most 12 hours.
- **Every user of your computer can use the port.** With `--socket <file>` only you can.
- **It needs the role `operator`.** The program still asks for its password, if it has one.

The history of the object says who was connected:

```sh m1
kermanich history Service/clock
```

```out
…
…connected from outside…
…
```

## If it does not run at all

A program that never started has printed nothing, and there is nowhere to run a command. Ask why:

```sh skip="here nothing is wrong"
kermanich why Service/clock
```

The answer names the cause and what to do next.

## Clean up

An empty folder never means "delete everything", because it may be a mistake. Say that this target has had its time.

```sh m1 code=3
echo 'retire: true' >> /root/clock/targets/home/target.yaml
kermanich apply /root/clock/targets/home
```

```out
…
…waits for: kermanich approve …
…
```

There is no data in it, but everything of a target at once looks like an accident, so it waits for a signature. [Approve a loss](../operate/approvals.md) shows how to make a key and how to sign. Until then the clock goes on.

Every option: [`logs`](../reference/commands.md#kermanich-logs), [`exec`](../reference/commands.md#kermanich-exec), [`connect`](../reference/commands.md#kermanich-connect).
