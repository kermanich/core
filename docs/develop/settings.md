# Settings and passwords

Settings stand in your files, passwords never do. Both reach the program in the same way: as variables or as files.

## 1. Files

```yaml m1:/root/greet/targets/home/target.yaml
target: 01kd1zq8m4s6v0x2y4z6a8b0d4
installation: home
namespace: /greet
```

```yaml m1:/root/greet/targets/home/greet.yaml
kind: Config
name: words
spec:
  values: {GREETING: Hello}
  files:
    colours.yaml:
      data: {sky: blue, grass: green}
---
kind: Secret
name: made-here
spec:
  source: {generate: {keys: {key: {password: 32}}}}
  access:
    - {to: Service/greet}
---
kind: Secret
name: given
spec:
  source: {import: {keys: [token]}}
  access:
    - {to: Service/greet}
---
kind: Service
name: greet
spec:
  pod:
    containers:
      main:
        image: docker.io/library/busybox@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
        command: [sh, -c, "exec sleep 1000000"]
        user: 1000
        resources: {cpu: 10m, memory: 16Mi}
  uses:
    - {ref: Config/words, as: WORDS, only: [GREETING]}
    - {ref: Config/words, at: /etc/greet, only: [colours.yaml]}
    - {ref: Secret/made-here, as: MADE}
    - {ref: Secret/given, at: /run/given}
  rollout: {firstCopyFor: 5s, watch: 30s}
```

| In `uses` | The program finds |
|---|---|
| `as: MADE` | the variable `MADE_KEY` |
| `at: /run/given` | the file `/run/given/token`, in memory and not on a disk |
| `only: [GREETING]` | only this one, and not all that the object has |

`access` of a Secret names who may have it. Whoever does not stand there gets nothing, and the plan says so.

## 2. Apply

```sh m1
cd /root/greet
kermanich apply targets/home
```

The program does not start yet, because one value is missing:

```sh m1 until=1m
kermanich why Service/greet
```

```out
…
…kermanich secret set Secret/given…
```

## 3. A password that you have

It is read from the input, so it stands in no file and in no list of commands. Without a pipe you are asked for it.

```sh m1
head -c 24 /dev/urandom | base64 | kermanich secret set Secret/given --key token
```

```sh m1 until=3m
kermanich exec Service/greet -- sh -c 'echo ${#MADE_KEY}; wc -c < /run/given/token; cat /etc/greet/colours.yaml'
```

```out
32
…
sky: blue
…
```

There is no command that shows a value. Who sees it all the same: [Secrets](../concepts/secrets.md#who-sees-it).

## 4. Change one

Change a setting in the file and apply, or give the password again with `secret set`. Either makes a new version of the program: one new copy starts, has to be well, and then the others follow. A program never has to notice that a file has changed under it.

> **Never write a password into `env` or a `Config`.** Git keeps it for ever. What looks like a key is refused.
