# What protects you, and what does not

Who can do what, where the walls are, and which walls are missing. Read the second half before you decide.

> Nobody outside has checked the security of kermanich yet.

## The walls

| Between | What stands there | Details |
|---|---|---|
| The internet and your programs | Only what a `Route` names is reachable, through the proxy | [Ports](../reference/ports.md) |
| One program and another | Closed. `uses` or a [NetworkPolicy](../reference/kinds/NetworkPolicy.md) opens a way, in one direction and for one port | [Network](../concepts/network.md) |
| A program and its machine | It does not run as root, cannot get more rights, cannot write into its image, has none of the special rights of Linux, and a list of allowed system calls | [Pod](../reference/kinds/Pod.md) |
| One machine and another | Everything between programs goes through an encrypted tunnel. The members check each other's certificates | [Ports](../reference/ports.md) |
| A program and the passwords of others | Only who stands in `access` gets a value, and only the machine that it runs on | [Secrets](../concepts/secrets.md) |
| A person and your installation | A role in a namespace. Every change is written down | [People and roles](../concepts/people.md) |
| Anybody and your data | The signature of an approver, for exactly this loss. No role replaces it | [Data and signatures](../concepts/data.md) |
| A thief with a disk and your volumes | New volumes are encrypted, each with a key of its own | below |

A program that cannot live with a rule says so with `relax` and a reason. That stands in the plan and in the history.

## Who holds everything

- **Root on a member, together with its keys.** Such a person can read every secret, and change what the history says. Three members help against a broken machine, and not against a stolen login.
- **Whoever has the recovery keys and a backup.** Keep both, and never in the same place.
- **An `owner` of `/`** can change every program, and so reach whatever a program can reach. Give a role in a namespace instead.
- **Whoever may merge into your repository.** What is merged is applied. A deleted volume still waits for a signature. A changed program does not.

## What is not protected

- **The kernel is shared.** All programs of a machine use the same Linux kernel. A fault in it can let a program out. If you run programs of people whom you do not trust, give them an installation of their own.
- **A whole machine that is stolen.** Encryption helps when a disk leaves without its machine. A member has what it needs to start by itself, and so has a thief of the whole member.
- **What a program does with its own password.** It can print it or send it away, if it has a way out.
- **What people see in the console.** A narrow role limits what somebody can change there, and does not hide the rest from them.
- **The release itself.** Until there are signed releases (planned), you build the programs yourself and compare checksums.
- **A flood of requests.** One machine takes what it can, and then it is slow. Put something in front if you expect that.
- **Faults in your images.** kermanich runs the image that you name, and does not look for known holes in it.

Then: [Make it harder](hardening.md), and [Report a hole](report.md).
