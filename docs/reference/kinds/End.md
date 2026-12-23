# End

One end of a connection in a NetworkPolicy.

## Example

```yaml
kind: NetworkPolicy
name: shop
spec:
  allow:
    - {from: any, to: Service/shop, port: 80, why: everybody may look at the shop}
    - {from: {namespace: /reports}, to: Service/shop, port: 80, why: numbers for the reports}
    - {from: Service/shop, to: outside, port: 443, why: the payment provider}
    - {from: Service/shop, to: {addresses: [192.0.2.0/24]}, port: 5432, why: the old database}
```

## Fields

How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | Meaning |
|---|---|---|---|
