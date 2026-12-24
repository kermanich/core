# Certificates that browsers trust, on your own servers

State: **design. Nothing of it is built** except what [`spec7-aws.md`](spec7-aws.md), section 3, has for the class `aws`.

## 1. What is missing

- A public `Domain` needs `class: aws`. On own servers nothing asks an ACME service.
- Every machine signs with an authority of its own (`edge-ca.pem`). Whoever wants no warning in the browser has to install as many roots as there are machines, and one more for each new machine.
- A certificate that somebody already has cannot be used.

What stays: the core asks and holds chains and dates, the courier has the keys and no network, the machine gets a key in an envelope. An order is an address at the service, so a kill at any place costs one order at most.

## 2. What a person writes

Only one kind is new for the first production, `Authority`. A second one, `Zone`, is for DNS-01.

```yaml
kind: Authority
name: letsencrypt
spec:
  acme:
    directory: https://acme-v02.api.letsencrypt.org/directory
    rehearse: https://acme-staging-v02.api.letsencrypt.org/directory
    agreeToTerms: true          # you have read the terms of this service and accept them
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
    # zone: Zone/example        # through DNS (4). Without it: through port 80 (3)
```

- **A `Route` needs nothing new.** It gets the certificates of the `Domain` objects in its namespace that fit its hosts, as today. `Route.tls` stays refused, with a message that says to write a `Domain`. Two places for one thing would need a rule for which one counts.
- **`visibility: public` without a class:** the person makes the address record. The status says which address the name should lead to. Which one it leads to now is only said when port 80 gives a wrong answer. (planned: a `Zone` that writes the address too)
- **`authority: letsencrypt` and `letsencrypt-staging`** as text go on working for `class: aws`.
- **Refused in the plan:** `agreeToTerms` that is not `true`, an address without `https`, a wildcard without a `zone`, a name that another `Domain` has.

| Field of `Authority` | Default | Meaning |
|---|---|---|
| `acme.directory` | required | Any service that speaks ACME. `https` only |
| `acme.rehearse` | none | Its test service. Asked first, see 5 |
| `acme.agreeToTerms` | `false` | Has to be `true`. The status shows the address of the terms that the service names |
| `acme.trust` | the usual roots | `Config/…` with the root of a service inside the company |
| `acme.binding` | none | For services that want an account of theirs: `keyId`, and `key: Secret/…` (planned) |

**An address in a file means that the core calls it.** Until now the services were fixed in the program for that reason. Alerts already call addresses that people write. Here it is `https` only, no redirect is followed, and an answer has at most 1 MiB, as `crates/acme` does it today. An `Authority` changes like any other object, through the plan.

## 3. HTTP-01, through our own proxies

The service asks for `http://<name>/.well-known/acme-challenge/<token>` on port 80, from several places in the world, and at any address that the name has.

- **Every edge answers.** The answer is a part of what the proxies get with the routes: name, token, text. The proxy answers it itself, before any redirect and before any rule of a `Route`. So it does not matter which machine has a moving address, or to which one a router leads the caller.
- **Only this one path.** Other paths below `/.well-known/acme-challenge/` go to the program as before, for those who run an ACME client of their own.
- **Also without a `Route`, and with `http: off`.** Then port 80 answers this path and nothing else, only while an order is open.
- **When the service is told to look:** when all machines that serve the name have said that the answer is in force. A machine that is lost does not count: its moving address has gone to another one. Then the core asks by name itself. A wrong answer stops here, costs nothing at the service and says what came back and from which address. If nobody answers, the core goes on after 2 minutes, because many routers do not let a caller inside reach the outer address.
- **Port 80 has to be open to the world.** Where it is not, only DNS-01 is left. The status says so after a failure.
- **Certificates for an IP address** (RFC 8738) use the same way. (planned)

## 4. DNS-01, for wildcards and for names that are not reachable from outside

```yaml
kind: Zone
name: example
spec:
  dnsName: example.com
  rfc2136: {server: "192.0.2.53:53", key: kermanich-proof, secret: Secret/dns-key}
  # or
  cloudflare: {zone: 0123456789abcdef0123456789abcdef, token: Secret/dns-token}
  # planned: `all` writes address records of Domains too
  use: proof
```

- **The record:** one more TXT at `_acme-challenge.<name>`. Values of others stay, because `example.com` and `*.example.com` are proved at the same name. Later exactly our own value is deleted.
- **When the service is told to look:** when every name server of the zone, asked directly, has the value. After 10 minutes this counts as a failure and says which server does not have it.
- **A `CNAME` at `_acme-challenge.<name>` is followed.** So the token can belong to a zone that holds proofs and nothing else. That is the least right there is with Cloudflare, and the way we recommend.
- **No record is forgotten.** It is noted before it is written, and taken away when nobody needs it, also after a restart in the middle. When a `Domain` goes and the name server does not answer, we try five times and then let go: an old proof harms nobody. A `Zone` that goes waits for its records, and its Secret waits for the `Zone`.
- **Only TCP,** and "done" counts only with a good signature under the answer.
- **Other namespaces** use a `Zone` after `kermanich share zone`, as for internal names. That is also how a certificate for `*.example.com` serves routes of several teams. (planned: today a `Zone` is for its own namespace)

**Who has the login of the DNS service, and what it may do**

| | RFC 2136 | Cloudflare |
|---|---|---|
| Who has it | Only the courier. The core gives it the finished message and gets back the signature (TSIG, HMAC-SHA256 or longer). The key never comes to the core | The controller of `Zone` in the core that leads, in memory, for one call. The courier has no network, so it cannot make the call, and whoever calls has the token |
| Never | in a log, the store, a plan, on a machine without a core | the same |
| Least right | `update-policy { grant kermanich-proof name _acme-challenge.example.com. TXT; };` in BIND | a token with `Zone / DNS / Edit` for one zone. The zone's ID is in the file, so `Zone / Zone / Read` is not needed. A right for TXT alone does not exist there, therefore a zone of its own |
| Whoever steals it | can get certificates for these names | can also lead the whole zone elsewhere, unless it holds only proofs |

HMAC-MD5 and HMAC-SHA1 are refused. The global key of a Cloudflare account is refused, because it may do everything.

## 5. Never ask again and again

What Let's Encrypt allows today: 5 failed proofs for a name in an hour, 5 certificates for the same names in 7 days, 50 for a registered domain in 7 days, 300 orders for an account in 3 hours. A limit that is used up cannot be reset, and the second one is reached with five tries of a new installation. Other services have others, so ours are lower and hold for each one:

- **A rehearsal.** With `rehearse`, a new name is first proved to the test service. Only when that worked is the real one asked. After a failure at the real one, the next try begins with the test service again. A renewal needs no rehearsal, unless it has failed.
- **After a failure:** 5 minutes, then twice as long each time, up to 12 hours, as today. `Retry-After` of the service counts if it is longer.
- **For one name:** at most 3 certificates in 7 days, whatever the reason. The next one needs `kermanich operate Domain/<name> renew`, which says how many are left. (planned: today the name waits until the 7 days are over)
- **For one installation:** at most 10 new orders in an hour. A hundred new names take ten hours, and the status of each says when its turn comes.
- **Counted in the store**, so a restart, a new leader or a restore from a backup does not begin at zero.
- **A restore on empty machines** has the keys and chains from the backup and asks for nothing.

## 6. Renewal

- **When:** the service says it, if it can (RFC 9773): a moment at random within its window, chosen once and kept. We ask again when its `Retry-After` says, at least every day and never more than once in an hour. The new order names the old certificate, and at Let's Encrypt it then does not count against the limits.
- **Otherwise** when a third of the life is left, earlier by up to a tenth of the life, at random for each name. That is 30 to 39 days before the end of 90, and about 2 days before the end of 6.
- **What the service says is not believed for ever.** When a fifth of the life is left, we renew whatever the window says.
- **The old certificate stays in use** until the machine has the new one in its proxy. The old key is deleted a day later.
- **The alert `certificate:<namespace>/<domain>`:** a day after the renewal was due and there is no new one, that is about 30 of 90 days before the end (an eighteenth of the life, if that is less than a day). Urgent at a tenth. It says the last answer of the service, when the next try is, and what a person can do. For certificates that people bring: 30 days, urgent at 7. For what the common root has signed it is `certificate:<namespace>/Route/<name>`, with the same times. Such a page is served no more from an hour before its end if nobody can sign, and at once if its names lie outside of the root that signs now: then each machine signs its own, in the same change of the proxy.
- **After the end** the proxy goes on with the old certificate. A warning in the browser is better than no answer, and callers that check are safe either way.

## 7. A certificate that you bring yourself

```yaml
  certificate: {from: secret, secret: Secret/shop-tls}      # the keys tls.crt and tls.key
```

- **The courier checks it,** because only it sees the key: the key fits the certificate, the chain is in order, the name fits, the end is not over, RSA has at least 2048 bits. It answers with the chain and the dates, and never with the key.
- **What does not fit is refused** and the one before stays in use.
- **From the CA of a company:** the same. If that CA speaks ACME, an `Authority` with `trust` is better, because then it is renewed.
- **A new one** is a new version of the Secret. The machines have it within a minute.

## 8. One authority for the whole installation

For names without any of this, the installation signs, and no longer each machine.

- **One root in OpenBao,** and not the authority for identities that is there already: a program that trusts identities must not trust web pages, and the other way round. Its key is a secret that only the courier reads. The courier signs, and refuses to put this key into any envelope or to give it to an engine. It is in the backup.
- **Why not a second `pki` of OpenBao,** which would never show the key even to the courier: making one needs the root token, and setup destroys that. An installation from before would need three of its five recovery shares for it. The courier can read the keys of all web certificates anyway.
- **The core orders these certificates from the courier** like those of others. They live 90 days. Machines get only certificates and their keys, and never a key that can sign.
- **`kermanich authority root`** prints the root, and `kermanich authority` its fingerprint. The guide says how to install it. The console offers the same file (planned).
- **A route does not wait for it.** It is served first, with a certificate that the machine signs itself, and signed for then. When nobody can sign, it stays so, the status of the route says why, and it is tried again after 1 minute, then twice as long each time, up to 4 hours.
- **Without the core** a machine goes on with what it has. A new name waits. Today a machine can sign for a new route only after the core has told it of the route, so nothing is lost.
- **Limits of the root:** whoever installs it trusts it for every name in the world. `kermanich authority new --only example.com --only internal` makes one that browsers accept only below these names (`nameConstraints`, RFC 5280). It cannot be changed later, only replaced. This is a question for the owner, see 11.
- **Replacing it:** `kermanich authority new` makes the next root, which lies beside the old one. Signing with it begins when a person says so: `kermanich authority use 2`. To take an old one away for ever is not built yet (planned).
- **The way there:** after that the certificates of the machines are replaced one after the other. `/var/lib/kermanich-node/edge-ca.pem` stays, and holds the root of the installation from then on, with that of the machine behind it if the machine has signed anything. Whoever has installed the root of a machine has to install the new one once.
- **Nothing changes before a person says so.** Until `kermanich upgrade finish` there is no such root: the programs from before can still come back, and they know neither the tables `authorities` and `pages` nor their keys. If there are routes at that moment (`meta/first_root_signs`, decided once), the first root is made and handed out, but it signs nothing. Pages stay as they were until `kermanich authority use 1`. So there is time to install it, and nobody sees a warning. The plan of the upgrade and `doctor` of the new release say this before, `doctor` and the route until it is done.
- **And back:** the agent from before finds its own root in the file and its key where it was. If it has never signed, `kermanich upgrade back` takes the file away, and it writes its own with the first page.

## 9. Which machine has which private key

Before this was built, every machine had the key of every public name, because every machine has a proxy. Built is B.

| Choice | For | Against |
|---|---|---|
| **A.** All machines, all keys (as before) | Nothing to think about. Any machine can take over any address | One stolen machine opens all names, also those that it never served |
| **B.** Only the machines that serve the name (**recommended**) | A machine that only runs programs has no key at all | The machines of an entry have to be named, or else it is the same as A |
| **C.** No machine. The courier signs each new connection | A stolen machine has nothing | Every new connection waits for the courier, and without it there are none. Cloudflare sells this as "Keyless SSL" |

**B, in detail.** The machines of a name are those that `Entry.nodes` chooses. The courier gives a key to nobody else: it goes by the list that the core has written down, as for every Secret. A machine that is new in the list gets the key before an address may come to it. One that leaves the list deletes it. A machine that is not in the list and is asked for the name answers with a certificate that it signs itself, and that nobody trusts. `Entry.nodes` can be set without `addresses` for this. With a load balancer of a cloud in front every machine is one of the entry.

**On the machine** the key lies in its envelope, which only the key of this machine opens, sealed in the TPM where there is one. Opened it is only in memory (`/run`), for the proxy. So a disk that was stolen or thrown away gives nobody a key. Only the key of a certificate that the machine signs itself is still a file on the disk that root can read. Nobody outside trusts that one.

**When a machine was stolen** (planned): `kermanich node remove` says which names it had keys for, and offers to replace them. The new key counts at once, but the old certificate is valid until its end, unless it is revoked. We ask the service to revoke it (RFC 8555, 7.6). Browsers look at that rarely, and that is the reason to have short lives.

## 10. In which order it is built, and how it is tested

1. The authority of the installation (8), and keys only where they are needed (9). Both change what is there, so they come first.
2. `Authority`, HTTP-01, limits, renewal and the alert (2, 3, 5, 6).
3. The certificate that you bring (7).
4. `Zone` with RFC 2136, then Cloudflare (4).

**With the simulated service** in `crates/acme`, which gets HTTP-01, a test service beside the real one, limits that refuse as Let's Encrypt does, renewal information, `Retry-After`, a chain, and answers that are cut off:

- A name from nothing to a certificate that `curl` accepts, with three machines and an address that moves in the middle of the order.
- A kill of the core after every single step: one order at most is lost, never two certificates for one need.
- A service that is away for 40 days, that always refuses, that answers with nonsense, that names a window in the past or in 100 years: the old certificate serves, the number of requests stays below the limits, the alert comes on the day that is written here.
- 200 names at once: not more than 10 orders in an hour.
- A machine that is not in the list asks the courier for a key and gets none. A program finds no key on its disk.
- Wrong files of a person, one test for each check in 7.
- Renewal while requests run: none fails.

**With a real name server** in a virtual machine (`bind9` of Debian) with the `update-policy` from 4: our record works, and any other change is refused. A guide has the same lines, and this test runs them.

**What only a real service can prove,** and no test of ours shows. Somebody has to own a name and open port 80 for it:

- Let's Encrypt reaches us from all its places, through a real router with a moving address.
- Its messages and headers are as we read them, above all when it refuses.
- A browser and a phone accept the certificate and the chain.
- A Cloudflare token with exactly the rights from 4 is enough.
- One renewal with `replaces`. With the profile `shortlived` that takes days and not months.

The first runs go to the test service of Let's Encrypt.

**What was run on machines** (`e2e/upgrade/run.sh`, 23 December 2026, 63 checks, none failed): four virtual machines, three of them members, upgraded with one machine off, back, and forward again. Callers opened the page on three machines about 600 times each meanwhile, and no call failed. Then `kermanich upgrade finish`, and only after it the common root: it was there within 6 minutes and signed nothing until the person said so. After `kermanich authority use 1` it was enough for all four machines. With a second root for another name only, each machine showed its own page again, and after `use 1` the common one. Each of these changes took between 8 and 12 minutes. Nobody called during them, so that no call fails then is not shown. The simulated service gave one certificate by HTTP-01, and its question on port 80 was answered by the proxy of the third machine. Not run on machines: DNS-01, a renewal, the alert, an address that moves during an order, and a certificate that a person brings.

## 11. Questions for the owner

1. **Keys only on the machines of the entry (B)?** We recommend it. Without `Entry.nodes` it is as today.
2. **Shall the root of the installation be limited to names, and must a person choose them?** We recommend: no limit by default, because a wrong list makes everybody install a new root, and the limit as a choice that the guide explains.
3. **Which name and which DNS zone may be used for the test with a real service, and who accepts its terms?** We never do that ourselves.

## Prior art read

| Where | What it does | What we take, and what we do differently |
|---|---|---|
| RFC 8555 (8.3, 8.4, 7.6), RFC 8738 | HTTP-01 on port 80 at any address of the name; IP addresses | As it says |
| RFC 9773 | The service names a window for the renewal; a moment at random in it; the new order names the old certificate | The same. We keep the moment, so that a new leader does not choose again |
| cert-manager `91f11424`, `pkg/issuer/acme/http/http.go` | Starts a small program and a route of its own for every proof. Asks itself before it tells the service | Our proxies answer without another program. We also ask first. We go on when nobody answers from inside, and it does not |
| certmagic `a47d5779` (Caddy), `httphandlers.go`, `certificates.go`, `async.go` | Any instance answers, because the proof lies in a shared store. Ignores the window of the service close to the end. Steps back after failures | The same three ideas. Our proof comes with the routes, so a proxy never has to ask a store |
| Traefik `65afa7ef`, its page on ACME | Says that several instances with Let's Encrypt are not possible in the open version, because each has its own file | One order for the installation, from the core that leads |
| lego `1da5445c`, `providers/dns/rfc2136/rfc2136.go`, `providers/dns/cloudflare/cloudflare.toml` | Default for TSIG is HMAC-SHA1. Cloudflare with `Zone / Zone / Read` and `Zone / DNS / Edit` | We refuse SHA-1. The zone's ID is in the file, so one right less |
| Let's Encrypt, pages on rate limits and on profiles, read on 2026-12-22 | The numbers in 5. Lives of 90, 45 and about 6 days | All our times are shares of the life, not days |
