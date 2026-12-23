# A network port has no link

A port that had a connection has none now.

| Name | Urgent | Told after |
|---|---|---|
| `hardware:<machine>/port-<port>/down` | no | 2 minutes |

## What it means

The machine can still be reached, or there would be another alert. But if this port was one of two, **the reserve is gone**: the next broken cable takes the machine off the network.

## What to do

- Look at the cable, at the light on both ends, and at the port of the switch.
- Several machines at once: it is the switch.
- `kermanich node health <machine>` shows all ports, and to which bond this one belongs.
- **You do not use it any more:** switch it off with `ip link set <port> down`, and take it out of the network settings of the machine.

## When it is over

It ends by itself when it was not seen for 5 minutes.
