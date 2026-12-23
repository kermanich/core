# Config

Settings. Every change makes a new version that rolls out to its users.

## Example

```yaml
kind: Config
name: shop
spec:
  values: {LOG_LEVEL: info}
  files:
    prices.yaml:
      data: {currency: EUR, tax: 19}
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `values` | any data |  | in place | Settings that become variables. |
| `files` | by name: fields below |  | in place | Files by name. |
| `files.*.data` | any data |  | in place | Content that is written as YAML or JSON, by file name. |
| `files.*.text` | text |  | in place | Content delivered exactly as written. |
| `files.*.bytes` | text |  | in place | Content as base64. |
| `empty` | true or false | `false` | in place | Allows a version without any content. |

## Planned

These names are kept for later. A file that uses one is refused: `files.*.schema`, `notSecret`, `rollout`.

On the command line: `kermanich explain Config`. Version of this kind: 1.0.0.
