# Roles and rights

What each role may do. A role holds in one namespace and all below it, and a higher one may do what a lower one may. [People and roles](../concepts/people.md) explains the idea, [People and rights](../operate/people.md) how to give them.

## What is looked at one by one

| | Needs |
|---|---|
| `plan` | `planner` or `developer` in the namespace of the target |
| `apply` | `developer` in the namespace of the target, and in every one where the target has objects |
| `patch`, `patch drop` | `developer` in the namespace. To take away what somebody else is trying out: `operator` |
| `env take`, `env run` | `tester` in the namespace of the pool |
| `env give`, `env renew`, `env reset`, and in the environment `patch`, `exec`, `connect`, `operate`, `rollout`, `run`, `secret set`, `workflow run` | That you have the environment. `operator` for one that somebody else has, and for `exec` there `owner` |
| `env capture`, `env keep`, `env drop` | `operator` in the namespace |
| `sync` | `developer` somewhere. It only reads earlier what is in Git already |
| `get` without a name | Nothing. It shows what you may see |
| `explain`, `check`, `init`, `schema`, `fmt`, `id` | Nothing |
| `approve` | A key that an approver has. The role does not matter |
| `cloud price` | Nothing |
| `setup`, `upgrade`, `uninstall`, `store`, `backup setup` | Root on the machine |

**Whoever came through the sign-in provider** can never do these, whatever the role: `approver add`, `key add`, `node add`, `node replace-key`, `node power set`, `member add`, `member accept`, `ci allow`, `person provider`. They need a key, or root on a member. So whoever takes over an account at the provider lets no machine and no approver in.

## By role

"`/`" means that the role has to be given for everything. The commands stand without `kermanich` in front.

| Role | In which namespace | Commands |
|---|---|---|
