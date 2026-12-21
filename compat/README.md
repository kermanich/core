# Files and programs of other releases

Two neighbouring releases have to work together, in both orders, and a release has to read everything that the
one before wrote. The tests for this stay, and get one more folder with each release.

| What | Where | Runs |
|---|---|---|
| Store folders of three members, written by the real core of that release: one was ended, one killed | `release-1/member-*.tar.gz` | always: `crates/server/tests/upgrade.rs` |
| Every kind of row of the store, with every variant and every field | `release-1/rows` | always: `crates/control/src/tests/before.rs` |
| Every message between programs, in the same way | `crates/proto/tests/release-1` in the sdk repository | always: `before.rs` there |
| Old and new cores in one cluster, with writes and changes of the leader going on: forward, back, forward, the new format, and the old program refused after it | `crates/server/tests/upgrade.rs` | `compat/run.sh` |
| What the old release understands of the new messages and rows | | `compat/run.sh` prints it |
| Old and new programs of all kinds on three machines, with containers running | `e2e/build4`, phase `upgrade` | with VMs, see `run.sh` there |

`compat/run.sh <folder>` takes the sources of the release before out of Git into that folder, builds them, and
runs everything that needs them. `compat/run.sh <folder> write` makes the files above again. They are only ever
written by programs of their own release: a file that the new program made shows nothing about the old one.

A new release, before anything else: raise `RELEASE` in `version.rs` of the sdk, and `FORMAT` only if the
release before could not read something. Put the commits of the release before into `run.sh`, run it with
`write`, and leave out the folder of the release that no longer is a neighbour once nobody has its files.
