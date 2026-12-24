# People and rights

After the setup, everybody who is root on a member, or in the group `kermanich` there, may do everything. For more than one person, give each one their own rights.

## The rights

| Role | May |
|---|---|
| `viewer` | Look |
| `tester` | Look, take [environments for tests](../develop/test.md), and do everything in one as long as they have it |
| `developer` | Change what runs, and what a `tester` may |
| `operator` | Drain machines, answer questions |
| `owner` | Give roles, run commands in programs |

A role counts in a namespace and everything below it. **Without `--namespace` it counts for the whole installation.** Some things concern everybody, such as machines, alerts and `kermanich status`. They need a role for the whole installation: [Roles and rights](../reference/roles.md#by-role).

**Destroying data is no role.** It needs a [signature](approvals.md) with a key, whatever role somebody has.

> The first role ends the rule that the whole group `kermanich` may do everything. So give yourself `owner` first, for the whole installation: `kermanich role grant <you> owner`. If names or cloud accounts are in use, the command asks first what to do with them, as the next part says.

### Before the first role

Until there is a role or a share, every namespace may use every name in a `Domain` and every account of a cloud. **The first role or the first share ends that for all namespaces but `/`.** From then on each one needs a share for what it uses, also for what it has already.

If something in use would stop, the command changes nothing. It lists what would stop and the commands for the missing shares:

```text
error: nothing was changed. With the first role, a namespace needs a share for each name and each account of a cloud, also for those in use. These would stop:
       /shop: the name pay.example.com (Domain/pay)
       /shop: changes in the account 123456789012 (targets/shop)
  next: kermanich role grant ann owner --keep
          gives the missing shares in the same step, and nothing stops
        or give them yourself, one right after the other:
          kermanich share zone pay.example.com /shop --yes
          kermanich share account 123456789012 /shop --manage
        or let them stop: kermanich role grant ann owner --yes
```

- **`--keep` is right for most.** Each namespace gets a share for the names and accounts that it uses now, in the same step as the role. A share is also good for names below its own (`a.pay.example.com`) and for namespaces below its own. Look at them afterwards with `kermanich share list`, and take away what should not be: `kermanich share zone <name> <namespace> --remove`.
- **Your own shares are wider:** `kermanich share zone example.com /shop` is good for all names that end with `example.com`. A share counts for the namespace and everything below it, and with `/` for all. Only the first one needs `--yes`. It already limits all others, until their own line has run.
- **`--yes` alone** takes the names and accounts away. Nothing is deleted, and a missing share brings all back within some minutes. Until then programs inside get no answer for an internal name, a certificate from an authority is not renewed, and nothing is changed in the account. `kermanich why` names the share that is missing.

The same question comes later when you take away a share with `--remove` and something in use still needs it, or give one that allows less than before. Then `--yes` goes on. Taking a role away never stops a name or an account.

## Somebody with a key

On their computer:

```sh skip="needs a second computer"
kermanich key new
```

It prints the public half. On a member, as root:

```sh skip="needs a second computer"
kermanich key add ann <key>
kermanich role grant ann operator --namespace /shop
```

`key add` prints what they need. On their computer: `kermanich key use <token>`. From then on `kermanich get` shows there what is in `/shop`.

Shall they drain machines and see `kermanich status` too? Then give the role without `--namespace`.

## Signing in with your provider

With Google, Keycloak or another OpenID Connect provider, for [the console](console.md) and for the command line. So far this was tested with a small provider of our own test, and with none of the real ones.

**At the provider** make a client for a web application with the scopes `openid`, `email` and `profile`. The address to come back to is `https://<name of the console>/signin`. Without a proxy in front of the console: `http://localhost:7600/signin`.

At Google that is in the console of Google Cloud, "Google Auth Platform":

1. Audience: "Internal", if all people are in one Google Workspace. Otherwise "External", and publish the app: while it says "Testing", only people on a list get in.
2. Data access: the three scopes. They need no review.
3. Clients: a new one of the type "Web application", with the address from above as "Authorized redirect URI".
4. Keep the client ID and the client secret.

**In your files:**

```yaml
kind: Secret
name: signin
spec: {source: {import: {keys: [client-secret]}}}
```

**On a member:**

```sh skip="needs a sign-in provider. A test of its own does this"
kermanich secret set Secret/signin --key client-secret
kermanich person provider --issuer https://accounts.google.com --client <id> \
  --secret Secret/signin --console https://console.example.com --require hd=example.com
```

`--require hd=example.com` lets in only people of your company at Google.

Whoever signs in is still nobody here. They see a code and tell it to you:

```sh skip="needs a sign-in provider. A test of its own does this"
kermanich person list
kermanich person accept <code> --as ann
kermanich role grant ann developer --namespace /shop
```

Google has no groups. With a provider that has them, add `--groups groups`, and then give a role to a whole group: `kermanich role grant group:ops operator --namespace /shop`. Its people come in without `accept`.

On another computer they use `kermanich signin`, with the code from there at the console.

## When somebody leaves

```sh skip="needs a person to block. A test of its own does this"
kermanich person block ann
```

This shuts out the name `ann`, at once and everywhere: signed out of the console and of every computer, no new sign-in, and their keys and roles open nothing. What is open ends within a few seconds. The answer lists what was stopped. It also works for somebody who has only a key or a role and never came through your provider.

> **The version from the night of 24 December 2026 (`core` 100f41d) does not do this yet.** There a block ends only what came through your provider. Until you have upgraded, also take away each key (`kermanich key remove <fingerprint>`) and each role (`kermanich role revoke ann -n <namespace>`), and look at both lists once more at the end.

**A block does not cover everything.** Do this too, right after it, as root on a member:

1. **Their logins on the members.** Whoever is root there may do everything, also after a block. Close the login of each member, and take them out of the group `kermanich`.
2. **Keys and roles under another name.** An owner can have added a key for a second name and given it a role. With that they still get in, and could lift the block. `kermanich key list` and `kermanich role list` show under `BY` who added each one. Remove what nobody else knows: `kermanich key remove <fingerprint>`, `kermanich role revoke <name> -n <namespace>`. Then look once more that `kermanich person list` still says `blocked`.
3. **Their signature.** An approver key lets nobody in, but what it signs still counts, whoever brings it. If the answer says that there is an approver of this name: `kermanich approver remove ann`. It waits for signatures of the others.
4. **Your provider.** Take them out of every group there that has a role here.
5. **CI.** A rule that they made goes on: `kermanich ci list`.

Did they have the [key for the worst day](#the-key-for-the-worst-day) in their hands? It stands in `kermanich key list` as `administrator`, may do everything, and is not blocked with them. Make a new one, and remove the old one.

**To undo it:** `kermanich person unblock ann`. Keys and roles count again. Signing in is needed again.

**Leave them blocked** if your provider still has them in a group with a role: somebody who is removed can come in again. `kermanich person remove ann` forgets the person together with their keys, and wants the roles gone first, so a later person called `ann` gets nothing of theirs.

Nobody can block themselves, `root` or `administrator`. So somebody can always undo a block.

Blocking them only at the provider counts when their session ends, after at most 12 hours, and does nothing about keys.

## The key for the worst day

If the provider is down and everybody has lost their key, root on a member still gets in. For the day when that is not possible either:

```sh skip="its key belongs away from any machine"
kermanich key administrator /root/administrator
```

It makes a folder with a key that may do everything. Keep it with the recovery keys, and delete it from the machine. Everybody sees when it is used.

## Approvers

Have **three** people who may [approve a loss](approvals.md). To add or remove one then takes two signatures. With two people, of whom one has lost the key, nothing can be changed any more.
