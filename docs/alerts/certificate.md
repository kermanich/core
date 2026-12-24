# A certificate is not renewed

Browsers trust the old one until it ends, and then they warn everybody who comes.

| Name | Urgent | Told after |
|---|---|---|
| `certificate:<namespace>/Domain/<name>` | when less than a tenth of its life is left | a day after it should have been renewed: with 90 days of life usually about 30 days before the end, and never later than 17 |
| the same, for a certificate that you brought | in the last 7 days | 30 days before the end |
| `certificate:<namespace>/Route/<name>`: signed by the root of your installation | when less than a tenth of its life is left | 29 days before the end |

## What it means

The installation renews a certificate when about a third of its life is left. That has not worked for a day or longer. The old one stays in use, and the tries go on by themselves: later each time, in the end twice a day.

A certificate of your own root is taken away an hour before its end. Then each machine signs its own, and browsers warn because nobody has installed the root of a machine.

## What to do

**If you brought it yourself,** nobody renews it: get a new one and give it to `kermanich secret set`. The rest of this page is about the others.

**If the name has `Route` in it,** the program that keeps the secrets cannot sign. `kermanich why Route/<name> -n <namespace>` says why. Often OpenBao is sealed or does not answer: `kermanich status`. If the key of the root is lost, make a new root: `kermanich authority new`, let people install it, then `kermanich authority use` with the number that the first command shows.

For a `Domain`:

- **What does the service say?** `kermanich why Domain/<name> -n <namespace>` shows its last answer and when the next try is.
- **Does it say that the namespace has no share of the zone?** Then the first role or the first share has cut the name off: [Give the namespace a share](../operate/people.md#before-the-first-role).
- **Port 80.** The service asks for `http://<name>/.well-known/acme-challenge/…` from outside. Does the name still lead to your machines, and is port 80 open to the world, also for IPv6 if the name has such an address?
- **Something in front of the machines,** such as a new proxy or firewall, often answers in their place. The status then says that somebody else answers, and at which address.
- **Can the members of the core reach the service?** They call it with HTTPS.
- Do not remove the `Domain` to begin anew: that deletes the certificate which still works.

## When it is over

It ends by itself when the new certificate is there. The machines take it without a restart.
