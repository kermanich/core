# First service on one server

One server and one small web service on it. You describe it in a file, look at what would happen, apply it, call it and change it. That takes about 5 minutes.

## What you need

- **A server with a fresh Debian 13**, real or virtual, that you can throw away. Setup takes the whole machine. 2 CPUs, 2 GiB of memory and 20 GiB of disk are enough. This page calls it `m1`.
- **A way to the internet**, for Debian packages and images.
- **The programs of kermanich** in the folder `/root/kermanich` there. There is no download yet, so you [build them](https://github.com/kermanich/core#build-it-from-source) first, with one command. Later you will [get them](../operate/get.md) with one command.

## 1. Set it up

```sh m1
/root/kermanich/kermanich setup --from /root/kermanich --installation home
```

```out
…
Looking at this machine
…
Ready
…
```

`home` is the name of your installation. If something goes wrong, repair it and run the same command again. It goes on where it stopped.

> If other servers shall join later, write `--address` and the address of this one behind the command now.

> If you keep this server, take the file `/etc/kermanich/recovery/recovery.txt` away from it, onto paper or into a password manager. Without these keys no backup can ever be opened. To try things out you can skip that.

## 2. Describe a service

`kermanich init` writes files to begin with:

```sh m1
kermanich init /root/web --starter service --installation home --name hello --host hello.example.com
cd /root/web
cat targets/home/target.yaml targets/home/hello.yaml
```

```out
Written:
…
target: …
installation: home
namespace: /hello
…
        image: <image>
…
```

- **A folder below `targets/`** holds everything that shall run in one place.
- **`target.yaml`** says where that is. The ID behind `target` is new, and it never changes.
- **`hello.yaml`** is the service. Its image is a small program that comes with kermanich, so you do not have to build one.
- **`route.yaml`** brings requests from outside to it.

Make it three copies that say on which server they run, and let changes go faster than a real service should:

```yaml m1:/root/web/targets/home/hello.yaml
kind: Service
name: hello
spec:
  copies: 3
  ports:
    - {port: 80, to: http, protocol: http}
  pod:
    containers:
      main:
        image: <image>
        env: {TEXT: Hello, NAME: {self: node}}
        user: 10001
        ports: {http: 8080}
        resources: {cpu: 50m, memory: 64Mi}
        checks:
          ready: {http: /health, every: 1s}
  rollout: {firstCopyFor: 5s, watch: 1m}
```

Callers may come without TLS. That is enough to try it:

```yaml m1:/root/web/targets/home/route.yaml
kind: Route
name: hello
spec:
  hosts: [hello.example.com]
  to: Service/hello
  http: serve
```

- `copies: 3`: three copies of the same program share the requests.
- `image`: with its checksum. The same file always runs the same program.
- `ready`: a copy gets requests only while this answers.
- `rollout`: after a change, one new copy has to be well for 5 seconds before the others follow, and all of them are watched for one more minute. Without this line both take longer, which is better for a real service.
- `Route`: requests from outside for `hello.example.com` go to this service. `http: serve` answers without TLS, which is enough to try it.

Every field: [Service](../reference/kinds/Service.md), [Route](../reference/kinds/Route.md).

## 3. Look, then apply

```sh m1 code=2
kermanich plan targets/home
```

```out
+ Namespace/hello …
+ Route/hello  targets/home/route.yaml:1 …
…
+ Service/hello  targets/home/hello.yaml:1 …
3 changes. Nothing was changed…
```

The namespace `/hello` is new too, so there are three. Each line names the file and the line that ask for it. `plan` never changes anything. It ends with the code 2 if there is something to do.

```sh m1
kermanich apply targets/home
```

```out
…
3 changes. Applied…
```

```sh m1 until=3m
kermanich get Service/hello
```

```out
Service/hello in /hello: ready
…
```

If it does not become ready, ask why. The answer says what to do next:

```sh skip="here nothing is wrong"
kermanich why Service/hello
```

## 4. Call it

The name `hello.example.com` leads nowhere, so tell `curl` where to go:

```sh m1 until=1m
curl -sS --fail --resolve hello.example.com:80:127.0.0.1 \
  http://hello.example.com/
```

```out
Hello from m1
…
```

## 5. Change it

Change the word in the file, and look first:

```sh m1 code=2
sed -i 's/TEXT: Hello/TEXT: Good evening/' targets/home/hello.yaml
kermanich plan targets/home
```

```out
~ Service/hello
    ~ pod.containers.main.env.TEXT  Hello -> Good evening, restarts, targets/home/hello.yaml:11 …
1 change… Nothing was changed…
```

```sh m1
kermanich apply targets/home
```

```out
…
1 change… Applied…
```

One new copy starts and is watched. Then the others follow. The old ones answer until then, so no request is lost:

```sh m1 until=3m
curl -sS --fail --resolve hello.example.com:80:127.0.0.1 \
  http://hello.example.com/
```

```out
Good evening from m1
…
```

Who changed what, and when:

```sh m1
kermanich history Service/hello
```

```out
…
```

## What next

- With one server, everything ends when it ends. [Survive the loss of a server](lose-a-server.md) adds two more.
- To take everything away: [Take kermanich off a machine](../operate/uninstall.md).
