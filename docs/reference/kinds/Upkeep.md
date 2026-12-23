# Upkeep

How the machines are looked after. One for the whole installation. Without it there are alerts, and no machine is closed, drained, updated or rebooted.

## Example

```yaml
kind: Upkeep
name: all
spec:
  health:
    close: [memory, disk]
  updates:
    window: {days: [tue, wed, thu], from: "02:00", until: "05:00", zone: Europe/Berlin}
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `health` | fields below |  | in place | What follows when hardware fails. `kermanich node health` shows what the machines say. What cannot be read never leads to anything. |
| `health.close` | list: `memory`, `disk`, `heat` |  | in place | A machine with such a serious fault gets no new programs, until a person says `kermanich node open`. |
| `health.drain` | fields below |  | in place | Its programs also move away. Only one machine at a time, and only while everything else is well. |
| `health.drain.correctedErrors` | number, 1 to 1000000000 |  | in place | So many errors of one memory module within 24 hours, although each was put right. |
| `health.drain.disk` | `failing`, `worn` |  | in place | `failing`: the disk says so itself. `worn`: also when its spare or its life is used up. |
| `updates` | fields below |  | in place | Security updates of the system through apt, one machine after the other: emptied, updated, started again if it must be, and watched. The first one with which something goes wrong stops all. `kermanich updates` shows what would be done. Without this nothing is installed. |
| `updates.window` | fields below |  | in place | When a machine may begin. Without it only after `kermanich updates start`. |
| `updates.window.days` | list: `mon`, `tue`, `wed`, `thu`, `fri`, `sat`, `sun` |  | in place | The days on which it begins. Without it every day. |
| `updates.window.from` | text | **required** | in place | Such as 02:00 |
| `updates.window.until` | text | **required** | in place | Such as 05:00. Earlier than `from`: on the next day. A machine that has begun is finished later. |
| `updates.window.zone` | text | `UTC` | in place | Such as Europe/Berlin. |
| `updates.watch` | time, such as `30s` | `10m` | in place | So long all has to be well after a machine before the next one begins. 1m to 24h. |
| `updates.except` | list: text |  | in place | Machines that somebody updates by hand. |

On the command line: `kermanich explain Upkeep`. Version of this kind: 1.0.0.
