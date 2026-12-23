# Identity

A party that several workloads act as. A workload alone needs none, because it has an identity of its own.

## Example

```yaml
# Two jobs that act as one party for others.
kind: Identity
name: reports
spec: {}
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|

## Planned

These names are kept for later. A file that uses one is refused: `external`, `provider`.

On the command line: `kermanich explain Identity`. Version of this kind: 1.0.0.
