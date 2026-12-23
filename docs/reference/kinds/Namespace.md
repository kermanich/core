# Namespace

The file namespace.yaml: the folder is a namespace below that of its target.

## Example

```yaml part
kind: Namespace
name: payments
id: 01k9x3m7q2v8r4t6w0y1z5abce
```

## Fields

How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | Meaning |
|---|---|---|---|
| `kind` | any data |  | Namespace. Nothing reads it, and it may be missing. |
| `name` | text | **required** | Its part of the path. |
| `id` | text | **required** | Its permanent ID, from `kermanich id`. |
