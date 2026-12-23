# Package

The file package.yaml. A package needs one only for parameters.

How targets and packages work together: [One package, several places](../../develop/packages.md).

## Example

```yaml part
name: shop
parameters:
  domain: {type: host, about: The name under which people reach the shop.}
  copies: {type: number, default: 2}
```

## Fields

How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | Meaning |
|---|---|---|---|
| `name` | any data |  | For people. Nothing reads it. |
| `parameters` | by name: fields below |  | What differs from target to target. `{name}` in a text value of this package stands for the value, never in `kind`, `name` or a key. A name begins with a small letter and has letters and digits. Never for a secret: Git keeps it for ever. |
| `parameters.*.type` | `text`, `number`, `switch`, `quantity`, `host`, `list` | **required** | `switch` is true or false. `quantity` is a size, CPUs, a time or a share. `host` is a host name without protocol and port. `list` is a list of text. |
| `parameters.*.about` | text |  | What it is for. |
| `parameters.*.default` | text or true or false or number or list: text |  | Without it every target has to set the parameter. |
