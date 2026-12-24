# Change a program, and go back

You change the file, and the new version replaces the old one copy by copy. If it is bad, kermanich goes back by itself. Here you see both, and how to have more copies.

## 1. A program with a version

`kermanich init` makes the folder and names a small program that comes with kermanich. It answers each request.

```sh m1
kermanich init /root/door --starter service --installation home --name door
cd /root/door
grep image: targets/home/door.yaml
```

```out
…
        image: <image>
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
        image: <image>
        env: {TEXT: version one}
        user: 10001
        ports: {http: 8080}
        resources: {cpu: 20m, memory: 32Mi}
        checks:
          ready: {http: /health, every: 1s}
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
kermanich apply targets/home
```

```sh m1 until=3m
curl -sS --fail --resolve door.example.com:80:127.0.0.1 http://door.example.com/
```

```out
version one from …
…
```

## 2. A version that does not work

```sh m1
sed -i 's/TEXT: version one/TEXT: version two, EXIT: 1/' targets/home/door.yaml
kermanich apply targets/home
```

`EXIT` lets the small program end at once, like one with a fault. One new copy starts beside the three old ones and ends. After `deadline` without progress the version is given up:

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
version one from …
…
```

A rejected version is not tried again, until you change the file or say `kermanich rollout retry Service/door`.

## 3. A good one

```sh m1
sed -i 's/, EXIT: 1//' targets/home/door.yaml
kermanich apply targets/home
```

```sh m1 until=3m
curl -sS --fail --resolve door.example.com:80:127.0.0.1 http://door.example.com/
```

```out
version two from …
…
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
