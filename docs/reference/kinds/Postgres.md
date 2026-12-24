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
| `from` | text |  | in place | The state of another database to begin with, from its backup, as in Postgres/orders@2026-12-22T14:20:00Z, or @newest for all that arrived. `Postgres/orders` alone copies the living database of class dev next to it, as a rehearsal until that one has `movedTo`. Read once, when the database is made. The other one has to list this one in its `access` as `restore`. Only with `class: production` (planned). |
| `movedTo` | text |  | in place | Only with `class: dev` (planned): another Postgres that copies this one, such as Postgres/orders-prod. This one is closed, and programs get the refusal `moved to Postgres/orders-prod`. Without the line it is opened again, and what was written to the other one since is not in it. |
| `access` | list: fields below |  | in place | Who may use it and as what. A program that stands here gets the roles that stand here and no more. Several entries add up. One that does not stand here may be app and reader. Whoever loses a role still knows its password until you run the operation `rotate`. |
| `access[].to` | `Kind/name` | **required** | in place | Such as Service/report. |
| `access[].role` | `app`, `reader`, `owner`, `restore` | **required** | in place | app: reads and writes rows. reader: only reads. owner: also changes tables. restore: for another Postgres that begins with the data of this one, and nothing else. |
| `external` | fields below |  | refused | A server that you already run. |
| `external.host` | text | **required** | refused | Name or address, such as db.example.com. |
| `external.port` | number, 1 to 65535 | `5432` | refused | Where it listens. |
| `external.database` | text | **required** | refused | Its name there. |
| `external.adminSecret` | `Secret/name` | **required** | refused | A login that may make roles there, with the keys `username` and `password`. It lists this object in its `access`. |
| `external.create` | true or false | `false` | refused | Create the database when it is missing. |
| `external.tls` | `verify`, `off` | `verify` | refused | verify: only with a certificate that fits the name. off: in the clear, only for a network that nobody else is in. |
| `backup` | fields below |  | in place | Only with `class: production` (planned). The log goes there at least each minute, a whole copy each week, a difference each day, all encrypted before they leave the machine. |
| `backup.to` | fields below | **required** | in place | A bucket outside this installation. It should keep old versions, and the login should not be allowed to delete them. The programs of this database may reach it without a NetworkPolicy, and nobody else. |
| `backup.to.endpoint` | text | **required** | in place | Name of the S3 server, without https://. |
| `backup.to.port` | number, 1 to 65535 | `443` | in place | Where it listens. |
| `backup.to.bucket` | text | **required** | in place | Its name. One bucket serves many databases. |
| `backup.to.region` | text | `us-east-1` | in place | Part of each signature. A server of your own often takes any. |
| `backup.to.folder` | text | `/kermanich` | in place | Each database has a folder of its own below it, named by its ID. |
| `backup.to.login` | `Secret/name` | **required** | in place | With the keys `key` and `secret`. If the server has an authority of its own, also `ca`, the certificate of that authority; without it the public authorities count. For a database `orders`, its `access` has to name StatefulService/orders-pg. |
| `backup.to.reader` | `Secret/name` | **required** | in place | Like `login`, but it can only read. For the weekly test of the backup, whose Job/orders-pg-test its `access` has to name, and for restores. |
| `backup.days` | number, 1 to 3650 | `14` | in place. Less loses older backups, so a person signs | For so many days any moment can be restored. |

## Planned

These names are kept for later. A file that uses one is refused: `requires`, `compute`, `parameters`, `locale`, `deletion`, `maintenance`, `readers`, `pooling`.

## Operations

`kermanich operate Postgres/<name> <operation>` starts one.

| Operation | What it loses |
|---|---|
| `adopt` | nothing |
| `new-backup-key` | nothing |
| `rotate` | nothing |
| `update` | nothing |

On the command line: `kermanich explain Postgres`. Version of this kind: 1.0.0.
