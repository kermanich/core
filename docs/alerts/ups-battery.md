# Machines run on battery

The mains is gone, and the UPS feeds these machines.

| Name | Urgent | Told after |
|---|---|---|
| `ups:<ups>/battery` | yes | at once |

## What it means

- The machines on this UPS get no new programs, and no updates or drains begin.
- **When the battery is nearly empty, they switch off in order:** first programs, then databases and all that writes to a disk, then the machines, the members of the store last. Nothing counts as stopped, so everything starts again with the machines.
- Once that has begun, there is no way back until the machines have started again.

## What to do

- Is it only your fuse, or the whole street?
- The alert says how many minutes are left, if the UPS knows it.
- To make them last longer, switch off machines that nobody needs now.
- **If the mains will stay away for longer than the battery lasts,** and only some machines hang on this UPS: the others go on, if more than half of the members are among them.

So far this was tested with a simulated UPS, not with a real one.

## When it is over

It ends by itself when it was not seen for 5 minutes. If the machines do not start when the mains is back, look at the setting of their boards for what happens after a power cut.
