# The core on one machine does not answer

One member of the store is silent, although its machine works.

| Name | Urgent | Told after |
|---|---|---|
| `machine:<machine>/core` | yes | 5 minutes |

## What it means

The members keep the settings and the state of the whole installation. They go on as long as more than half of them are there: two of three, three of five.

Programs run on. But there is less reserve: **with three members, one more loss means that nothing can be changed.**

## What to do

- `kermanich member list` shows who is missing.
- On that machine: `systemctl status kermanich-core`, and `journalctl -u kermanich-core -n 50` for the reason.
- `kermanich doctor` on that machine looks at its services, its disks and OpenBao. A [full disk](disk-full.md) is a common reason.
- After the repair: `systemctl restart kermanich-core`. It catches up by itself.
- **Do not restart another member meanwhile.**
- If the machine is broken for good, replace the member: [A machine is dead](../operate/dead-machine.md#5-put-a-new-machine-in-its-place).

## When it is over

It ends by itself when it was not seen for 5 minutes. `kermanich member list` then says `up to date`.
