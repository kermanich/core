# Alerts

An alert means that a person is needed. There are few of them, and each has a page: what it means, what to do, and when it is over.

`kermanich alert` lists what is wrong now, with the address of the page. The console and `kermanich status` show the same. The built-in alerts are always on.

## Machines

| Alert | Urgent | Name |
|---|---|---|
| [A machine does not answer](machine-lost.md) | yes | `machine:<machine>` |
| [The core on one machine does not answer](machine-core.md) | yes | `machine:<machine>/core` |
| [The keys of a machine do not open](machine-keys.md) | yes | `machine:<machine>/keys` |
| [The core cannot switch a machine off](machine-power.md) | no | `machine:<machine>/power` |

## Your objects

| Alert | Urgent | Name |
|---|---|---|
| [Something waits for a person](question.md) | no, except for a machine that shall be switched off | `question:<namespace>/<object>#<operation>` |
| [Something is not ready](not-ready.md) | yes | `ready:<namespace>/<object>` |
| [Another machine took a disk](volume-taken.md) | yes | `volume:<volume>/taken` |
| [A certificate or token is not renewed](renewal.md) | yes | `renewal:<namespace>/<object>/<what>` |
| [A certificate is not renewed](certificate.md) | no, and yes when a tenth of its life is left | `certificate:<namespace>/Domain/<name>`, `certificate:<namespace>/Route/<name>` |
| [A rule of yours is broken](own-rule.md) | as `urgent` in the rule says, or else yes | `alert:<namespace>/Alert/<name>` |
| [A rule of yours has no numbers](own-rule-blind.md) | as `urgent` in the rule says, or else yes | `alert:<namespace>/Alert/<name>/blind` |

## Room

| Alert | Urgent | Name |
|---|---|---|
| [The disk of a machine is nearly full](disk-full.md) | no, from 95 % yes | `full:<machine>/disk` |
| [The disk for volumes is nearly full](volumes-full.md) | no, from 95 % yes | `full:<machine>/volumes` |

## Hardware

| Alert | Urgent | Name |
|---|---|---|
| [The memory of a machine has errors](memory.md) | for `uncorrected` yes, for `corrected` no | `hardware:<machine>/memory/<what>` |
| [A disk fails or is worn](disk-failing.md) | for `failing` yes, for the others no | `hardware:<machine>/disk-<disk>/<what>` |
| [A disk does not answer any more](disk-silent.md) | no | `hardware:<machine>/disk-<disk>/silent` |
| [A machine is too hot](heat.md) | for `limit` yes, for `slowed` no | `hardware:<machine>/heat/<what>` |
| [A network port has no link](port-down.md) | no | `hardware:<machine>/port-<port>/down` |

## Addresses

| Alert | Urgent | Name |
|---|---|---|
| [An address is on no machine](address-nowhere.md) | yes | `address:<address>` |
| [Two machines have the same address](address-twice.md) | yes | `address:<address>/twice` |
| [A machine cannot tell the others that it has an address](address-mute.md) | yes | `address:<address>/mute` |
| [Somebody else uses an address](address-stranger.md) | yes | `address:<address>/stranger` |
| [Not all is well with the routers](address-router.md) | yes | `address:<address>/router` |

## Updates of the system

| Alert | Urgent | Name |
|---|---|---|
| [The updates have stopped](updates-stopped.md) | yes | `updates:stopped` |
| [A machine was not updated](updates-skipped.md) | no | `updates:<machine>/skipped` |
| [A machine does not reach its package servers](updates-old.md) | no | `updates:<machine>/old` |
| [A machine may start again by itself](updates-alone.md) | no | `updates:<machine>/alone` |

## Power

| Alert | Urgent | Name |
|---|---|---|
| [Machines run on battery](ups-battery.md) | yes | `ups:<ups>/battery` |
| [Nobody knows how the UPS is](ups-silent.md) | no, while the machines were on battery yes | `ups:<ups>/silent` |

## Safety net

| Alert | Urgent | Name |
|---|---|---|
| [The last backup is too old](backup.md) | no | `backup:store` |
| [No new backups of a volume](volume-backup-behind.md) | no | `volume-backup:<volume>/behind` |
| [Nobody knows whether a backup of a volume can come back](volume-backup-unproven.md) | if it did not come back yes, otherwise no | `volume-backup:<volume>/test` and `/check` |
| [The backup of a database or volume does not work](backup-data.md) | yes | `backup:<namespace>/<object>/data` |
| [A backup did not pass its test](backup-test.md) | no | `backup:<namespace>/<object>/test` |
| [Alerts do not reach somebody](receiver.md) | yes | `receiver:<name>` |

## How you are told

`kermanich alert` works at once. So that somebody is told, write it into the [Telemetry](../reference/kinds/Telemetry.md) of the installation, and try it with `kermanich alert test`.

- **Few messages.** What happens together comes in one message, and between two there are 5 minutes. What goes on is told again after a day.
- **One reason, one alert.** If a machine is lost, you do not hear of every program on it.
- **The end is told too.** An alert is over when it was not seen for 5 minutes. So something that falls and stands up again is told once.
- **At night** only what is urgent, if you set `quiet`.
- **When the whole installation is gone, it cannot tell you.** Set `alive`: it calls an address outside every minute, and a service there tells you when the calls stop.

## Not now

Before you work on something, make its alert quiet. That ends by itself:

```sh skip="nothing is wrong here"
kermanich alert quiet <alert> --for 2h --why "we move the rack"
```

Without a name all alerts are quiet, also new ones. `kermanich alert loud` ends it. To switch a built-in alert off for good, name it in `off`. Better make it rare than switch it off.
