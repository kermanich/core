# Bucket

A place for objects with the S3 API. Never public, and what is overwritten or deleted stays as an old version.

> It holds data. Deleting it, or a change that loses some of it, waits for a [signature](../../operate/approvals.md).

> `class: aws` has only met a simulated AWS so far.

## Example

```yaml
kind: Bucket
name: receipts
spec:
  class: aws
  versions: {keep: 90d}
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `class` | `aws` | **required** | in place | Who keeps the objects. aws is S3 in the account of the target. |
| `versions` | {keep: …} |  | in place | What was overwritten or deleted stays as an old version. That is always on. |
| `versions.keep` | time, such as `30s` |  | in place. Less loses old versions of objects, so a person signs | How long old versions stay, in whole days. Without it for ever, and they cost as much as new ones. |
| `abortUploadsAfter` | time, such as `30s` | `7d` | in place | Uploads in parts that nobody finished are removed after so many days. |

## Planned

These names are kept for later. A file that uses one is refused: `access`, `lock`, `expire`, `quota`, `public`, `copyFrom`.

On the command line: `kermanich explain Bucket`. Version of this kind: 1.0.0.
