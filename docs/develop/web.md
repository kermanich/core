# A web service with a name

Two programs behind one name: `shop.example.com` shows the shop, and everything below `/api/` goes to another program. Callers with plain HTTP are sent to HTTPS.

## 1. Two programs and the way in

```yaml m1:/root/shop/targets/home/target.yaml
target: 01kd1zq8m4s6v0x2y4z6a8b0c8
installation: home
namespace: /shop
```

```yaml m1:/root/shop/targets/home/shop.yaml
kind: Service
name: shop
spec:
  copies: 2
  ports:
    - {port: 80, to: http, protocol: http}
  pod:
    containers:
      main:
        image: docker.io/library/busybox@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
        command: [sh, -c]
        args: ['mkdir -p /tmp/www; echo the shop > /tmp/www/index.html; exec httpd -f -p 8080 -h /tmp/www']
        user: 1000
        ports: {http: 8080}
        resources: {cpu: 20m, memory: 16Mi}
        checks:
          ready: {http: /, every: 1s}
  rollout: {firstCopyFor: 5s, watch: 30s}
---
kind: Service
name: api
spec:
  copies: 2
  ports:
    - {port: 80, to: http, protocol: http}
  pod:
    containers:
      main:
        image: docker.io/library/busybox@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
        command: [sh, -c]
        args: ['mkdir -p /tmp/www/api/orders; echo no orders > /tmp/www/api/orders/index.html; exec httpd -f -p 8080 -h /tmp/www']
        user: 1000
        ports: {http: 8080}
        resources: {cpu: 20m, memory: 16Mi}
        checks:
          ready: {http: /api/orders/, every: 1s}
  rollout: {firstCopyFor: 5s, watch: 30s}
---
kind: Route
name: shop
spec:
  hosts: [shop.example.com]
  rules:
    - {match: {path: /api/}, to: Service/api}
    - {to: Service/shop}
```

- A path that ends in `/` means everything below it. Without the `/` at its end it means exactly this one. The longest that fits wins, in whatever order you write them.
- The program gets the path as the caller wrote it, with `/api/` in front.
- A copy that is not `ready` gets no requests. If no copy is ready, the caller hears that at once.

```sh m1
cd /root/shop
kermanich apply targets/home
```

## 2. Call it

Your DNS does not know the name yet, so `curl` is told where it leads. `--cacert` is needed, because on your own servers each machine signs its certificate itself: [Names and certificates](../operate/certificates.md).

```sh m1 until=3m
call() { curl -sS --fail --cacert /var/lib/kermanich-node/edge-ca.pem --resolve shop.example.com:443:127.0.0.1 "$1"; }
call https://shop.example.com/
call https://shop.example.com/api/orders/
```

```out
the shop
no orders
```

Plain HTTP is sent on to HTTPS:

```sh m1
curl -sS -o /dev/null -w '%{http_code} %{redirect_url}\n' \
  --resolve shop.example.com:80:127.0.0.1 http://shop.example.com/
```

```out
301 https://shop.example.com/
```

`http: serve` in the `Route` answers there too, for a proxy of yours in front. `http: off` answers nothing.

## 3. Let others in

1. **The name.** In your DNS it points to the [addresses for your users](../operate/addresses.md).
2. **The certificate.** On your own servers browsers do not trust it yet (planned). Until then, [put a proxy with your certificate in front](../operate/certificates.md#the-certificate). In AWS the load balancer has a real one: [The way in for your users](../aws/public.md).

## When it does not answer

```sh skip="here nothing is wrong"
kermanich why Route/shop
```

| The caller sees | Mostly |
|---|---|
| 404 | No `Route` has this name and path. Compare it letter by letter |
| 503 | No copy is ready: `kermanich why Service/shop` |
| 504 | The program needed longer than `timeout` in the rule, 60 seconds if you say nothing |

Several teams with paths of one name: [Network](../concepts/network.md#several-teams-behind-one-entry). Every field: [Route](../reference/kinds/Route.md).
