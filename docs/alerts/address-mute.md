# A machine cannot tell the others that it has an address

It has the address, and its messages do not leave it.

| Name | Urgent | Told after |
|---|---|---|
| `address:<address>/mute` | yes | 1 minute |

## What it means

The machines agree with short messages (VRRP) on who has the address. If those of the one that has it do not go out, the others take the address too, or it moves without need, and connections break.

## What to do

- **A firewall on that machine** is the usual reason. It has to let IP protocol 112 out, to 224.0.0.18 and for IPv6 to ff02::12.
- `kermanich why Entry/<name>` shows what the kernel said.
- To move the address away meanwhile: `kermanich node drain <machine> --why "<why>"`. That moves everything else away too.

## When it is over

It ends by itself when it was not seen for 5 minutes.
