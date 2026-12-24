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

> The first role ends the rule that the whole group `kermanich` may do everything. So give yourself `owner` first, for the whole installation: `kermanich role grant <you> owner`. **But do the next part before that:** the first role also takes names and cloud accounts away from namespaces that have no share.

### Before the first role

Until there is a role or a share, every namespace may use every name in a `Domain` and every account of a cloud. **The first role or the first share ends that for all namespaces but `/`.** From then on each one needs a share for what it uses, **also for what it has already**. No command warns you. So do this first, on a member, as root:

1. Look what is in use:

   ```sh skip="only before the first role in an installation that is in use"
   kermanich get Domain -o yaml
   kermanich status aws
   ```

   The first one shows each name as `dnsName`, with its `namespace`. The second one shows each account with the folder of its target, and the `target.yaml` there names the namespace. Objects of a target can also be in other namespaces.
2. Write a line for each zone and for each account that a namespace uses. `--manage` belongs to those whose target has `manage: true`:

   ```sh skip="only before the first role in an installation that is in use"
   kermanich share zone example.com /shop
   kermanich share account 123456789012 /shop --manage
   ```

   A share counts for the namespace and everything below it. With `/` in place of `/shop` it counts for all, and then nothing changes for this zone or account.
3. Run all lines right after each other. The first one already limits all other namespaces, until their own line has run.
4. Compare with `kermanich share list`, and then give the first role.

**If you forgot it,** nothing is deleted, and the missing share brings all back within some minutes. Until then:

- `kermanich get Domain` says `this namespace has no share of the zone: kermanich share zone`. Programs inside get no answer for an internal name.
- A certificate from an authority is not renewed. The old one stays in use, and after its end browsers warn. You get an [alert](../alerts/certificate.md) weeks before, if you have alerts set up.
- Nothing is changed in the account any more. `kermanich why` then says `this target only observes` and advises `manage: true`. **That advice is wrong here:** the share is missing.
- `kermanich plan` and `kermanich apply` refuse such a target, and name the share that is missing.

This is read in the code. It was not run on machines.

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

**`kermanich person block` alone is not enough:** it ends only what came through your sign-in provider. With a key, or with a login on a member, they still get in, and an `owner` could lift the block: [Known faults](../reference/known-faults.md#somebody-who-is-blocked-still-gets-in-with-their-key). So do all of this, in this order, as root on a member:

1. **Their logins on the members.** Whoever is root there may do everything, and can add a key. Close the login of each member, and take them out of the group `kermanich`.
2. **Their keys.** `kermanich key list` shows each key, whose it is, and who added it under `BY`. Remove theirs, and also those that they added and nobody else knows: `kermanich key remove <fingerprint>`. What is open with it ends within some seconds.
3. **Their roles.** `kermanich role list` shows them. Take away each one, with its namespace: `kermanich role revoke ann -n /shop`. If theirs is the last role of all, give yourself one first: without any role the whole group `kermanich` may do everything again.
4. **Their sign-in.** `kermanich person block ann` signs them out at the console and on every computer that they allowed there, and ends what they had through a group of the provider. If it says `nobody is called ann`, they never came through the provider, and there is nobody to block yet. Then take them out of every group there that has a role here.
5. **Their signature.** If they are in `kermanich approver list`: `kermanich approver remove ann`. It waits for signatures.
6. **Look once more** at `kermanich key list` and `kermanich role list`. Until step 4 an `owner` could still have changed something there.

Did they have the [key for the worst day](#the-key-for-the-worst-day) in their hands? It stands in `kermanich key list` as `administrator`, and may do everything. Make a new one, and remove the old one.

Leave them blocked, and do not run `kermanich person remove`. Somebody who is removed can come in again if your provider still has them in a group with a role.

Blocking them only at the provider counts when their session ends, after at most 12 hours, and does nothing about keys.

## The key for the worst day

If the provider is down and everybody has lost their key, root on a member still gets in. For the day when that is not possible either:

```sh skip="its key belongs away from any machine"
kermanich key administrator /root/administrator
```

It makes a folder with a key that may do everything. Keep it with the recovery keys, and delete it from the machine. Everybody sees when it is used.

## Approvers

Have **three** people who may [approve a loss](approvals.md). To add or remove one then takes two signatures. With two people, of whom one has lost the key, nothing can be changed any more.
