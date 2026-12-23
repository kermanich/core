# Make it harder

What you can do beyond what is set already, the most useful first.

## Keys and people

- **Approvers with a key that nobody can copy**, on a security key or in a phone, and at least two of them. [Approve a loss](../operate/approvals.md)
- **The recovery keys on paper, in two places outside.** Delete the file on the machine when you have checked them with `kermanich backup check`.
- **A role in a namespace, not in `/`.** `kermanich role list` shows who has what. Go through it when somebody leaves, and through the keys too: a key has no end of its own.
- **Robots and AI agents get `planner` or `developer`**, never more.

## The way of a change

- **Protect the branch** that is applied: a second person has to agree, also for administrators.
- **Let CI only plan.** [Plans in CI](../develop/ci.md)
- **Images by their digest from your own registry.** The digest is required anyway. Your own registry also helps when the other one is away.

## Machines

- **A firewall in front.** From the internet only 80 and 443, on the machines of an `Entry`. [Ports](../reference/ports.md)
- **SSH only from where you are**, and with keys.
- **Updates every week**, one machine after the other: [Updates, hardware and power](../operate/care.md).
- **The members do nothing else.** Close them for programs when you have enough other machines, so that a program that breaks out is not on a member: `kermanich node close`.
- **The members in different places**, if you can lock those places.

## Programs

- **No `relax`**, or with a reason that you still believe in a year.
- **`access: reader`** for whoever only reads the database.
- **A `NetworkPolicy` only as wide as needed.** A way out to the whole internet is a way out for a password too.
- **Memory and processes** have limits already. For a namespace of another team set some more: [Limits and zones](../operate/limits.md).

## Look after it

- **Send the history somewhere else**, where nobody of this installation can change it. [History and audit log](../reference/audit.md)
- **Alerts reach two people.** [Alerts](../alerts/index.md)
