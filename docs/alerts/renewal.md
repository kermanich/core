# A certificate or token is not renewed

A program works with the old one, and that one ends soon.

| Name | Urgent | Told after |
|---|---|---|
| `renewal:<namespace>/<object>/<what>` | yes | 10 minutes |

## What it means

Every copy gets certificates and tokens that live for a short time, and new ones long before the old ones end. That does not work for this one. The alert says how long the old one still counts. **After that, others refuse the program.**

## What to do

- `kermanich doctor` on the members: does OpenBao answer, and is it unlocked? Does the courier answer?
- **Many of them at once:** the reason is on the members, not in the program.
- **Only programs on one machine:** does it reach the members? Look with `kermanich node list`, and into `journalctl -u kermanich-node -n 50` there.
- **Is the clock of the machine right?** `timedatectl` says so. A wrong clock makes certificates useless.
- Do not restart the program. It would then have no certificate at all.

## When it is over

It ends by itself when it was not seen for 5 minutes. The program gets the new one without a restart.
