# Authority

A service that signs certificates which browsers trust, such as Let's Encrypt. A Domain names it. You accept its terms, kermanich never does that for you.

## Example

```yaml
kind: Authority
name: letsencrypt
spec:
  acme:
    directory: https://acme-v02.api.letsencrypt.org/directory
    rehearse: https://acme-staging-v02.api.letsencrypt.org/directory
    agreeToTerms: true
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `acme` | fields below | **required** | in place | How it is reached. Any service that speaks ACME will do, also one inside a company. |
| `acme.directory` | text | **required** | in place | Its address, such as https://acme-v02.api.letsencrypt.org/directory. Only https. |
| `acme.rehearse` | text |  | in place | Its service for tests, such as https://acme-staging-v02.api.letsencrypt.org/directory. A new name is tried there first, so that a mistake does not use up what the real one allows. |
| `acme.agreeToTerms` | true or false | `false` | in place | Has to be true: you have read the terms of this service and accept them. |
| `acme.trust` | `Config/name` |  | in place | For a service whose own web page has a certificate of the company: a Config with the root as the file `root.pem`. Default: what the system trusts. |

On the command line: `kermanich explain Authority`. Version of this kind: 1.0.0.
