# Target

The file target.yaml: what one installation gets. Everything in its folder belongs to it.

How targets and packages work together: [One package, several places](../../develop/packages.md).

## Example

```yaml part
target: 01k9x3m7q2v8r4t6w0y1z5abcd
installation: home
namespace: /shop
packages:
  - {from: packages/shop}
```

## Fields

How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | Meaning |
|---|---|---|---|
| `target` | text | **required** | Its permanent ID, from `kermanich id`. A copy of a folder needs a new one. |
| `installation` | text | **required** | Name of the installation, as `kermanich status` shows it. No other one applies these files. |
| `namespace` | text | **required** | Where the objects live, such as /shop. |
| `packages` | list: fields below |  | Folders with objects that several targets have in common. An object in the target with the same kind and name changes the one from the package: maps field by field, lists and everything else as a whole. `null` takes a field away, and `remove: true` beside `kind` and `name` the whole object. |
| `packages[].from` | text | **required** | A folder of this repository, such as packages/shop. |
| `packages[].commit` | text |  | Take it as it was at this commit. Without it: as it is now. |
| `packages[].parameters` | by name: text or true or false or number or list: text |  | Values for the parameters that its package.yaml declares, such as {domain: shop.example.com}. One without a default has to be here. |
| `retire` | true or false | `false` | Delete everything of this target. What holds data waits for a signature. |
| `aws` | fields below |  | The account in which its objects of a cloud live. |
| `aws.account` | text | **required** | Its number, in quotes. |
| `aws.region` | text | **required** | Such as eu-central-1. |
| `aws.manage` | true or false | `false` | false: read and compare, and never write. |
| `aws.drift` | `report`, `correct` | `report` | `correct` puts right what somebody changed outside, where nothing can be lost. Needs `manage: true`. |
