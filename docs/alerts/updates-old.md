# A machine does not reach its package servers

For 3 days it could not ask which updates there are.

| Name | Urgent | Told after |
|---|---|---|
| `updates:<machine>/old` | no | at once |

## What it means

The machine may lack security updates, and nobody knows. That it lists nothing does not mean that nothing is due.

## What to do

On that machine, `apt-get update` shows what is wrong:

- **No connection:** its way to the internet, a proxy, or DNS.
- **A server of a third party is gone:** correct its file in `/etc/apt/sources.list.d`.
- **A signature or a key has ended:** get the new key from whoever runs that server.
- **Not valid yet, or expired:** the clock of the machine is wrong. `timedatectl` shows it.

## When it is over

Within a day after `apt-get update` works again. Each machine looks once a day.
