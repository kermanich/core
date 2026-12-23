# Names and certificates

How a name leads to your service, and what is missing for a certificate that browsers trust.

## The name

In your DNS, let the name of the service point to the [addresses for your users](addresses.md). On your own servers kermanich does not write into your DNS (planned).

Then a [Route](../reference/kinds/Route.md) says which service answers:

```yaml
kind: Route
name: shop
spec:
  hosts: [shop.example.com]
  to: Service/shop
```

## The certificate

> **On your own servers there is no certificate that browsers trust yet (planned).** Each machine signs its own, with an authority of its own that nobody else knows. A browser warns.

Until then there are two ways:

**A proxy or load balancer of yours in front.** It has the certificate for your users and calls the machines. If it calls them with plain HTTP, set `http: serve` in the `Route`, or it gets a redirect to HTTPS. That way is then not encrypted, so it belongs into a network of its own.

**For your own people only**, let their computers trust the authorities of the machines: `/var/lib/kermanich-node/edge-ca.pem` on each one. Each machine has another one. That is fine for a test, and too much work for more.

## Names inside

Programs find each other without any of this: the name of a `Service` that stands in `uses` works at once. A [Domain](../reference/kinds/Domain.md) without a class gives a service one more name that only programs inside know.

## Between programs

What goes from one machine to another is encrypted, without a setting. If a program shall prove who it is, it can get a certificate of its own, which is renewed by itself: `identity` in the [Pod](../reference/kinds/Pod.md).
