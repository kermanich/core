# A machine is too hot

It reached a limit that its own sensor names, or its processors slow down.

| Name | Urgent | Told after |
|---|---|---|
| `hardware:<machine>/heat/<what>` | for `limit` yes, for `slowed` no | 2 minutes at the limit, 10 minutes if it is slowed down |

## What it means

| What | Meaning |
|---|---|
| `limit` | A sensor shows its limit or more. Soon the machine may switch itself off |
| `slowed` | The processors work slower, so that they do not get hotter. Programs get slower with them |

## What to do

- **Are other machines in the same room warm too?** Then it is the air conditioning, and it is urgent.
- Only this one: a fan that stands still, dust, a cover that is missing, something in front of the air inlet.
- Give it less to do until then: `kermanich node drain <machine> --why "too hot"`.
- `kermanich node health <machine>` shows the sensor and its limit.

## When it is over

It ends by itself when it was not seen for 5 minutes.
