# The TPM or the mainboard is gone

A machine with a TPM keeps its keys sealed in it. After a new mainboard, or when somebody has cleared the TPM, the keys do not open any more. There is [an alert](../alerts/machine-keys.md) for it.

**No data is lost.** The keys of the volumes are in OpenBao, and the machine gets them again as soon as it has new keys of its own.

| Meanwhile | |
|---|---|
| Programs that run | go on, with their disks |
| Programs that need a secret or a closed disk | do not start |
| The machine | is `silent`, then `unreachable` |

## Before you do anything

**Was there more than one power cut in a short time?** Then the TPM may refuse everything for minutes or hours, and opens again by itself. The log says so: `journalctl -u kermanich-node -n 50`. Wait, and make no new keys.

**Is an upgrade not finished?** Then `replace-key` is refused. `kermanich upgrade finish` first, or [go back](upgrade.md).

**Was the core restored from a backup while this machine ran on?** Then its keys are still good, and new ones are not the way: [Machines that ran on](restore.md#machines-that-ran-on).

## New keys

On a member:

```sh skip="needs a machine whose TPM has gone. A test of its own does this, with TPMs in software"
kermanich node replace-key m2
```

It prints a command with a token for 15 minutes. On `m2`:

```sh skip="needs a machine whose TPM has gone. A test of its own does this, with TPMs in software"
kermanich-node new-keys <token>
```

It shows the new key. On the member, compare it, and accept:

```sh skip="needs a machine whose TPM has gone. A test of its own does this, with TPMs in software"
kermanich node accept m2 <key>
```

- The machine keeps its name, labels, disks and programs. The old key counts for nothing from then on.
- **On a member**, `kermanich-node new-keys` on the machine itself is enough, without a token.
- Do the same if somebody may have copied the keys of a machine.
- The old keys stay in `/var/lib/kermanich-node/old-keys/`. Delete them when everything works.

## Before you change a mainboard on purpose

1. Write `tpm: off` into `/etc/kermanich/node.yaml` and run `systemctl restart kermanich-node`. The keys are plain files now.
2. Change the mainboard, and start the machine.
3. Remove the line and restart `kermanich-node` again. The new TPM seals the keys.

> A stolen machine that is still whole opens itself, as after a power cut. The TPM protects only disks that leave without it. On members the key that opens OpenBao is a plain file, so a stolen disk of a member opens everything.

This was tested with TPMs in software, not with a real chip.
