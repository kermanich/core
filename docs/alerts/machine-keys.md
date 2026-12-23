# The keys of a machine do not open

A machine works, but its security chip (TPM) does not give its keys back.

| Name | Urgent | Told after |
|---|---|---|
| `machine:<machine>/keys` | yes | 1 minute |

## What it means

A machine has keys that show who it is and that open its secrets and disks. With a TPM they are sealed in it. Now it refuses them.

- What runs there goes on, with the disks that are open.
- The machine gets nothing new: no programs, no secrets, no new certificates. It may not reach other machines.
- **No data is lost.** The keys of the disks are kept by the installation too.

## What to do

`kermanich node list` says why below its table.

- **After several power cuts in a short time** a TPM can refuse everything for minutes or hours. Wait. The machine tries again every 30 seconds. **Do not make new keys then.**
- **After a new mainboard, or after the TPM was cleared,** the old keys never open again. Then the machine needs new ones:

```sh skip="needs a machine that has lost its TPM. A test of its own does this, with a simulated TPM"
kermanich node replace-key <machine>
```

It prints the command for the machine itself, which shows a fingerprint. Compare it, and accept it with `kermanich node accept <machine> <fingerprint>`. The machine stays the same one, with its disks and programs.

## When it is over

It ends by itself when it was not seen for 5 minutes. The machine starts its agent anew when the keys open. No program is stopped for that.
