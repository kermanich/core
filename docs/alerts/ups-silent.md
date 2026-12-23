# Nobody knows how the UPS is

The UPS, or the program that asks it, does not answer.

| Name | Urgent | Told after |
|---|---|---|
| `ups:<ups>/silent` | no, while the machines were on battery yes | 2 minutes, on battery at once |

## What it means

**Nothing is switched off because of this.** But if the mains fails now, nobody notices when the battery is nearly empty, and the machines lose their power without an order.

## What to do

- The alert has the reason. `ups` in `/etc/kermanich/node.yaml` names the machine on which `upsd` runs.
- There: `systemctl status nut-server nut-driver.target`, and `upsc <ups>`.
- Look at the cable between the UPS and that machine. Pull it out and put it in again if the driver finds nothing.
- Can the other machines reach port 3493 there? `LISTEN` in `/etc/nut/upsd.conf` says for whom it is open.

## When it is over

It ends by itself when it was not seen for 5 minutes.
