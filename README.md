# kermanich core

The control plane: a replicated store, plans, the gate that protects data, Git sync, rollouts, and the command line `kermanich`.

Part of [kermanich](https://github.com/kermanich), one control plane for a cluster and the cloud around it. **Early work: not ready for production.**

## Known faults (22 December 2026)

The repairs come with the next push. If one of these hits you, delete nothing on the machines and open an issue.

- **Most important: a commit that removes most of the files deletes programs without anybody's permit.** More than 10 objects of a target, or more than a fifth of them, should wait for a signature. They wait for one hour only:
  - **At once**, although kermanich asks: `Route`s serve nobody, the moving addresses of an `Entry` are taken away, the rules of a `NetworkPolicy` and of `uses` are gone, `Job`s no longer start, and a copy that dies is not replaced.
  - **After an hour**, at the latest when the core restarts, is upgraded or gets a new leader: services with their running copies, jobs, routes, settings and all other objects without data are deleted. With the AWS add-on also DNS records, the listeners and target groups of a load balancer, and the policy of a bucket.
  - **What holds data still waits for a signature:** `Volume`s, the database of a `Postgres`, and `Secret`s; on AWS the bucket with its files, the disk, the load balancer itself and the machines of a `NodeGroup`.
  - **What to do:** put the files back and sync, before anything restarts or upgrades the core. A folder without any object is refused, so that case is safe.
  - Measured with this version in a simulated installation, and for AWS with a simulated account.
- **One copy of the store instead of three.** If the first machine was set up without `--address` and got its address later, the store never reaches the other members, although `setup` says "Ready". Losing the first machine then loses the store, unless there is a [backup](#the-disk-with-the-data-is-gone). Look at `kermanich member list`: a member that stays at "catches up" has no copy. Set up the first machine with `kermanich setup --address <its address>` from the start.
- **`member add` right after a later `setup --address`** can give a token that names no core. The new machine then stops with a wrong message about lost disks. Make a new token after some seconds.
- **A power cut while a volume is being made** can keep the volumes of that machine from opening after the restart. The data is still there.
- **`kermanich upgrade` does not work on a single machine that was set up without `--address`.** It ends with `nobody knows where local is`, before it has changed anything. Wait for the repair.
- **`allow` of an `Entry` does nothing.** The file format takes the list of namespaces that may attach, but no program reads it: a `Route` from any namespace gets in. Do not rely on it to keep teams apart.
- **`access` of a `Postgres` with `role: reader` does not limit a program of the same namespace.** Such programs may use the database as `app` in any case. Only `owner` needs an entry.
- **Two `Route`s with the same host and different paths stop every later change of a `Route`, of all namespaces.** The plan accepts them, and the proxies then refuse the whole new configuration. What was served before goes on; a machine that joins later serves no `Route` at all. `kermanich why Route/<name>` shows `the proxy refused the new configuration and keeps the old one`. Put the paths as `rules` into one `Route`, or use another host; what waited then comes into force without a restart. Found by reading the code, not yet shown by a test.
- **Do not use `kermanich updates` together with `--fence automatic`** (see the table below).

## What works, and where it was proven

| | State |
|---|---|
| One machine: services, jobs, Postgres, volumes, routes, secrets from a Git repository | [end-to-end test](e2e/build1) on Debian 13 |
| Careful rollouts, going back by itself, several installations from one repository, signed approvals | three virtual machines. GitHub was only simulated |
| A store replicated over three members, joining and retiring machines, upgrades | three virtual machines |
| Images from private registries, with a login that a person gives once | [test on one machine](e2e/disks), with a cut of the power |
| Encrypted volumes: growing, a missing key, a start without the core | the same test |
| Snapshots of volumes by rule and by hand, a new volume from one, a disk that fills up | the same test. They are [no backup](https://github.com/kermanich/node/blob/main/spec7.md#3-snapshots) |
| Keys of a node sealed by its TPM; a lost TPM, new keys, and the encrypted disks open again | [`tpm-run.sh`](e2e/disks/tpm-run.sh) on two machines, with TPMs in software. What it protects and what not: [spec](https://github.com/kermanich/node/blob/main/spec7.md#6-keys-in-the-tpm) |
| Hardware that fails: a lost page of memory and a failing disk are told, and close or empty a machine only as declared | [`care/run.sh`](e2e/care/run.sh) on five machines; the disk answers from a file. [Spec](https://github.com/kermanich/node/blob/main/spec9-care.md) |
| Updates of the operating system, one machine at a time, which stop when a machine does not come back (`kermanich updates`) | [`care/updates.sh`](e2e/care/updates.sh) on five machines, with a service that answered all the time. Do not use it together with `--fence automatic` yet: a machine that starts slowly after an update could be switched off as lost. [Spec](https://github.com/kermanich/node/blob/main/spec9-care.md) |
| Security updates of Debian and reboots, one machine after the other, members too; a machine that does not come back stops all | the same test: 23 packages and a new kernel on each of five machines, while a service with a route answered all the time |
| Files on an NFS server that you run, for many copies, also while that server is away | [`nfs-run.sh`](e2e/disks/nfs-run.sh) on two machines. How the server has to export them: [spec](https://github.com/kermanich/node/blob/main/spec7.md#4-files-on-an-nfs-server) |
| Alerts by webhook and mail, the address outside that hears whether anybody is there, sign-in with an OpenID Connect provider for console and CLI | [test on one machine](e2e/people), with a small provider, receiver and mail server of the test. No real provider yet |
| Backup, and restore onto an empty machine | [disaster test](e2e/backup). Contents of databases and volumes are [not included](BACKUP.md) |
| AWS, through the [`aws`](https://github.com/kermanich/aws) engine | a simulated AWS only |
| `class: aws`: `Entry` on a network load balancer, public `Domain` with certificates, `Bucket` on S3, `Volume` on EBS, `NodeGroup` on EC2, whose machines still join with a token ([`spec7-aws.md`](spec7-aws.md)) | a simulated AWS and a simulated certificate authority only |
| Taking the power of a lost machine through its management controller (Redfish), so that a numbered copy may go on elsewhere ([`spec8-metal.md`](spec8-metal.md)) | [test on virtual machines](e2e/metal), whose power a simulated controller takes. No real controller yet |
| `class: ceph`: a `Volume` in a Ceph cluster that you run, which goes on elsewhere when its machine is lost ([`spec10-ceph.md`](spec10-ceph.md)) | [test on five virtual machines](e2e/ceph) with a small Ceph cluster: cut off while writing, back again, reset, larger. Deleting there was only simulated |
| Addresses that move to another machine when theirs fails, also without a core (`Entry.addresses`, VRRP) ([`spec8-metal.md`](spec8-metal.md)) | a simulated network, and a [test on virtual machines](e2e/metal): cut off, power cut, frozen, emptied. The longest silence was 3.1 s. No real switch or router yet |

What is missing is written down for each step: [`CUT1.md`](CUT1.md), [`CUT2.md`](CUT2.md), [`CUT4.md`](CUT4.md). What we learned: [`LESSONS1.md`](LESSONS1.md), [`LESSONS2.md`](LESSONS2.md).

## Build and test

The repositories build against each other, so check them out side by side:

```sh
for r in sdk core; do git clone https://github.com/kermanich/$r; done
```

```sh
cd core && cargo test --workspace
```

## Try it

There are no binary releases yet. Use a virtual machine with an empty Debian 13 that you can throw away: setup takes the whole machine. Build the Linux programs of `core`, `node`, `postgres` and `ui` into one folder, then on that machine, as root:

```sh
./kermanich setup --from . --installation dev --source https://git.example/shop.git
kermanich status
kermanich ui          # prints a link to the web console that works once
```

[`e2e/build1/repo`](e2e/build1/repo) is a small shop to start from. `kermanich plan` shows what local files would change.

## Who may connect to whom

A new installation is closed. A program reaches what its `uses` names, a `Route` opens the way from outside, and copies of one program reach each other. Everything else is refused at once, also the way to the internet, until a policy in the namespace allows it:

```yaml
kind: NetworkPolicy
name: payments
spec:
  allow:
    - {from: Service/checkout, to: outside, port: 443, why: the payment provider}
```

- `kermanich why Service/a --to Service/b` says which line allows it, or what is missing.
- A policy with `mode: report` opens its namespace and everything below it, unless another policy closes it.
- Installations from before this change stay open until a policy covers a namespace. An empty one in `/` closes everything: `spec: {}`. Write down first what the programs need.
- This is about programs. The ports of the machine itself are not closed by it.

## Let people sign in

With Google, Keycloak, Dex or another OpenID Connect provider. Without it people have a login on the machines or a key, and that way stays open for when the provider is down.

**At Google** (Google Cloud console, "Google Auth Platform"):

1. Audience: "Internal" if all people are in one Google Workspace. Otherwise "External", and publish the app; as "Testing" only listed people can sign in.
2. Data access: the scopes `openid`, `email` and `profile`. They need no review.
3. Clients: a new client of the type "Web application".
4. Authorized redirect URI, exactly: `https://<name of the console>/signin`. Without a proxy, for a console behind `ssh -L`: `http://localhost:7600/signin`. No JavaScript origin is needed.
5. Keep the client ID and the client secret.

**Here**, as root on a machine of the core:

```sh
# In files: kind: Secret, name: signin, spec: {source: {import: {keys: [client-secret]}}}
kermanich secret set Secret/signin --key client-secret
kermanich person provider --issuer https://accounts.google.com --client <client ID> \
  --secret Secret/signin --console https://console.example.com --require hd=example.com
```

`--require hd=…` lets in only accounts of this Google Workspace. Leave it out for private accounts: they are still nobody before an owner accepts them.

```sh
kermanich person list                              # who waits, with a code
kermanich person accept BCDF-GHJK --as ann
kermanich role grant ann operator                  # without a role nobody sees anything
kermanich person block ann                         # out at once, everywhere
```

- Google has no groups, so roles are given to people. With a provider that has them: `--groups groups`, then `kermanich role grant group:ops operator`, and they come in without `accept`. A group name with spaces cannot have a role.
- On another computer: `kermanich signin`, with the code from there at the console ("Keys and session", "Another computer").
- The first role ends the rule that every member of the group `kermanich` may do everything.
- Blocking somebody at the provider ends nothing here before the sign-in ends (12 hours, `--for`).

## A new release

The folder of a release has all programs for one kind of processor and `manifest.json` with their checksums (`kermanich upgrade pack <folder>` writes it).

```
./kermanich upgrade --from . --plan    # what would be done, in which order
./kermanich upgrade --from .           # one machine after the other, and it stops when something is not well
kermanich upgrade back                 # the programs from before
kermanich upgrade finish               # ends the way back, and allows new formats
```

Run it as root on a member, or anywhere with a key (`kermanich key`). It reaches the other machines over SSH as root, or as `--user` with `sudo`. Programs in containers go on, requests too. OpenBao does not go back, so keep a backup from before. How it works: [`spec4.md`](spec4.md), section 14. Tests with old files and programs: [`compat`](compat).

## The disk with the data is gone

A core in an empty `/var/lib/kermanich` does not start: a new store would lead and build everything again beside what runs. Mount the disk, restore a backup, or with other members take this one out (`kermanich member retire m2`) and let it join again. `/etc/kermanich/store` remembers that there was a store. Remove it only if this machine really begins a new installation.

## Traces

```yaml
kind: Telemetry
name: default
spec:
  traces: {sample: 10%}
  alsoSend: [{to: "http://10.0.0.5:4317"}]     # takes OTLP over gRPC; `protocol: http` for the other way
```

The built-in proxy then sends a span for each request to a port of type `http` or `grpc`, and for each that comes in through a `Route`. Programs only have to pass on the header `traceparent`. Without this object nothing is sent.

## Alerts

`kermanich alert` lists what needs a person: a lost machine, something that does not get ready, a disk that fills up, a certificate that is not renewed, an old backup, an address without a machine, a question that waits. It is always on. To be told, name who hears of it:

```yaml
kind: Secret
name: chat
spec: {source: {import: {keys: [url]}}, access: [{to: Telemetry/default}]}
---
kind: Telemetry
name: default
spec:
  alerts:
    to:
      - {name: chat, webhook: {address: Secret/chat, format: slack}}      # or `json`
      - {name: ann, mail: {server: "smtp.example.com:587", from: kermanich@example.com, to: [ann@example.com], login: Secret/mail}}
    quiet: {from: "22:00", until: "07:00", zone: Europe/Berlin}           # only urgent ones then
    alive: {address: Secret/alive}                                        # called each minute: whoever is there tells you when it stops
---
kind: Alert
name: checkout-fails
spec: {about: Service/checkout, check: {errorRate: {max: 1%}}, next: https://wiki.example/checkout}
```

Then `kermanich secret set Secret/chat --key url`, and `kermanich alert test`. For maintenance: `kermanich alert quiet --for 2h --why "new switch"`. **Name an `alive` address**: nothing in here can tell you that all of it is down. How it works: [`spec5.md`](spec5.md), section 5.

## Tokens for others

```yaml
identity: {tokens: [{audience: sts.amazonaws.com, file: aws}]}     # in `pod`: /run/identity/aws, renewed there
```

`kermanich identity issuer https://id.example.com` says who signs them, and `kermanich identity files <folder>` writes the two files with public keys that have to be readable there. How a key is changed: [`spec4.md`](spec4.md), section 19.

## Limits and zones

```
kermanich limit set /shop --cpu 8 --memory 16Gi --copies 50     # for everything in and below /shop
kermanich node label n1 zone=a                                  # copies of a Service go to different zones first
```

`requires: {survives: zone}` in a `Service` makes the second one a condition. [`spec4.md`](spec4.md), sections 17 and 18.

## Several installations (build 2)

`/etc/kermanich/state.yaml`, readable for the core, the same list in each installation, and the same file on each member of one:

```yaml
repository: ssh://git@git.example/state.git    # where installations tell each other how runs go
key: /etc/kermanich/git/key                    # may push there
installations:                                 # public line of /var/lib/kermanich/state.key.pub of each
  dev: "ssh-ed25519 AAAA…"
  eu: "ssh-ed25519 AAAA…"
commits:                                       # repositories in which the core may raise a pin
  - repository: "ssh://git@git.example/shop.git"
    branch: main
    key: /etc/kermanich/git/key
    pullRequest: true                          # here only by pull request, whatever another installation asks
github:                                        # only for plans on pull requests
  app: "12345"
  key: /etc/kermanich/github.pem
  repositories: [{name: acme/shop, repository: "https://github.com/acme/shop.git"}]
```

Write the address of a repository the same way everywhere. Every installation listed here may take over a run when its home is silent for 10 minutes, so list only those that you trust. [`e2e/build2/repo`](e2e/build2/repo) has a `TargetSet` and a `Promotion` that work.

Have three approvers for `/`: adding or removing one takes two signatures, so two people of whom one has lost the key can change nothing.

To let data go: `kermanich approver add <name> <key.pub>`, then `kermanich approve op-…`. If the key is on another machine: `approve op-… --print` here, `kermanich sign <content>` there, and `approve op-… --content <content>` here with the signature on standard input.


## Specs

[`spec1.md`](spec1.md) the thin whole · [`spec2.md`](spec2.md) safe change · [`spec3.md`](spec3.md) AWS · [`spec4.md`](spec4.md) many machines · [`spec5.md`](spec5.md) services without a cloud · [`spec6-protection.md`](spec6-protection.md) protecting the control plane · [`spec8-metal.md`](spec8-metal.md) own machines · [`spec10-ceph.md`](spec10-ceph.md) volumes on Ceph

## Licence

Apache-2.0, see [`LICENSE`](LICENSE).
