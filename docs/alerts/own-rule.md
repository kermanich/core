# A rule of yours is broken

A `Service` fails more often, or answers slower, than an `Alert` of yours permits.

| Name | Urgent | Told after |
|---|---|---|
| `alert:<namespace>/Alert/<name>` | as `urgent` in the rule says, or else yes | as `for` in the rule says, or else 5 minutes |

## What it means

Somebody has written an [Alert](../reference/kinds/Alert.md) for this service. The text has the measured value and the limit. The value comes from the proxies: all requests to the service within `window`.

## What to do

- Is `next` in the rule filled in? Then the alert shows what its author wants you to do.
- `kermanich why <service> -n <namespace>`, and `kermanich logs <service> -n <namespace>`.
- **Did it begin with a change?** `kermanich history <service> -n <namespace>` shows the last ones. Take the last one back in your files.
- **The rule complains too often:** raise its limit, `for` or `minRequests`. A rule that nobody believes is worse than none.

## When it is over

When the value was below the limit for 5 minutes.
