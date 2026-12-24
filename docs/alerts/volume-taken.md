# Another machine took a disk

A program runs, and its disk belongs to another machine. **What it writes is not kept.** It may go on answering from its memory, so from outside it looks well.

| Name | Urgent | Told after |
|---|---|---|
| `volume:<volume>/taken` | yes | 1 minute |

The machine looks every 5 minutes, so it can take 6 minutes until you hear of it.

Only volumes with the class `ceph` can have this.

> Tried only with a simulated cluster, not with a real Ceph.

## What it means

Ceph lets only one machine write to an image, and it is not the one that this core knows. What was written before is safe: Ceph refuses every write of the program here. That happens in two ways:

- **The core came back from an old backup.** The image has moved since, and the core does not know it.
- **Somebody else took it by hand,** or another installation uses the same pool.

When a machine is lost and its program goes on elsewhere, this alert does not come. That is the ordinary way.

## What to do

1. Find out who has the image, before you take it back: `rbd lock ls <pool>/<image>` on a machine of Ceph names the address. If a second installation runs there, stop it first.
2. End the program here: write `copies: 0` for what uses the volume, and apply it. `kermanich why Volume/<name>` names the volume and the machine.
3. Now `kermanich operations` asks who gets the image. `take-it` shuts the other one out and gives it to this installation. `look-again` changes nothing.
4. Write the old number of copies again.

What the program wrote after the image was taken is lost. Look into its log for the time.

## When it is over

It ends by itself when the program has ended or has its disk again.
