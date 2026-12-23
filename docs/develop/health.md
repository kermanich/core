# Checks and limits

What a program tells about itself, and how much of a machine it may take.

## Is it well?

A program can run and still not answer. So you say how to ask it. There are three questions, and each has another consequence:

| Check | A bad answer means | Ask |
|---|---|---|
| `ready` | It gets no requests until it is good again. Nothing is stopped | Can I answer now? |
| `stuck` | The container is started again | Will I never come out of this by myself? |
| `started` | Until it is good, the other two wait | Am I done with loading? Only for slow starts |

> **Do not ask the database in `stuck`.** When the database is away, all copies would be started again and again, and that helps nobody. `ready` is the right place, or no check at all.

## Try it

```yaml m1:/root/pulse/targets/home/target.yaml
target: 01kd1zq8m4s6v0x2y4z6a8b0e2
installation: home
namespace: /pulse
```

```yaml m1:/root/pulse/targets/home/pulse.yaml
kind: Service
name: pulse
spec:
  ports:
    - {port: 80, to: http, protocol: http}
  pod:
    containers:
      main:
        image: docker.io/library/busybox@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
        command: [sh, -c, "mkdir /tmp/www; echo fine > /tmp/www/ready; exec httpd -f -p 8080 -h /tmp/www"]
        user: 1000
        ports: {http: 8080}
        resources: {cpu: 20m, memory: 32Mi, processes: 50}
        checks:
          ready: {http: /ready, every: 1s, failures: 2}
  rollout: {firstCopyFor: 5s, watch: 30s}
```

```sh m1
cd /root/pulse
kermanich apply targets/home
```

```sh m1 until=3m
kermanich get Service/pulse
```

```out
Service/pulse in /pulse: ready
…
```

Take away the file that it answers with:

```sh m1
kermanich exec Service/pulse -- rm /tmp/www/ready
```

```sh m1 until=1m
kermanich why Service/pulse
```

```out
…
…answered 404…
…
```

It gets no more requests, and nothing has started it again. Put the file back, and it is ready within a second or two:

```sh m1
kermanich exec Service/pulse -- sh -c 'echo fine > /tmp/www/ready'
```

```sh m1 until=1m
kermanich get Service/pulse
```

```out
Service/pulse in /pulse: ready
…
```

## How much it may take

| Field in `resources` | Is it kept free for it? | Can it take more? |
|---|---|---|
| `memory` | yes | No. Beyond it the container is ended and started again, and `why` says `OutOfMemory` |
| `cpu` | yes | Yes, when the machine has it to spare |
| `cpuMax` | | No, never more than this. Say nothing if you are not sure |
| `processes` | | No. The next one cannot start |

- **Memory:** begin with twice of what the program needs in a quiet hour, and look after a day with load.
- **CPU:** the number decides how many copies fit on a machine. If it is too high, machines stand idle. If it is too low, copies slow each other down.
- **Files** that a program writes outside of a Volume have a limit too: `scratch` in the [Pod](../reference/kinds/Pod.md).

A copy that finds no room anywhere waits, and `why` says which machine lacks what: [Room on a machine](../concepts/room.md). How much a whole namespace may take: [Limits and zones](../operate/limits.md).
