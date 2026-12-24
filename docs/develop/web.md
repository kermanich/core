# A web service with a name

Two programs behind one name: `shop.example.com` shows the shop, and everything below `/api/` goes to another program. Callers with plain HTTP are sent to HTTPS.

## 1. Two programs and the way in

`kermanich init` makes the folder and names a small program that comes with kermanich. It answers each request with what it was asked.

```sh m1
kermanich init /root/shop --starter service --installation home --name shop
cd /root/shop
grep image: targets/home/shop.yaml
```

```out
…
        image: <image>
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
        image: <image>
        env: {TEXT: the page, NAME: shop}
        user: 10001
        ports: {http: 8080}
        resources: {cpu: 20m, memory: 32Mi}
        checks:
          ready: {http: /health, every: 1s}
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
        image: <image>
        env: {TEXT: the orders, NAME: api}
        user: 10001
        ports: {http: 8080}
        resources: {cpu: 20m, memory: 32Mi}
        checks:
          ready: {http: /health, every: 1s}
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
kermanich apply targets/home
```

## 2. Call it

Your DNS does not know the name yet, so `curl` is told where it leads. `--cacert` is needed, because no public authority has signed this page. The installation did it itself, and `kermanich authority root` prints what a caller needs to check that. It is there some seconds after the first page: [Names and certificates](../operate/certificates.md).

```sh m1 until=3m
kermanich authority root > root.pem
```

```sh m1 until=3m
call() { curl -sS --fail --cacert root.pem --resolve shop.example.com:443:127.0.0.1 "$1"; }
call https://shop.example.com/
call https://shop.example.com/api/orders/
```

```out
the page from shop
…
GET / HTTP/1.1
…
the orders from api
…
GET /api/orders/ HTTP/1.1
…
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
2. **The certificate.** On your own servers you say in the `Domain` where it comes from: [A certificate for everybody](../operate/certificates.md#a-certificate-for-everybody). Without that, browsers do not trust the one that is there. In AWS the load balancer has a real one: [The way in for your users](../aws/public.md).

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
