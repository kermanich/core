# Route

Brings requests from outside to a Service.

## Example

```yaml
kind: Route
name: shop
spec:
  hosts: [shop.example.com]
  rules:
    - {match: {path: /api/}, to: Service/api}
    - {to: Service/shop}
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `hosts` | list: text | **required** | in place | Names that callers use, such as shop.example.com. Several Routes may have the same one, each with other paths. |
| `share` | list: text |  | in place | Other namespaces, such as `/shop/eu`, that may serve more paths of these hosts, with everything below them. Default: only this one. |
| `to` | `Service/name` |  | in place | Short form for one rule. |
| `rules` | list: fields below |  | in place | For several services behind one name. The longest path that fits wins. In place of `to`. |
| `rules[].match` | fields below |  | in place | Which requests. Without it all that no other rule takes. |
| `rules[].match.path` | text |  | in place | Exact, or a prefix when it ends in `/`. |
| `rules[].to` | `Service/name` | **required** | in place | Where they go. |
| `rules[].port` | text |  | in place | Name of a port of the Service. Default: the only one. |
| `rules[].timeout` | time, such as `30s` | `60s` | in place | After this time without a whole answer the caller gets a 504. |
| `http` | `redirect`, `serve`, `off` | `redirect` | in place | What plain HTTP does. |

## Planned

These names are kept for later. A file that uses one is refused: `entry`, `rules[].match.method`, `rules[].match.headers`, `rules[].match.query`, `rules[].rewrite`, `rules[].redirect`, `rules[].limit`, `rules[].auth`, `sticky`, `tls`, `tcp`, `auth`, `limit`.

On the command line: `kermanich explain Route`. Version of this kind: 1.0.0.
