# A machine may start again by itself

The updates of Debian are set to restart it, without asking anybody.

| Name | Urgent | Told after |
|---|---|---|
| `updates:<machine>/alone` | no | at once |

## What it means

You have an `Upkeep` with updates, which takes one machine after the other. On this machine `unattended-upgrades` may restart it as well, at a time of its own. Then two machines can be away at once.

## What to do

On that machine, find the line and remove it, or set it to `false`:

```sh skip="needs a machine with this setting"
grep -rn Automatic-Reboot /etc/apt/apt.conf.d
```

`unattended-upgrades` itself may stay. It then only installs, and kermanich does the restarts.

## When it is over

Within a day after the line is gone. Each machine looks once a day.
