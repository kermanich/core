# The core cannot switch a machine off

The management controller of a machine has not worked for an hour.

| Name | Urgent | Told after |
|---|---|---|
| `machine:<machine>/power` | no | 1 hour |

## What it means

You told the core how to switch this machine off (`kermanich node power set`). It reads the controller every hour, and that fails.

Nothing is broken now. But if this machine is lost, the core cannot take its power, and numbered programs wait for a person.

## What to do

- `kermanich node power list` says what is wrong.
- Try again after a repair: `kermanich node power check <machine>`.
- **The login is refused:** somebody changed the password. Give the `Secret` the new one.
- **Another certificate:** compare its SHA-256 with the one on the controller's own screen, and set it again with `kermanich node power set`. A certificate that nobody changed on purpose is a reason to look closer.
- **It belongs to another machine:** two addresses were mixed up.
- **You do not want it any more:** `kermanich node power forget <machine>`.

## When it is over

It ends by itself when it was not seen for 5 minutes.
