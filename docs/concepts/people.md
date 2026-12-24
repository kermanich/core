# People and roles

Two questions, and they are separate: what may somebody change, and who may destroy data?

## Who somebody is

| Way | For |
|---|---|
| Root on a member, or in its group `kermanich` | The first person, and the worst day |
| A key of their own | People on their own computer, and robots |
| Signing in with your provider (OpenID Connect) | Everybody, in the console and on the command line |
| A token of a job in CI | [Plans in a pull request](../develop/ci.md), without a password that is kept somewhere |

## What they may

A role holds in one namespace and everything below it. Nobody has one until an owner gives it.

| Role | Sees | Plans | Changes what runs | Operates | Gives roles, `exec` |
|---|---|---|---|---|---|
| `viewer` | yes | | | | |
| `tester` | yes | | in environments that they have | the same | `exec` there |
| `developer` | yes | yes | yes | | |
| `operator` | yes | yes | yes | yes | |
| `owner` | yes | yes | yes | yes | yes |
| `planner` | its plan | yes | | | |

"Operates" is: empty a machine, answer a question, quiet an alert, set the value of a secret, go into a port with `connect`. What each command needs: [Roles and rights](../reference/roles.md).

Some things are not divided by namespace, because they concern everybody: machines, members, updates, alerts. For them the role has to be given in `/`.

## Who may destroy data

No role. **An approver** signs with a key: [Data and signatures](data.md). So a stolen password, a robot or a wrong merge cannot destroy a database.

## Who programs are

A program has no role. It gets what its files say: the secrets that name it in `access`, the ways that `uses` opens, and if it wants a certificate or a token that proves who it is: [Tokens for others](../operate/tokens.md).

## Everything is written down

Every change, with who, when and why: `kermanich history`. Neither an owner nor root can take a line out of it with a command. It is no proof against somebody who is root on every member.

How to set it up: [People and rights](../operate/people.md).
