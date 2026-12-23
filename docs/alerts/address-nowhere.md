# An address is on no machine

Callers do not get in under this address.

| Name | Urgent | Told after |
|---|---|---|
| `address:<address>` | yes | 1 minute |

## What it means

An `Entry` has this address, and one of your machines should have it. None does, so whoever calls it gets no answer.

## What to do

`kermanich why Entry/<name>` says for each machine why it does not have it. The usual reasons:

- **No proxy serves** on the machines that the `Entry` permits, or all of them are drained.
- **None of them has a network card in the network of the address.** Look at `nodes` in the [Entry](../reference/kinds/Entry.md).
- **Another device uses the address**, see [Somebody else uses an address](address-stranger.md).
- **With BGP:** no machine has a session with a router. See [Not all is well with the routers](address-router.md).

If you need a way in at once: let your DNS point to the address of one of the machines itself. The proxy answers there too.

## When it is over

It ends by itself when it was not seen for 5 minutes.
