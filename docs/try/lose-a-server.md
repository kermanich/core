# Survive the loss of a server

Two more servers join the first. Then you pull the plug of one, and the service still answers. That takes about 20 minutes.

<!-- given a1 a2 a3 stop start -->

## What you need

- **The server from [First service on one server](first-service.md)**, with the service `hello` on it. This page calls it `m1`.
- **Two more servers like it**, with a fresh Debian 13 and other host names: `m2` and `m3`. `<a1>`, `<a2>` and `<a3>` stand for the addresses of the three.
- **A network between them** that lets these through: 14600/udp, and 8201, 14610 and 14611/tcp. And a way to the internet, for Debian packages and images.
- **The programs of kermanich** in the folder `/root/kermanich` on each server.

## 1. Give the first server an address

Until now nobody else had to reach `m1`. Say under which address the others do:

```sh m1
kermanich setup --address <a1>
```

```out
Looking at this machine
…
Ready
```

## 2. Add the second server

One command, one code. On `m1`:

```sh m1
kermanich member add m2
```

```out
Run this on m2 within 15 minutes. …
  sudo kermanich setup --join <token2>
…
```

It waits now. On `m2` run the same command, and say where the programs are:

```sh m2 meanwhile
/root/kermanich/kermanich setup --from /root/kermanich \
  --join <token2>
```

```out
…
The code of this machine: <code2>
…
Ready
```

**Type this code on `m1`**, where the first command waits.

<!-- test m1
kermanich member accept m2 <code2>
-->

The code proves that nobody stands between the two servers. Only `m2` can then open what `m1` sends: the keys of the installation. Nobody who has the token alone gets them.

The setup on `m2` goes on by itself and ends with `Ready`.

## 3. Add the third server

The same with `m3`:

```sh m1
kermanich member add m3
```

```out
Run this on m3 within 15 minutes. …
  sudo kermanich setup --join <token3>
…
```

It waits now. On `m3` run the same command, and say where the programs are:

```sh m3 meanwhile
/root/kermanich/kermanich setup --from /root/kermanich \
  --join <token3>
```

```out
…
The code of this machine: <code3>
…
Ready
```

**Type this code on `m1`**, where the first command waits.

<!-- test m1
kermanich member accept m3 <code3>
-->

When the third has caught up, all three vote:

```sh m1 until=5m
kermanich member list
```

```out
NAME  ROLE  STATE  ADDRESS  RELEASE
m1  leads  up to date  …
m2  votes  up to date  …
m3  votes  up to date  …
```

From now on each of the three can fail, and the other two go on.

## 4. Call it on every server

```sh m1
kermanich get Service/hello
```

```out
Service/hello in /hello: ready
…
```

Every server takes requests, whether a copy runs there or not:

```sh m1 until=1m
curl -sS --fail --resolve hello.example.com:80:<a3> \
  http://hello.example.com/
```

```out
Good evening from …
…
```

The copies move to the new servers one by one, and only while everything is calm. That takes a few minutes. Go on when all three servers have one:

```sh m1 until=15m
for i in $(seq 20); do
  curl -sS --fail --max-time 5 --resolve hello.example.com:80:<a2> http://hello.example.com/
done | grep ' from ' | sort | uniq -c
```

```out
… Good evening from m1
… Good evening from m2
… Good evening from m3
```

## 5. Take one server away

Switch `m3` off, the hard way. Pull its plug, or stop the virtual machine.

<!-- test host
<stop>-m3
-->

```sh m1 until=2m
kermanich node list
```

```out
NAME  STATE  …
m1  ready  …
m2  ready  …
m3  lost  …
…
```

After 30 seconds without a sign, `m3` counts as lost. Its copy starts again on one of the others, and the service answers all the time:

```sh m1 until=1m
for i in $(seq 20); do
  curl -sS --fail --max-time 5 --resolve hello.example.com:80:<a2> http://hello.example.com/
done | grep ' from ' | sort | uniq -c
```

```out
… Good evening from m1
… Good evening from m2
```

Switch `m3` on again. It comes back by itself, and you have nothing to do.

<!-- test host
<start>-m3
-->

```sh m1 until=5m
kermanich node list
```

```out
NAME  STATE  …
m1  ready  …
m2  ready  …
m3  ready  …
```

## What next

- What to do when a server does not come back: [A machine is dead](../operate/dead-machine.md).
