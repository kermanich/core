# The updates have stopped

Something went wrong after a machine was updated, and no other machine is touched.

| Name | Urgent | Told after |
|---|---|---|
| `updates:stopped` | yes | at once |

## What it means

Security updates go from one machine to the next, and each one is watched afterwards. At this machine one of these happened:

- the installation failed,
- it did not come back within 15 minutes after its restart,
- something was not well while it was watched.

The rest of your machines has not been touched, and stays as it is until a person has looked.

## What to do

- `kermanich updates` says at which machine it stopped, and why.
- Look at that machine: `kermanich node list`, and on it `journalctl -b -p err` and `/var/log/apt/term.log`.
- **It does not start any more:** choose the kernel before in the start menu, on its screen or through its management controller.
- **A program does not work with the update:** `kermanich why <object>`. If the update itself is bad, take the machine out with `except` in the [Upkeep](../reference/kinds/Upkeep.md) until there is a better one.
- When all is well again: `kermanich updates start`. If the machine is still drained, `kermanich node undrain <machine>`.

## When it is over

5 minutes after `kermanich updates start`.
