# NetworkPolicy

Who may connect to whom, besides what `uses` already allows. Everything else is refused in an installation that began closed, and below every namespace with a policy.

## Example

```yaml
kind: NetworkPolicy
name: payments
spec:
  allow:
    - {from: Service/shop, to: outside, port: 443, why: the payment provider}
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `mode` | `enforce`, `report` | `enforce` | in place | `report`: this policy closes nothing, and opens its namespace and all below it where only the default of the installation closes them. |
| `allow` | list: fields below |  | in place | Ends are `Kind/name`, {namespace: /path}, {addresses: [10.0.0.0/8]}, `outside`, or `any` workload. |
| `allow[].from` | [End](End.md) | **required** | in place | Who begins the connection. |
| `allow[].to` | [End](End.md) | **required** | in place | Who takes it. Answers need no line of their own. |
| `allow[].port` | number, 1 to 65535 |  | in place | Of the container, not of the service. Default: all. |
| `allow[].protocol` | `tcp`, `udp` | `tcp` | in place | Both need two lines. |
| `allow[].why` | text | **required** | in place | For whoever reads it in a year. `kermanich why` shows it. |
| `allow[].until` | text |  | in place | Last day, such as 2027-03-31. |

## Planned

These names are kept for later. A file that uses one is refused: `deny`.

On the command line: `kermanich explain NetworkPolicy`. Version of this kind: 1.0.0.
