# Change a program, and go back

You change the file, and the new version replaces the old one copy by copy. If it is bad, kermanich goes back by itself. Here you see both, and how to have more copies.

## 1. A program with a version

```yaml m1:/root/door/targets/home/target.yaml
target: 01kd1zq8m4s6v0x2y4z6a8b0e0
installation: home
namespace: /door
```

```yaml m1:/root/door/targets/home/door.yaml
kind: Service
name: door
spec:
  copies: 3
  ports:
    - {port: 80, to: http, protocol: http}
  pod:
    containers:
      main:
        image: docker.io/library/busybox@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
        command: [sh, -c]
        args: ['mkdir /tmp/www; echo "version $VERSION" > /tmp/www/index.html; test "$VERSION" != bad && exec httpd -f -p 8080 -h /tmp/www']
        env: {VERSION: one}
        user: 1000
        ports: {http: 8080}
        resources: {cpu: 20m, memory: 16Mi}
        checks:
          ready: {http: /, every: 1s}
  rollout: {firstCopyFor: 5s, deadline: 1m, watch: 30s}
---
kind: Route
name: door
spec:
  hosts: [door.example.com]
  to: Service/door
  http: serve
```

```sh m1
cd /root/door
kermanich apply targets/home
```

```sh m1 until=3m
curl -sS --fail --resolve door.example.com:80:127.0.0.1 http://door.example.com/
```

```out
version one
```

## 2. A version that does not work

```sh m1
sed -i 's/VERSION: one/VERSION: bad/' targets/home/door.yaml
kermanich apply targets/home
```

One new copy starts beside the three old ones and ends at once. After `deadline` without progress the version is given up:

```sh m1 until=5m
kermanich why Service/door | grep rejected
```

```out
…rejected…
```

Nobody has noticed, because the old copies were never stopped:

```sh m1
curl -sS --fail --resolve door.example.com:80:127.0.0.1 http://door.example.com/
```

```out
version one
```

A rejected version is not tried again, until you change the file or say `kermanich rollout retry Service/door`.

## 3. A good one

```sh m1
sed -i 's/VERSION: bad/VERSION: two/' targets/home/door.yaml
kermanich apply targets/home
```

```sh m1 until=3m
curl -sS --fail --resolve door.example.com:80:127.0.0.1 http://door.example.com/
```

```out
version two
```

If you see a fault that no check sees, go back at once with `kermanich rollout back Service/door`. Then change the file too: it still says the new version.

## 4. More copies

Change `copies` and apply. That starts no new version: the old copies stay, and new ones come beside them.

```sh m1
sed -i 's/copies: 3/copies: 5/' targets/home/door.yaml
kermanich apply targets/home
```

```sh m1 until=2m
kermanich get Service/door -o yaml | grep 'ready: 5'
```

```out
…ready: 5
```

Or let the number follow the load. `scale` then stands in place of `copies`:

```yaml part
  scale: {min: 2, max: 10, on: [{cpu: 60%}]}
```

## What you can set

| You want | Write in `rollout` |
|---|---|
| The first new copy is watched for longer | `firstCopyFor` |
| Only a part of the requests at first | `steps: [5%, 25%]`, and `hold` for each |
| Another limit for failed or slow requests | `checks` |
| New tables first | `before: [{run: Job/tables}]` |
| Stop at a fault, and I decide | `onFailure: pause` |

How it decides: [Rollouts](../concepts/rollouts.md). All fields: [Service](../reference/kinds/Service.md).
