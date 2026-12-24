# Names and certificates

How a name leads to your service, and how it gets a certificate that browsers trust.

## The name

In your DNS, let the name of the service point to the [addresses for your users](addresses.md). On your own servers kermanich does not write such records into your DNS (planned).

Then a [Route](../reference/kinds/Route.md) says which service answers:

```yaml
kind: Route
name: shop
spec:
  hosts: [shop.example.com]
  to: Service/shop
```

## A certificate for everybody

A service such as Let's Encrypt signs it. It asks your machines on port 80 whether the name leads to them, so that is what it needs:

- The name leads to your machines in the DNS that everybody uses. If it has an IPv6 address too, that one as well.
- **Port 80 is open to the world.** If that cannot be, take the [way through your DNS](#wildcards-and-names-that-nobody-reaches-from-outside).
- The machines with the core reach the service with HTTPS.

Read the terms of the service first. `agreeToTerms: true` says that you accept them. kermanich never does that for you.

```yaml
kind: Authority
name: letsencrypt
spec:
  acme:
    directory: https://acme-v02.api.letsencrypt.org/directory
    rehearse: https://acme-staging-v02.api.letsencrypt.org/directory
    agreeToTerms: true
---
kind: Domain
name: shop
spec:
  dnsName: shop.example.com
  visibility: public
  to: Entry/public
  certificate:
    from: acme
    authority: Authority/letsencrypt
```

`kermanich why Domain/shop` says how far it is. The `Route` takes the certificate by itself, and only machines that take callers for the name get its key.

- **`rehearse` is the test service.** A new name is tried there first, because the real one refuses a name for some time after a few mistakes.
- **Any service that speaks ACME will do,** also one of your company. If its own web page has a certificate of the company, put the root as the file `root.pem` into a `Config` and name it in `trust`.
- **Renewal goes by itself,** when about a third of the life is left. If that fails, the old certificate stays in use, and you get an [alert](../alerts/certificate.md) weeks before the end.
- **Few requests:** at most 3 certificates for a name in 7 days, and 10 orders in an hour at one service. With 100 new names the last one waits for about 10 hours.
- **Every namespace can order one for any name that leads to your installation,** until somebody has a role or there is a first share. From then on each namespace but `/` needs a share for all its names, also for those that it has already: `kermanich share zone example.com /shop`. [Before the first role](people.md#before-the-first-role)
- One name for each `Domain`. A wildcard such as `*.example.com` needs the way through your DNS.

> Tested against a simulated service in our own tests. No real one was asked yet.

## Wildcards, and names that nobody reaches from outside

Here the service looks for a record in your DNS, and nobody has to reach your machines. kermanich writes this record and takes it away again. That works with a name server of yours that takes signed changes (RFC 2136), as BIND, Knot and PowerDNS do, and with Cloudflare. For names in AWS there is Route 53, through [the way in of AWS](../aws/public.md). Other DNS services: (planned).

### With a name server of yours

Make a key on the name server that may write this one record and nothing else. For BIND:

```sh skip="runs on your name server"
tsig-keygen -a hmac-sha256 kermanich-proof
```

Put what it prints into the configuration of the server, and this into the part of the zone:

```text
update-policy { grant kermanich-proof name _acme-challenge.example.com. TXT; };
```

Then name the zone, and use it in the `Domain`:

```yaml
kind: Secret
name: dns-key
spec:
  source: {import: {keys: [key]}}
  access: [{to: Zone/example}]
---
kind: Zone
name: example
spec:
  dnsName: example.com
  rfc2136:
    server: 192.0.2.53:53
    key: kermanich-proof
    secret: Secret/dns-key
---
kind: Domain
name: all
spec:
  dnsName: "*.example.com"
  visibility: public
  to: Entry/public
  certificate:
    from: acme
    authority: Authority/letsencrypt
    zone: Zone/example
```

`kermanich secret set Secret/dns-key --key key` asks for the value, which is the text after `secret` in what `tsig-keygen` printed.

Only the program that keeps the secrets has the key. The core gives it the finished message and gets back the signature.

### With Cloudflare

Make an API token there with the right `Zone / DNS / Edit` for this one zone and nothing else. The ID of the zone stands on its page.

```yaml
kind: Secret
name: dns-token
spec:
  source: {import: {keys: [token]}}
  access: [{to: Zone/example}]
---
kind: Zone
name: example
spec:
  dnsName: example.com
  cloudflare:
    zone: 0123456789abcdef0123456789abcdef
    token: Secret/dns-token
```

`kermanich secret set Secret/dns-token --key token` asks for the value. The `Domain` is the same as above.

The core that leads has the token in memory for each call. Whoever steals it can change the whole zone, because Cloudflare has no right for single records. So here a zone for proofs only is worth it. The key of a whole account is refused.

### What holds for both

- **The machines with the core reach** all name servers of the zone on TCP port 53. The service is asked only when each of them has the record.
- **A wildcard is good for one more part:** `*.example.com` serves `a.example.com`, not `a.b.example.com` and not `example.com`. A name with a `Domain` of its own uses its own certificate.
- **A zone for proofs only** is the safest. Let `_acme-challenge.shop.example.com` be a `CNAME` to a name in such a zone, and name that zone in `zone`. kermanich follows the `CNAME`.
- Clocks: a name server of yours refuses a change if its clock and ours are more than 5 minutes apart.

> Tested against a simulated name server that checks the signatures, and a simulated Cloudflare. No real one was asked yet.

## A certificate that you already have

From a shop for certificates, or from the authority of your company. Two files: `tls.crt` with the certificate first and then the one that signed it, and `tls.key` with its key.

```yaml
kind: Secret
name: shop-tls
spec:
  source: {import: {keys: [tls.crt, tls.key]}}
  access: [{to: Domain/shop}]
---
kind: Domain
name: shop
spec:
  dnsName: shop.example.com
  visibility: public
  to: Entry/public
  certificate: {from: secret, secret: Secret/shop-tls}
```

```sh skip="needs a certificate of yours"
kermanich secret set Secret/shop-tls --file tls.crt=shop.crt --file tls.key=shop.key
```

Both are checked before a machine gets them: does the key belong to the certificate, is it for this name, is it still good? If not, `kermanich why Domain/shop` says what is wrong, and the one before stays in use.

- Nobody renews it for you. An [alert](../alerts/certificate.md) tells you 30 days before the end. Then set the new files in the same way.
- One Secret can serve several `Domain` objects, for example with a certificate for `*.example.com`. Each of them has to stand in `access`.

## A certificate for your own people

Without a `Domain` the installation signs the certificate itself. Browsers trust it after a person has installed one root, once for all names and machines:

```sh skip="the guide for a web service runs the second one"
kermanich authority
kermanich authority root > root.pem
```

`root.pem` is no secret. Compare the SHA-256 that `kermanich authority` shows before you install it.

- **After an upgrade from a version where each machine had its own root,** there is none before `kermanich upgrade finish`, and then it signs nothing until you say so: [Upgrade](upgrade.md#if-you-have-installed-the-root-of-a-machine).
- **Limit it, if you can.** Whoever takes over the core can sign any name with it. `kermanich authority new --only example.com` makes one that counts only for that name and those below it. Let people install it, then `kermanich authority use 2`. For names outside of it each machine signs again with a root of its own, which nobody has installed.
- **If it cannot be renewed,** you get an [alert](../alerts/certificate.md) weeks before the end. An hour before the end each machine signs its own, so that nobody gets a certificate that is over.
- **An old one** stays in the list and signs nothing. Taking it away for good: (planned).

## Something of yours in front

A proxy or load balancer of yours can have the certificate and call the machines. If it calls them with plain HTTP, set `http: serve` in the `Route`, or it gets a redirect to HTTPS. That way is then not encrypted, so it belongs into a network of its own.

## Names inside

Programs find each other without any of this: the name of a `Service` that stands in `uses` works at once. A [Domain](../reference/kinds/Domain.md) without a class gives a service one more name that only programs inside know.

## Between programs

What goes from one machine to another is encrypted, without a setting. If a program shall prove who it is, it can get a certificate of its own, which is renewed by itself: `identity` in the [Pod](../reference/kinds/Pod.md).
