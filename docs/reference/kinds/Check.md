# Check

One question to a container, again and again. Exactly one of http, tcp and exec.

## Example

```yaml
kind: Service
name: mail
spec:
  ports: [{port: 25, to: smtp}]
  pod:
    containers:
      main:
        image: registry.example.com/shop@sha256:…
        ports: {smtp: 2525}
        checks:
          ready: {tcp: true, every: 2s}
          stuck: {exec: [mail-status], every: 30s, failures: 5}
```

## Fields

How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | Meaning |
|---|---|---|---|
| `http` | text |  | A path that answers with 200 to 399, such as /ready. |
| `tcp` | true or false | `false` | It is enough that the port accepts a connection. |
| `exec` | list: text |  | A command in the container that ends with 0. |
| `port` | text |  | Name of a port. Default: the only one. |
| `every` | time, such as `30s` | `5s` | The time between two questions. |
| `timeout` | time, such as `30s` | `2s` | No answer within this time is a bad one. |
| `failures` | number from 0 | `3` | So many bad answers in a row count. |
| `within` | time, such as `30s` | `2m` | Only for `started`: so long the program may take. Then it is started again. |
