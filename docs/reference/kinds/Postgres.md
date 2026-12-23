# Postgres

One PostgreSQL database with its roles. The `uri` that it gives is without the password: give that as PGPASSWORD. `ca` is there only with `class: production`: the certificate to check the server with.

> It holds data. Deleting it, or a change that loses some of it, waits for a [signature](../../operate/approvals.md).

## Example

```yaml
kind: Postgres
name: orders
spec:
  version: "18"
  access:
    - {to: Job/migrate, role: owner}
```

## Fields

All of them stand below `spec`. How to read the table: [Kinds](index.md#how-to-read-a-page).

| Field | Type | Default | A change | Meaning |
|---|---|---|---|---|
| `version` | text | `18` | refused | Major version of PostgreSQL. With class dev only 18, with external the one of your server. |
| `class` | `dev`, `external`, `production` | `dev` | refused | dev: one server without copies on a machine of yours, shared by the namespace. external: a server that you run yourself. production: refused so far (planned). |
| `extensions` | list: text |  | in place | Such as pg_trgm. The server has to have them. One that is taken out of the list stays in the database. |
| `access` | list: fields below |  | in place | Who may use it and as what. A program that stands here gets the roles that stand here and no more. Several entries add up. One that does not stand here may be app and reader. Whoever loses a role still knows its password until you run the operation `rotate`. |
| `access[].to` | `Kind/name` | **required** | in place | Such as Service/report. |
| `access[].role` | `app`, `reader`, `owner` | **required** | in place | app: reads and writes rows. reader: only reads. owner: also changes tables. |
| `external` | fields below |  | refused | A server that you already run. |
| `external.host` | text | **required** | refused | Name or address, such as db.example.com. |
| `external.port` | number, 1 to 65535 | `5432` | refused | Where it listens. |
| `external.database` | text | **required** | refused | Its name there. |
| `external.adminSecret` | `Secret/name` | **required** | refused | A login that may make roles there, with the keys `username` and `password`. It lists this object in its `access`. |
| `external.create` | true or false | `false` | refused | Create the database when it is missing. |
| `external.tls` | `verify`, `off` | `verify` | refused | verify: only with a certificate that fits the name. off: in the clear, only for a network that nobody else is in. |

## Planned

These names are kept for later. A file that uses one is refused: `requires`, `compute`, `parameters`, `locale`, `backup`, `deletion`, `maintenance`, `readers`, `pooling`.

## Operations

`kermanich operate Postgres/<name> <operation>` starts one.

| Operation | What it loses |
|---|---|
| `adopt` | nothing |
| `rotate` | nothing |

On the command line: `kermanich explain Postgres`. Version of this kind: 1.0.0.
