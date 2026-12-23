# Domain

One more name for something that has an address. Without a class only programs inside the installation get an answer; the class aws publishes the name on Route 53.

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
| `visibility` | `internal`, `public` | `internal` | in place | Who gets an answer. public needs the class aws. |
| `to` | text | **required** | in place | Whose address is answered, such as Service/orders of the same namespace. A public name leads to an Entry. |
| `class` | `aws` |  | in place | Who answers for a public name. |
| `aws` | {zone: …} |  | in place | Only for the class aws. The records live in the account of the target. |
| `aws.zone` | text | **required** | refused | ID of the hosted zone, or `{from: AWS::Route53::HostedZone/main}`. |
| `certificate` | fields below |  | in place | Where the certificate of a public name comes from. Without it the proxies sign one with their own authority. |
| `certificate.from` | `acme` | **required** | in place | An authority that checks through a record that the name is ours. |
| `certificate.authority` | `letsencrypt-staging`, `letsencrypt` | `letsencrypt-staging` | in place | Browsers do not trust certificates of the staging one. It is there to try. |
| `certificate.agreeToTerms` | true or false | `false` | in place | Has to be true: you accept the terms of this authority. |

## Planned

These names are kept for later. A file that uses one is refused: `records`, `zone`, `grants`, `dns`.

On the command line: `kermanich explain Domain`. Version of this kind: 1.1.0.
