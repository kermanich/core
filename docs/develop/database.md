# A database for your program

You write that there is a database, and which program uses it. The program finds host, name, user and password in its variables. Nobody types a password.

> **`class: dev` is one PostgreSQL server without copies**, on a disk of one machine. When that machine is away, so is the database. For data that must survive a machine, use a server that is kept for you and name it: [the last part](#a-server-of-your-own).

## 1. Database, table and program

```yaml m1:/root/notes/targets/home/target.yaml
target: 01kd1zq8m4s6v0x2y4z6a8b0d2
installation: home
namespace: /notes
```

```yaml m1:/root/notes/targets/home/notes.yaml
kind: Postgres
name: notes
spec:
  class: dev
  access:
    - {to: Job/tables, role: owner}
    - {to: Job/count, role: reader}
---
kind: Job
name: tables
spec:
  runOnce: "1"
  pod:
    containers:
      main:
        image: docker.io/library/postgres@sha256:5bf055c7e002b432aea71501b03b09c53097f68e4456a87529efb48637fae579
        command: [sh, -c]
        args: ['PGPASSWORD="$DB_PASSWORD" psql "$DB_URI" -v ON_ERROR_STOP=1 -c "$SQL"']
        env: {SQL: "CREATE TABLE IF NOT EXISTS notes (text text); INSERT INTO notes VALUES ('milk')"}
        user: 999
        resources: {cpu: 50m, memory: 64Mi}
  uses:
    - {ref: Postgres/notes, as: DB, access: owner}
---
kind: Job
name: count
spec:
  pod:
    containers:
      main:
        image: docker.io/library/postgres@sha256:5bf055c7e002b432aea71501b03b09c53097f68e4456a87529efb48637fae579
        command: [sh, -c]
        args: ['PGPASSWORD="$DB_PASSWORD" psql "$DB_URI" -At -c "SELECT count(*) || chr(32) || current_user FROM notes"']
        user: 999
        resources: {cpu: 50m, memory: 64Mi}
  uses:
    - {ref: Postgres/notes, as: DB, access: reader}
```

- `uses` with `as: DB` gives the program `DB_HOST`, `DB_PORT`, `DB_DATABASE`, `DB_USERNAME`, `DB_PASSWORD` and `DB_URI`. The URI is without the password.
- `access: owner` may make tables. A program without a word gets `app`, which reads and writes rows. `reader` only reads. [Who gets what](../concepts/secrets.md#who-may-use-a-database-and-as-what)
- `runOnce: "1"` starts the job once. Write another word there when it shall run again, for example with new tables.
- What `uses` something waits for it. So the order in the file does not matter.

```sh m1
cd /root/notes
kermanich apply targets/home
```

The first time the image of PostgreSQL is loaded, so this can take a few minutes:

```sh m1 until=8m
kermanich get Postgres/notes
kermanich logs Job/tables
```

```out
Postgres/notes in /notes: ready
…
INSERT 0 1
…
```

## 2. Read it

```sh m1
kermanich run Job/count
```

```sh m1 until=2m
kermanich logs Job/count
```

```out
…
1 notes_reader_a
…
```

To look into it from your own computer, `kermanich connect Postgres/notes` opens a port that leads there.

## New passwords

```sh m1
kermanich operate Postgres/notes rotate
```

There are two logins for each role. The new password goes into the one that is free, the programs start anew with it one after the other, and then the old one is locked. Do this also after you took a role away from a program: until then it still knows the password.

**It can wait for a person at the end.** Each time the three passwords from before are deleted. More than 10 deletes within an hour, or more than a fifth of the objects of a target, need a signature. So in a small target it can wait the first time already, and in a larger one if you do it twice within an hour. With `class: production` (planned) the answer `from-backup` counts as well, because it makes new passwords too. Then `kermanich status` asks about each old password. The database stays `ready` meanwhile, the programs have the new one, and `kermanich why Postgres/notes` names what waits. In the version published on 24 December 2026 it says `not ready` until you have signed, although it runs.

No row is lost by it. The names are `Secret/notes-app-1`, `Secret/notes-owner-1` and `Secret/notes-reader-1`, and the number grows with each change. The highest one is in use, so sign only for lower ones: [Approve a loss](../operate/approvals.md).

## A server of your own

If you have a PostgreSQL server, kermanich makes the database and the logins there:

```yaml
kind: Postgres
name: orders
spec:
  class: external
  external: {host: db.example.com, database: orders, adminSecret: Secret/db-admin, create: true}
```

`Secret/db-admin` holds `username` and `password` of a login that may make roles there. Give them with [`kermanich secret set`](settings.md#3-a-password-that-you-have). The disk, the copies and the backup of that server stay yours.

## Take it away

A database that leaves the files is not gone at once. A person signs first, because rows would be lost: [Approve a loss](../operate/approvals.md).
