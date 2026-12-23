# Secrets

Where a password lies, who gets it, and who never sees it.

## The way of a value

```text
 you: kermanich secret set ---> core ---> courier ---> OpenBao
                                (passes it on, encrypted)      keeps it, encrypted
                                                                   |
 program <--- file in memory <--- agent <--- encrypted for this ---+
              or variable                    one machine
```

1. **In your files stands only that it exists** and who may have it: a [Secret](../reference/kinds/Secret.md). Never the value, because Git keeps everything for ever.
2. **The value** is made by kermanich (`generate`), or a person gives it once (`import`, with `kermanich secret set`).
3. **OpenBao** keeps it, encrypted, on every member.
4. **When a copy starts,** the machine asks the courier. It looks: does this copy belong on this machine? Does its program stand in `access`? Only then does it send the value, encrypted for the key of this machine.
5. **The program** finds it as a variable or a file. The file lies in memory and not on a disk.

## Who sees it

| | Sees the value |
|---|---|
| Your Git server, a plan, the history, the logs of kermanich | no |
| The core and its store | no |
| The courier and OpenBao | yes, that is their work |
| The machine on which a program runs that may have it | yes |
| Another machine | no |
| Root on a machine | What that machine has. **Root on a member, with its keys: everything** |
| Somebody with the role `owner` | Indirectly: they can run commands in a copy with `exec` |
| Somebody with another role | no |

A program can always print its own password. Nothing here prevents that.

## Changing it

`kermanich secret set` makes a new version. The programs that use it get it as a [new version of theirs](rollouts.md), step by step, and go back if they do not work with it. Give both the old and the new password at the other side for that time.

If you believe that somebody has seen a value, a new version is not enough: make the old one worthless where it is checked.

## Who may use a database, and as what

A [Postgres](../reference/kinds/Postgres.md) has three logins: `app` reads and writes rows, `reader` only reads, `owner` also changes tables. `access` says who gets which:

| In `access` of the database | The program gets |
|---|---|
| does not stand there | `app` or `reader`, whichever its `uses` asks for. Without a word: `app` |
| stands there with `role: reader` | `reader` and nothing else. If its `uses` asks for `app`, the plan refuses it and names both ways out |
| stands there twice, as `reader` and `app` | both |

A [Secret](../reference/kinds/Secret.md) is stricter: whoever does not stand in its `access` gets nothing.

**Taking a role away does not change the password.** All programs with the same role share one login, and this program has seen it. The plan says so when it happens. Then run `kermanich operate Postgres/<name> rotate`: it makes new passwords, waits until no copy uses the old login, and locks it.

## When a part is away

A copy that has its secrets goes on, and starts again too: they lie on its machine, encrypted. Only a copy on a machine that never had them waits until the courier and OpenBao are back.

## The recovery keys

At the setup you get keys on paper that open OpenBao. **Without them no backup can be opened.** [Install a production cluster](../operate/install.md#4-take-the-recovery-keys-away)
