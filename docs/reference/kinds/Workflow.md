# Workflow

Steps that take time and survive everything.

## Example

```yaml
kind: Workflow
name: new-login
spec:
  steps:
    - id: ask
      deadline: 1d
      ask: Rotate the login of the database now?
    - id: rotate
      after: [ask]
      deadline: 10m
      operation: {on: Postgres/orders, name: rotate}
    - id: healthy
      after: [rotate]
      deadline: 30m
      check: {health: Service/shop, for: 5m}
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `inputs` | by name: fields below |  | in place | What a start has to give, by name. |
| `inputs.*.type` | `commit`, `text`, `int`, `bool`, `duration` | **required** | in place | What may be given. commit: 40 letters and digits of Git. |
| `inputs.*.default` | text |  | in place | Without it every start has to give the value. |
| `steps` | list: [Step](Step.md) | **required** | in place | Each has an `id`, a `deadline`, `after`, and one of raisePin, operation, check, wait, ask, run, call. |

On the command line: `kermanich explain Workflow`. Version of this kind: 1.0.0.
