# A machine does not answer

The core has not heard from a machine for a while, or a machine that counted as off still runs.

| Name | Urgent | Told after |
|---|---|---|
| `machine:<machine>` | yes | 1 minute after it is `lost`, 5 minutes if it is only `silent` or `unreachable`. At once if it still runs although it counted as off |

## What it means

The text says which of these it is:

| Text | What it is |
|---|---|
| does not answer | We do not hear it. A neighbour may still do so |
| is lost | Nobody hears it. Its services start elsewhere. What has a disk there waits |
| was lost, and the core has switched it off | Its power was taken through its management controller, because a program waited for that |
| still runs, although it counted as off | **The worst one.** Somebody said that it was dead, or its controller said that it was off, and it was not. Numbered programs may have run twice, and it gets nothing until it starts again |

A machine that you drained does not cause this alert, as long as the drain lasts.

## What to do

- **Look at the state** with `kermanich node list`, and then at the machine itself: power, network, screen.
- **It can come back:** start it. Everything else happens by itself.
- **It cannot come back:** go through [A machine is dead](../operate/dead-machine.md). Do not begin with `confirm-dead`.
- **The core switched it off:** find out why it was lost, then `kermanich node power on <machine> --why "<why>"`.
- **It still runs although it counted as off:** start it again now. Then look at the data of every `StatefulService` that ran there, since two copies may have written. Find out who said that it was off.

## When it is over

When the machine is `ready` for 5 minutes, or when somebody has confirmed that it is dead.
