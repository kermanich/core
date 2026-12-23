# Spec 14: the command line

What a person meets first. This says how the commands are found, what works without an installation, and which answers other programs may rely on. `spec1.md` has the meaning of the commands that change something.

## 1. One table

`crates/cli/src/book.rs` has the groups and the examples, the comments of `main.rs` the descriptions. From these come `--help`, the completion of the shells, the man pages and `docs/reference/commands.md`. So they cannot say different things. Tests see to it that:
- every command is in exactly one group and has a description and an example;
- every example can be parsed;
- the pages and scripts are the same bytes each time, so that a release can be compared.

Names of commands stay. A new grouping changes only the help.

## 2. Without an installation

| Command | What it answers |
|---|---|
| `check` | Every mistake that the files alone show, with file and line, all at once. What only an installation can say is listed at the end, not hidden |
| `explain` | Kinds, fields, examples, and the types of add-ons and of AWS that are on this computer |
| `schema` | A JSON Schema for each kind, for the YAML language server. Made from the same types that the reader uses |
| `init` | A repository to begin with. Tests put each one through `check` and a real plan |
| `fmt`, `id`, `completion`, `man` | |

`check` uses the code of `plan` with an empty store (`crates/control/src/check.rs`), so both judge alike. Where the answer would need a store, the code asks a second time whether it is offline, and then the question goes on the list. **It never says that a file is right when it could not look.**

**Exit codes:** `check` 0 or 1. `plan` 0, 1 for a mistake, 2 for changes. A wrong command is 1, never 2.

**Formats of `check`:** `text`, `json`, `sarif` (2.1.0), `github` (at most 50 annotations, then one that says how many more there are), `junit`. Fields of the JSON: `format` (1), `version`, `result`, `targets`, `problems`, `onlyServer`. New fields may come, and none changes its meaning without a new number in `format`.

**Warnings** are for what `plan` accepts and nobody wants: a key that the named object does not have, a field that means nothing, a `null` that takes nothing away, an object in a target with nearly the name of one from a package, and text that looks like a secret. `--strict` makes them mistakes.

## 3. Where a command goes

1. This machine, if it belongs to an installation.
2. Otherwise the cores of the key in `~/.config/kermanich`.
3. Otherwise the VM of `kermanich dev`, if it runs. `--dev` asks only that one ([`spec11-dev.md`](spec11-dev.md)).

If there is none, the answer says where was looked, and what can be done on this system.

**Nobody has to guess.** The first line of `status` says where it asked. Before a command changes something through a key or in the VM, it writes the name of the installation and the way there to standard error. With `--json` it does not. `place.rs` names every command, so a new one does not compile until somebody has decided.

## 4. Into an object: `logs` and `connect`

`logs` of a Service shows all its copies. Each line begins with the end of the ID of its copy, lines are never cut into one another, and copies that start later are followed too. With one copy there is nothing in front of the line. `--one` shows only one copy, as before.

`connect <object>` (with `--port` if the object has several) opens a port on 127.0.0.1, or with `--socket` a socket that only this person can open, and leads each connection to a running copy. The way is the one of `exec`: command line, core, machine. Nothing new listens on a machine.
- **Who:** `operator` in the namespace. Such a connection goes past every NetworkPolicy. The program still asks for its own password.
- **Record:** "connected from outside" in the history of the object, with person and port. One entry stands for all connections of that person to that port within 10 minutes.
- **End:** `--for`, 8 hours if nothing is said, 12 at most, by the clock on the wall, so also while the laptop sleeps. The machine ends a connection after 12 hours by itself.
- **Older machines** do not have the feature `connections`. The core says so and does not try.

## 5. The tab key

The scripts for bash, zsh and fish and for PowerShell are short. They hand the line to `kermanich __complete`, and all decisions are made in Rust. Names of objects, machines, operations and people come from the installation. It gets 1.5 s, and silence after that: nobody wants an error at the prompt. More than 40 objects are offered by kind first.

bash and zsh run in the tests. **fish and PowerShell have not run yet**, because they were on no machine that ran the tests.

## 6. Editor

`kermanich schema` writes the schemas into the repository, with the setting for editors that use the YAML language server (VS Code, Neovim, Helix, Emacs). `schema --check` says in CI that they are old. A test puts all example files and a list of wrong ones through both the schema and the reader. Known differences are named in the test, and there a schema is always the milder one: it never marks a file that the reader accepts. JetBrains has not been tried.

## 7. Prior art read

| Read | Commit | What we took, and what is different |
|---|---|---|
| kubectl, `pkg/cmd/cmd.go` | `90e993c6d152` | Groups of commands by task. We have a test for every command, not only a list |
| kubectl, `pkg/util/completion/completion.go` | `f3a5816333f6` | Names from the server on the tab key. Ours have a time limit, and never show an error |
| gh, `pkg/cmd/root/help.go`, `root.go` | `3a73af267716`, `8f727353c8a7` | Groups with a title, examples in every help |
| OpenTofu, `cmd/tofu/help.go` | `217d65f395b2` | Common commands first. Only read |
| cobra, `completions.go` | `746ef0715872` | A hidden command with words in and lines out. We cut words in Rust and not in each shell, and no script uses `eval` |
| clap_mangen | `4eca4ba29636` | How clap becomes man(7). Ours is a small writer of its own, for one page with examples per command |

All of them were read only, nothing was ported. For `check`, SARIF 2.1.0 (OASIS) and the workflow commands of GitHub.

## 8. Open

- fish, PowerShell and JetBrains: see above.
- `check` on a package that is pinned to a commit needs that commit in the local repository, and says so if it is missing.
