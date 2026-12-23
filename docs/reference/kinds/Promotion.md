# Promotion

Takes each new commit of a package from group to group, as long as it stays healthy.

## Example

```yaml
kind: Promotion
name: shop
spec:
  targets: TargetSet/shop
  watch: 30m
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `targets` | `TargetSet/name` | **required** | in place | The groups and their order. |
| `watch` | time, such as `30s` | `30m` | in place | How long a group must stay healthy before the next one follows. |
| `deadline` | time, such as `30s` | `2h` | in place | Longest time for one group. Afterwards the run stops. |
| `follow` | true or false | `true` | in place | Start by itself when a commit touches the package. |

On the command line: `kermanich explain Promotion`. Version of this kind: 1.0.0.
