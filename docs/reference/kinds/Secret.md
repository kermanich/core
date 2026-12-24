# Secret

Names a secret value and who may have it. The value itself never appears here.

> It holds data. Deleting it, or a change that loses some of it, waits for a [signature](../../operate/approvals.md).

## Example

```yaml
# Made here, and nobody has to see it.
kind: Secret
name: session-key
spec:
  source: {generate: {keys: {key: {password: 32}}}}
  access:
    - {to: Service/shop}
---
# A person supplies it: kermanich secret set Secret/payment --key token
kind: Secret
name: payment
spec:
  source: {import: {keys: [token]}}
  access:
    - {to: Service/shop}
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `source` | fields below | **required** | refused | Where the value comes from. Exactly one of these. |
| `source.generate` | {keys: …} |  | refused | kermanich makes it up, once. Nobody has to know it. |
| `source.generate.keys` | by name: fields below | **required** | refused | Each value by its name, such as `{password: {password: 32}}`. |
| `source.generate.keys.*.bytes` | number, 16 to 4096 |  | refused | Random bytes, only for files. |
| `source.generate.keys.*.base64` | number, 16 to 4096 |  | refused | So many random bytes, written as base64 text. |
| `source.generate.keys.*.password` | number, 16 to 200 |  | refused | Random letters and digits. |
| `source.import` | {keys: …} |  | refused | A person supplies it with `kermanich secret set`. |
| `source.import.keys` | list: text | **required** | refused | Names of the values that somebody has to give, such as [username, password]. |
| `access` | list: fields below |  | in place | Who may have the value. Nobody else gets it. |
| `access[].to` | `Kind/name` | **required** | in place | Such as Service/shop, of the same namespace. |
| `access[].role` | `read`, `pull` | `read` | in place | `pull`: only the node may use it, to log in to the registry. The program never gets it. |
| `registry` | text |  | refused | This value is a login for a container registry, such as `ghcr.io` or `ghcr.io/acme`, and is sent only there. Needs `import` with the keys `username` and `password`. A workload names it in `pod.logins`. |
| `loginAt` | text |  | refused | Only with `registry`: another host that may get this login, because it gives out the tokens of the registry. For registry.gitlab.com it is gitlab.com. Docker Hub needs none. |
| `onLoss` | `ask`, `reissue` | `ask` | in place | What to do when the value is lost. |
| `loses` | text |  | in place | What is lost together with this value, such as the backups that only it can open. The question before it is destroyed says so. |
| `keepFor` | text |  | in place | Kind/name of an object next to this one, such as a disk that can only be read with this value. A removed secret stays until that object is gone. |
| `keepVersions` | number, 1 to 100 | `5` | in place. Less loses older versions of the secret, so a person signs | Has no effect yet (planned): every version stays until the Secret is deleted. |

## Planned

These names are kept for later. A file that uses one is refused: `source.external`, `source.compose`, `rotate`.

## Operations

`kermanich operate Secret/<name> <operation>` starts one.

| Operation | What it loses |
|---|---|
| `destroy` | the secret value, so a person signs |

On the command line: `kermanich explain Secret`. Version of this kind: 1.0.0.
