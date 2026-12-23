# A disk does not answer any more

It told how it is before, and now it says nothing.

| Name | Urgent | Told after |
|---|---|---|
| `hardware:<machine>/disk-<disk>/silent` | no | 5 minutes |

## What it means

The machine asks each disk every 30 minutes how it is. This one answered before. Perhaps it has failed, perhaps only its cable or its controller has. A disk that sleeps does not cause this.

## What to do

- `kermanich node health <machine>` says what the last answer was, and why there is none now.
- On the machine: `lsblk` shows whether the disk is still there, and `dmesg -T | tail -50` what the kernel saw.
- Look at the cable and the slot. Then treat it like [a disk that fails](disk-failing.md).

## When it is over

It ends by itself when it was not seen for 5 minutes.
