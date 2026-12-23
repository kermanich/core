# Two machines have the same address

They do not hear each other, so each believes that it has to serve.

| Name | Urgent | Told after |
|---|---|---|
| `address:<address>/twice` | yes | 1 minute |

## What it means

Callers reach one of the two, and may be thrown from one to the other. That breaks connections. No data is in danger: both serve the same routes.

## What to do

- **Let VRRP through between the machines:** IP protocol 112, to 224.0.0.18 and for IPv6 to ff02::12, with a TTL of 255. Look at the firewalls of the machines and at the switch between them. Some switches hold back multicast.
- **They have to be in one network** without a router in between. If they are not, name only those that are in `nodes` of the [Entry](../reference/kinds/Entry.md), or use BGP.
- To have peace at once, drain one of the two: `kermanich node drain <machine> --why "<why>"`.

## When it is over

It ends by itself when it was not seen for 5 minutes.
