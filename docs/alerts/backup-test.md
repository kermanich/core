# A backup did not pass its test

Perhaps it cannot be restored. The database or volume itself works on.

| Name | Urgent | Told after |
|---|---|---|
| `backup:<namespace>/<object>/test` | no | at once when a test failed, or 14 days after the last good one |

## What it means

Once a week a `Job` restores the backup of a database into an empty folder, reads every row and compares every index with its table. The copy is thrown away afterwards. This time it did not get to the end, or it found something.

## What to do

- `kermanich logs Job/<database>-pg-test` has the reason in its last line.
- **It speaks of an index or a page:** the damage is most likely in the living database too, because the backup is a copy of it. Ask PostgreSQL there with `pg_amcheck`. Do not remove old backups: one of them may be from before the damage.
- **It speaks of the login or the network:** the `Secret` with the login has to name the `Job` in its `access`.
- **It never runs:** no machine has room for the whole database once more. `kermanich why Job/<database>-pg-test` says so.
- Try it again with `kermanich run Job/<database>-pg-test`.

## When it is over

When a test has passed.
