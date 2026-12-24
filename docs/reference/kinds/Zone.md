# Zone

A zone of your DNS in which kermanich may write proofs for certificates. That is how a name gets one that nobody reaches from outside, or a wildcard. It writes nothing but these records, and takes them away again.

## Example

```yaml
kind: Zone
name: example
spec:
  dnsName: example.com
  rfc2136:
    server: 192.0.2.53:53
    key: kermanich-proof
    secret: Secret/dns-key
---
kind: Secret
name: dns-key
spec:
  source: {import: {keys: [key]}}
  access: [{to: Zone/example}]
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `dnsName` | text | **required** | refused | The zone, such as example.com. |
| `rfc2136` | fields below |  | in place | For a name server of yours that takes signed changes, such as BIND, Knot or PowerDNS. |
| `rfc2136.server` | text | **required** | in place | Address and port of the server that takes changes, such as 192.0.2.53:53. It is called over TCP. |
| `rfc2136.key` | text | **required** | in place | The name of the key, as the server knows it. |
| `rfc2136.algorithm` | `hmac-sha256`, `hmac-sha384`, `hmac-sha512` | `hmac-sha256` | in place | How changes are signed. It has to be the one that the server has for this key. |
| `rfc2136.secret` | `Secret/name` | **required** | in place | A Secret of this namespace that is imported with the key `key` (base64, as in the file of the server), and whose `access` names this Zone. |
| `cloudflare` | fields below |  | in place | For a zone at Cloudflare. |
| `cloudflare.zone` | text | **required** | in place | The ID of the zone. It stands on the page of the zone at Cloudflare. |
| `cloudflare.token` | `Secret/name` | **required** | in place | A Secret of this namespace that is imported with the key `token`, and whose `access` names this Zone. The token needs the right Zone / DNS / Edit for this one zone and nothing else. |

## Planned

These names are kept for later. A file that uses one is refused: `route53`, `use`.

On the command line: `kermanich explain Zone`. Version of this kind: 1.0.0.
