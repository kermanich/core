# Not all is well with the routers

A machine announces an address, but one of its routers does not hear it as it should.

| Name | Urgent | Told after |
|---|---|---|
| `address:<address>/router` | yes | 1 minute |

## What it means

With BGP several machines have the same address, and the routers spread the callers. One of the sessions is missing or not complete. Callers may still get in through the others, with less reserve.

## What to do

`kermanich why Entry/<name>` names the machine, the router and what is wrong.

- **No session:** on the router, is this machine a neighbour, with the right number (ASN)? Is the way for TCP port 179 to the router open?
- **No BFD:** switch it on for this neighbour on the router. Without it a lost machine is noticed after 9 seconds instead of one.
- **GoBGP is missing on a machine:** the machine could not download it. `why` says where it belongs.

kermanich changes nothing on a router. So far this was tried with GoBGP as the router, and with no router of another maker.

## When it is over

It ends by itself when it was not seen for 5 minutes.
