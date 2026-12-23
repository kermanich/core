# A rule of yours has no numbers

Nobody can say whether the service is well.

| Name | Urgent | Told after |
|---|---|---|
| `alert:<namespace>/Alert/<name>/blind` | as `urgent` in the rule says, or else yes | 15 minutes, or `for` if that is longer |

## What it means

The proxies tell the core how many requests fail and how long they take. For this service nothing comes from them. **That is no good news, it is no news.** A service that nobody calls does not cause this: it has numbers, and they are 0.

## What to do

- Does it run at all? `kermanich why <service> -n <namespace>`.
- `kermanich node list`: are all machines `ready`?
- On a machine with a copy: `journalctl -u kermanich-node -n 50`.

## When it is over

It ends by itself when it was not seen for 5 minutes.
