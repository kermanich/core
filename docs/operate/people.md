# People and rights

After the setup, everybody who is root on a member, or in the group `kermanich` there, may do everything. For more than one person, give each one their own rights.

## The rights

| Role | May |
|---|---|
| `viewer` | Look |
| `developer` | Change what runs |
| `operator` | Drain machines, answer questions |
| `owner` | Give roles, run commands in programs |

A role counts in a namespace and everything below it.

**Destroying data is no role.** It needs a [signature](approvals.md) with a key, whatever role somebody has.

> The first role ends the rule that the whole group `kermanich` may do everything. So give yourself `owner` first.

## Somebody with a key

On their computer:

```sh skip="needs a second computer"
kermanich key new
```

It prints the public half. On a member, as root:

```sh skip="needs a second computer"
kermanich key add ann <key>
kermanich role grant ann operator
```

`key add` prints what they need. On their computer: `kermanich key use <token>`. From then on `kermanich status` works there.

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

Google has no groups. With a provider that has them, add `--groups groups`, and then give a role to a whole group: `kermanich role grant group:ops operator`. Its people come in without `accept`.

On another computer they use `kermanich signin`, with the code from there at the console.

**When somebody leaves:** `kermanich person block ann` signs them out everywhere at once. Blocking them at the provider alone counts only when their session ends, after at most 12 hours. Look for their keys too: `kermanich key list`.

## The key for the worst day

If the provider is down and everybody has lost their key, root on a member still gets in. For the day when that is not possible either:

```sh skip="its key belongs away from any machine"
kermanich key administrator /root/administrator
```

It makes a folder with a key that may do everything. Keep it with the recovery keys, and delete it from the machine. Everybody sees when it is used.

## Approvers

Have **three** people who may [approve a loss](approvals.md). To add or remove one then takes two signatures. With two people, of whom one has lost the key, nothing can be changed any more.
