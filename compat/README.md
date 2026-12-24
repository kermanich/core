# Files and programs of other releases

Two neighbouring releases have to work together, in both orders, and a release has to read everything that the
one before wrote. The tests for this stay, and get one more folder with each release.

| What | Where | Runs |
|---|---|---|
| Store folders of three members, written by the real core of that release: one was ended, one killed | `release-1/member-*.tar.gz` | always: `crates/server/tests/upgrade.rs` |
| Every kind of row of the store, with every variant and every field | `release-1/rows` | always: `crates/control/src/tests/before.rs` |
| Every message between programs, in the same way | `crates/proto/tests/release-1` in the sdk repository | always: `before.rs` there |
| Old and new cores in one cluster, with writes and changes of the leader going on: forward, back, forward, the new format, and the old program refused after it | `crates/server/tests/upgrade.rs` | `compat/run.sh` |
| The files of the last published state (`release-2`) | the same three | the same |
| Every word that published programs know in rows, messages and specs, with the first format that has it | `known.txt` in `crates/control/src` here, in `crates/proto/src` and `crates/types/src` in the sdk repository | always: `tests/words.rs` |
| The tests of the core on a store that published programs may still get back, and then those programs reading every sort of row that was written | `refused.txt`: the tests that order something new, so they are refused | `compat/run.sh` |
| What the old programs understand of the new messages and rows | | `compat/run.sh` prints it |
| Old and new programs of all kinds on three machines, with containers running | `e2e/build4`, phase `upgrade` | with VMs, see `run.sh` there |

`compat/run.sh <folder>` takes the sources of the release before out of Git into that folder, builds them, and
runs everything that needs them. `compat/run.sh <folder> write` makes the files above again. They are only ever
written by programs of their own release: a file that the new program made shows nothing about the old one.

**After every push**, also without a release: add the commits of core and sdk to `states` in `run.sh`, with the format that they read, and run it with `write`. From then on a new word needs a higher `FORMAT` in `version.rs`, and `tests/words.rs` says so. Until the line is there, the lists are those of the push before, and `run.sh` ends with an error in a clone whose `origin/main` reads a newer format.

The same day, in the postgres repository: `KERM_RELEASE=<commit> cargo test --test published -- --ignored` writes the databases that the published engine makes into `tests/published/<commit>`. Every later engine is tested against them: an upgrade changes no pod.

A new field in a row that published programs have gets a line in `fields.txt`: why nothing goes wrong when they drop it. A new kind of row gets a line in `each_row!`, and what is written beside an object with `Tx::keep` one in `each_beside!`. All of it is asked for by a test.

A new release, before anything else: raise `RELEASE` in `version.rs` of the sdk. Leave out the folder of the release that no longer is a neighbour once nobody has its files.
