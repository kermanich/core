# Uses

One entry of the list `uses`: an object that the program connects to. The way in the network, the login and the order of the start follow from it.

## Example

```yaml
kind: Service
name: shop
spec:
  ports: [{port: 80, to: http, protocol: http}]
  pod:
    containers:
      main:
        image: registry.example.com/shop@sha256:…
        ports: {http: 8080}
  uses:
    - {ref: Postgres/orders, as: DB}
    - {ref: Secret/session-key, as: SESSION}
    - {ref: Config/shop, at: /etc/shop}
    - {ref: Volume/uploads, at: /data}
```

## Fields

How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | Meaning |
|---|---|---|---|
| `ref` | `Kind/name` | **required** | Such as Postgres/orders, of the same namespace. |
| `as` | text |  | Beginning of the names of variables: DB gives DB_HOST. Capital letters, digits and `_`. Needs this or `at`. |
| `at` | text |  | A folder for files, or where a Volume is mounted. A full path. |
| `access` | text |  | Role, where the object has several, such as `reader` of a Postgres. Without it a program asks for `app`. |
| `only` | list: text |  | Only these keys. Default is all. |
| `container` | text |  | Default: all of them. |
| `readOnly` | true or false | `false` | For a Volume. |
