# TargetSet

Targets in groups. Each group has its own version of one package.

## Example

```yaml
kind: TargetSet
name: shop
spec:
  package: packages/shop
  groups:
    - {name: first, targets: [targets/test]}
    - {name: rest, targets: [targets/berlin, targets/oslo], policy: pullRequest}
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `repository` | text |  | in place | Default: the one that this object comes from. |
| `package` | text | **required** | in place | Folder of the package whose pin is raised. |
| `groups` | list: fields below | **required** | in place | In the order in which a new version reaches them. |
| `groups[].name` | text | **required** | in place | Such as canary or eu. |
| `groups[].targets` | list: text | **required** | in place | Folders with a target.yaml. |
| `groups[].policy` | `commit`, `pullRequest` | `commit` | in place | How the pin is raised. |

On the command line: `kermanich explain TargetSet`. Version of this kind: 1.0.0.
