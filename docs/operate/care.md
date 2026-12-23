# Updates, hardware and power

Security updates, broken parts and a power cut: what kermanich does about them, and what you have to allow first.

**Without this object no machine is ever closed, updated or restarted by itself.** You only get alerts. A power cut is the exception: a machine whose `ups` you have named switches off when the battery is nearly empty.

```yaml
kind: Upkeep
name: machines
spec:
  health:
    close: [memory, disk]
  updates:
    window: {days: [tue, wed, thu], from: "02:00", until: "05:00", zone: Europe/Berlin}
    watch: 10m
```

There is one for the whole installation. All fields: [Upkeep](../reference/kinds/Upkeep.md).

## Security updates

In the window, one machine after the other: it is emptied, gets the security updates of Debian, starts again if that is needed, takes programs again, and is watched for ten minutes. Then comes the next. Members come last, and the one that leads is the very last.

Look before you allow it. This changes nothing:

```sh skip="what it prints is different on every day. A test of its own updates five machines"
kermanich updates
```

- **It begins only if all is calm:** all machines ready, all programs ready, more than half of the members left without this one, nothing on battery. So it never happens with one or two members.
- **What has a disk on the machine stops** while the machine starts again. The list says what.
- **If something goes wrong, it stops** and touches no other machine: [The updates have stopped](../alerts/updates-stopped.md).
- `kermanich updates start` begins at once, `kermanich updates stop --why "<why>"` holds it.
- Switch off that Debian [starts again by itself](../alerts/updates-alone.md).

New versions of kermanich are something else: [Upgrade, and back](upgrade.md).

## Hardware

Every machine reads its memory counters, disks, temperatures and network ports. `kermanich node health` shows them, and there is an [alert](../alerts/index.md#hardware) for what is wrong.

- `close: [memory, disk]` gives a machine with a serious fault no new programs. After the repair: `kermanich node open <machine>`.
- `drain` also moves programs away, from a limit on that you name.
- "unknown" means that the machine cannot say it. Without ECC memory that is always so for memory.

## A power cut

The UPS needs [Network UPS Tools](https://networkupstools.org) on the machine with its cable. On **every** machine that it feeds, write into `/etc/kermanich/node.yaml` which one that is:

```yaml part
ups: rack1@10.0.0.5:3493
```

Then `systemctl restart kermanich-node`, which stops no program.

When the battery is nearly empty, the machines switch off in order: programs, databases, machines without a member, members. When the power is back, everything starts again.

So that this works:

- On the machine with the cable, in `/etc/nut/upsmon.conf`: `SHUTDOWNCMD "/usr/bin/true"`. Otherwise that machine goes first and takes the news with it.
- Keep `POWERDOWNFLAG` there, so that the UPS cuts the power at the end.
- In the settings of every machine's board: start when power comes back.

Only a private address is allowed, because whoever can answer for the UPS can switch your machines off.

> Tested with a simulated UPS on five virtual machines: all were off within 35 seconds and came back by themselves. **No real UPS was tried.** Try yours before you need it: pull its plug on a quiet day.
