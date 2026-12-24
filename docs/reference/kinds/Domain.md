# Domain

One more name for something that has an address. An internal one is answered for programs inside the installation. For a public one you set the address at your DNS provider, and kermanich gets the certificate; the class aws also publishes the name on Route 53.

> `class: aws` has only met a simulated AWS so far.

## Example

```yaml
# Programs inside the installation find the shop under this name.
kind: Domain
name: shop
spec:
  dnsName: shop.internal.example
  to: Service/shop
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `dnsName` | text | **required** | refused | The full name, such as orders.internal.example. |
| `visibility` | `internal`, `public` | `internal` | in place | internal: programs inside the installation get an answer. public: everybody, from the DNS outside. |
| `to` | text | **required** | in place | Whose address is answered, such as Service/orders of the same namespace. A public name leads to an Entry. |
| `class` | `aws` |  | in place | Who keeps the records of a public name. Without it you do that yourself. |
| `aws` | {zone: …} |  | in place | Only for the class aws. The records live in the account of the target. |
| `aws.zone` | text | **required** | refused | ID of the hosted zone, or `{from: AWS::Route53::HostedZone/main}`. |
| `certificate` | fields below |  | in place | Where the certificate of a public name comes from. Without it the installation signs one itself, and `kermanich authority root` prints the root for it. |
| `certificate.from` | `acme`, `secret` | **required** | in place | secret: you bring it yourself. acme: an authority that checks that the name leads here: at the class aws through a record, otherwise through port 80 of the machines, which has to be open to the world. |
| `certificate.authority` | text | `letsencrypt-staging` | in place | `Authority/name` in the same namespace. The class aws also takes the words letsencrypt and letsencrypt-staging. Browsers do not trust certificates of the staging one, it is there to try. |
| `certificate.zone` | `Zone/name` |  | in place | Without the class aws: the authority looks for a record in this Zone and not at port 80. The only way for a wildcard, and for a name that nobody reaches from outside. |
| `certificate.agreeToTerms` | true or false | `false` | in place | Only with the words letsencrypt and letsencrypt-staging, and there it has to be true: you accept the terms of this authority. |
| `certificate.secret` | `Secret/name` |  | in place | Only with `from: secret`: a Secret of this namespace that is imported with the keys `tls.crt` (the certificate, then the one that signed it, and so on) and `tls.key`, and whose `access` names this Domain. |

## Planned

These names are kept for later. A file that uses one is refused: `records`, `zone`, `grants`, `dns`.

On the command line: `kermanich explain Domain`. Version of this kind: 1.2.0.
