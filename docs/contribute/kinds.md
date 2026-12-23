# Change a kind

For people who work on kermanich itself. A kind such as `Service` is a file in `sdk/crates/types/definitions`. The checks, the page in the reference and the schema for editors are made from it.

## The rule for upgrades

**A field that had no effect, or a stricter reading of one that had, comes into force with the next applied plan, never by an upgrade alone. `status` says so until then.**

Why: people upgrade the programs at night and change their files at another time. If an upgrade changes what a file means, something stops, and nobody has changed anything.

| Part | What it does with the new meaning |
|---|---|
| `check`, `plan`, `apply` | They are strict at once. The plan names each program, `Route` or login that loses something |
| The controller | It goes on with a stored object as before, until a plan of this object is applied |
| `status` | It says what will change with the next apply |

An example: a field is accepted and nobody reads it. You build what it promises. Installations out there may have it in their files, with a value that nobody ever tried. So the new core must not act on what is stored until somebody has seen the plan.

## A new field, step by step

1. Write it into the file of the kind, with `about`: what it does, and what happens without it. A test fails if the text is missing.
2. Read it in the controller. Then add a line to `core/crates/docs/tests/fields.txt`: the field, the file that reads it, and the test that shows its effect. A test fails without the line, so no field can promise what nobody does.
3. If it is not built yet, write `since:` with a later number. Files that use it are then refused, with a text that says so.
4. If stored objects may have it already, write a test that starts the new core on such an object and shows that nothing stops.
5. If files must change, or something changes with the next apply, add a line to [What changes when you apply again](../reference/changes.md).
6. Make the reference again, in the folder `core`:

```sh skip="for people who work on kermanich, with its source"
KERM_DOCS=write cargo test -p kermanich-docs -p kermanich-cli docs
```

A new fault needs a row in [Faults by name](../reference/faults.md), and a new word of the history one in [History and audit log](../reference/audit.md). Tests say which one is missing.
