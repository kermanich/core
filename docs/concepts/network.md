# Network and addresses

How programs find each other, who may talk to whom, and how a request from outside gets in.

## Three kinds of addresses

| Address | Range | Who has it |
|---|---|---|
| Of a copy | 100.64.0.0/11 | One copy, as long as it lives. Do not write it down |
| Of a service | 100.112.0.0/14 | A [Service](../reference/kinds/Service.md), as long as it exists |
| Of a copy with a number | 100.104.0.0/13 | A copy of a [StatefulService](../reference/kinds/StatefulService.md). It keeps it, also on another machine |

All of them work only inside, on all machines. Your own network must not use 100.64.0.0/10. [Ports and addresses](../reference/ports.md)

## Names

Use names. Each service with a port has one, from the inside to the outside:

```text
 web.live.shop.home.internal
  |    |    |    |
  |    |    |    installation "home"
  |    \    /
  |     namespace /shop/live, the innermost part first
  Service/web
```

In the same namespace `web` is enough. Mostly you need no name at all: with [`uses`](../reference/kinds/Uses.md) the program gets host and port as variables.

Each machine answers these names itself, also when the core is away. Other names go to the resolver of the machine.

## From program to program

```text
 machine m1                                    machine m2
 copy of shop --> rules --> proxy --> tunnel ==> rules --> copy of orders
                    |       only for   encrypted    |
                    |       http, grpc              |
                    may it?                         may it?
```

- **`tcp` and `udp`:** each new connection goes to one of the copies that are ready.
- **`http` and `grpc`:** each request does, through the proxy of the machine. So requests spread evenly, also when the caller keeps its connection open.
- **Between machines everything is encrypted**, with WireGuard. Inside of one machine it is not, and does not leave it.
- A copy that is not `ready` gets nothing. One that ends is taken out first, and ends then.
- If no copy is ready, the caller hears that at once and does not wait for a time to run out.
- **If a copy breaks in the middle of a request**, the proxy asks another copy, but only when that is safe: for `GET`, `HEAD` and `OPTIONS`, and for any request that had not been sent yet. A `POST` or a gRPC call that was already under way fails, because nobody knows whether the program did the work. Give such calls a key that the program remembers, and send them again.

## Who may talk to whom

**A new installation is closed.** A connection needs a reason in your files:

- **`uses`** in the program that calls. It opens exactly that way, and nothing back.
- **`backup.to`** of a database: its own programs may reach that port of that backup server, and nothing else outside.
- **A [NetworkPolicy](../reference/kinds/NetworkPolicy.md)** for everything else, such as a way to the outside. Each line has a `why`.

```yaml
kind: NetworkPolicy
name: outside
spec:
  allow:
    - {from: Service/shop, to: {addresses: [198.51.100.0/24]}, port: 443, why: payments}
```

Both machines look, that of the caller and that of the one that is called. `kermanich why Service/shop --to Service/orders` says whether the way is open, and by which line of your files.

## From outside

```text
 browser --> Entry: address, 80 and 443 --> proxy --> Route: name, path --> copy
```

- An **[Entry](../reference/kinds/Entry.md)** says where requests arrive. Without one, each machine listens on its own address. An address can [move between machines](../operate/addresses.md), or your routers can spread the callers.
- A **[Route](../reference/kinds/Route.md)** says which name and path leads to which service.
- The proxy ends TLS. [Where the certificate comes from](../operate/certificates.md)

### Several teams behind one entry

**Several Routes may name the same host.** In one namespace that needs nothing. An exact path wins over a longer prefix, and that over a shorter one, whoever wrote it. The same path twice is refused.

**A host belongs to the namespace that had it first.** So no other team can take `/login` of your shop. If another one shall serve a part of it, you say so:

```yaml
kind: Route
name: web
spec:
  hosts: [shop.example.com]
  share: [/pay]
  to: Service/web
```

Now a `Route` in `/pay` may serve paths of `shop.example.com`.

**Who may use the entry at all** stands in `allow` of the `Entry`: `allow: [/shop, /pay]` lets in these namespaces with everything below them. Without the list all may, and an empty list means nobody.

A `Route` that cannot be served costs only itself. All others go on, and `kermanich why` says what is wrong with this one.

## To the outside

A program that is allowed to leaves with the address of its machine. Nobody outside can answer to a copy directly.
