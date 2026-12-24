# Setting files

Nearly everything is an object in your files. A few things have to be known before that: who this machine is, and which repositories count. They are in files on the machine, in `/etc/kermanich`. `kermanich setup` writes most of them.

| File | Where | Who writes it |
|---|---|---|
| [target.yaml](#target-yaml) | In your repository, one for each folder that is applied | You |
| [package.yaml](#package-yaml) | In your repository, in the folder of a package | You |
| [namespace.yaml](#namespace-yaml) | In your repository, in a folder inside a target | You |
| [sources.yaml](#etc-kermanich-sources-yaml) | Every member, all the same | `setup --source`, then you |
| [state.yaml](#etc-kermanich-state-yaml) | Every member, all the same | You |
| [node.yaml](#etc-kermanich-node-yaml) | Each machine | You |
| [backup.yaml](#etc-kermanich-backup-yaml) | Every member | `kermanich backup setup` |
| [audit.yaml](#etc-kermanich-audit-yaml) | Every member | You |
| [ui.yaml](#etc-kermanich-ui-yaml) | Every member | You |
| [accounts.yaml](#etc-kermanich-accounts-yaml) | Every member, for AWS | You |

Files that only programs write: `installation.yaml`, `member.yaml`, `store-disk.yaml`. **`/etc/kermanich/recovery` holds the keys that open everything.** Take them away from the machine.

## target.yaml

Says that this folder is applied, and where to.

```yaml part
target: 01a2b3c4d5e6f7g8h9j0kmnpqr
installation: home
namespace: /shop
packages:
  - from: packages/web
    parameters: {domain: shop.example.com, copies: 3}
aws: {account: "123456789012", region: eu-north-1}
```

| Field | Default | Meaning |
|---|---|---|
| `target` | **required** | A lasting ID. `kermanich id` prints a new one. If it changes, everything counts as new |
| `installation` | **required** | Which installation applies it. The others leave it alone |
| `namespace` | **required** | Where the objects go, such as `/shop` |
| `packages` | none | Other folders of this repository whose objects belong here too. With `commit` one counts as it was at that commit. `parameters` sets what its [package.yaml](#package-yaml) asks for |
| `retire` | `false` | `true` says: everything of this target shall go. An empty folder never means that |
| `aws` | none | The account for objects in AWS: `account`, `region`, `manage` (`false`: only look, change nothing) and `drift` (`report` or `correct`) |

## package.yaml

A package is a folder whose objects several targets have in common. It needs this file only for parameters: values that differ from target to target. How to work with them: [One package, several places](../develop/packages.md).

```yaml part
name: web
parameters:
  domain: {type: host, about: The name under which people reach the shop.}
  copies: {type: number, default: 2}
```

| Field | Default | Meaning |
|---|---|---|
| `name` | none | For people. Nothing reads it |
| `parameters` | none | From a name to `type`, `about` and `default`. A name begins with a small letter and has only letters and digits. At most 100 |

Without `default`, every target has to set the parameter. In the files of the package `"{domain}"` stands for the value. These are the types:

| `type` | Takes |
|---|---|
| `text` | Text of at most 4,096 characters. What looks like a number needs quotes |
| `number` | `3`, `0.5`, without quotes |
| `switch` | `true` or `false` |
| `quantity` | A size, CPUs, a time or a share: `512Mi`, `500m`, `30s`, `25%` |
| `host` | A host name in small letters, without protocol and port |
| `list` | A list of at most 1,000 texts. It can only be a whole value |

There is none for secrets. Git keeps every value for ever, so write a [Secret](kinds/Secret.md).

## namespace.yaml

A folder inside a target gets a namespace of its own with this file.

```yaml part
kind: Namespace
name: payments
id: 01a2b3c4d5e6f7g8h9j0kmnpqs
```

## /etc/kermanich/sources.yaml

Which repositories may change this installation. Without it only `kermanich apply` does.

```yaml part
sources:
  - repository: https://git.example.com/shop.git
    branch: main
    folders: [targets]
    credentials: /etc/kermanich/git/shop.credentials
  - repository: ssh://git@git.example.com/base.git
    folders: [targets/home]
    key: /etc/kermanich/git/base.key
```

| Field | Default | Meaning |
|---|---|---|
| `repository` | **required** | `https://` or `ssh://`. Never with a password in it |
| `branch` | `main` | |
| `folders` | **required** | Every `target.yaml` below these counts, and nothing else |
| `credentials` | none | For https: a file with one line, as `git credential-store` writes it |
| `key` | none | For ssh: the private key. A file `known_hosts` lies next to it |

It has to be the same on all members: the one that leads goes by its own. A change counts within 30 seconds.

## /etc/kermanich/state.yaml

Only for more than one installation, and for GitHub.

```yaml part
repository: ssh://git@git.example.com/state.git
key: /etc/kermanich/git/state.key
commits:
  - {repository: "https://git.example.com/shop.git", branch: main, credentials: /etc/kermanich/git/shop.credentials, pullRequest: false}
github:
  app: "12345"
  key: /etc/kermanich/github.pem
  repositories:
    - {name: acme/shop, repository: "https://github.com/acme/shop.git", branch: main, showNames: false}
  webhook: {listen: "127.0.0.1:7610", secret: /etc/kermanich/github.secret}
```

| Field | Meaning |
|---|---|
| `repository` | Where installations write to each other. `branch`, `credentials` and `key` as in `sources.yaml` |
| `installations` | Who may write there: the name of each one, and its public key |
| `commits` | Repositories in which a [Promotion](kinds/Promotion.md) may raise a pin. With `pullRequest: true` it opens a pull request instead |
| `github.app`, `github.key` | The number of your GitHub App, as text, and its private key |
| `github.repositories` | Where pull requests get a plan as a comment. `showNames: true` also shows the names of objects there |
| `github.webhook` | Only makes it faster. Without it the members ask GitHub now and then |

If this file is there and cannot be read, nothing is applied from Git, because it may ask for reviews.

## /etc/kermanich/node.yaml

What is special about this machine. Everything may be left out. After a change: `systemctl restart kermanich-node`, which stops no program.

A name that nobody knows does nothing, and the agent starts all the same. `kermanich doctor` on the machine, `kermanich node list` and the log of the agent say so, with the name that was probably meant.

```yaml part
address: 192.0.2.11
volumeGroup: data
reserve: {cpu: 500m, memory: 2Gi}
scratch: 40Gi
ups: rack1@10.0.0.5:3493
```

| Field | Default | Meaning |
|---|---|---|
| `address` | that of the way to the internet | How the other machines reach this one |
| `volumeGroup` | none | The LVM group for volumes. **Without it they lie in a file of at most 50 GiB, for trying things out only** |
| `volumesPromise` | `1` | How much more may be promised to volumes than the disk has, up to 10 |
| `reserve` | a guess | What the machine keeps for itself: `cpu` and `memory` |
| `scratch` | a guess | The part of the disk for what programs write outside of volumes. `0`: no limit |
| `programs` | `true` | `false`: the machine joins and runs no programs. Counts only when it joins |
| `edgeConnections` | `4000` | Connections from outside at once, for each port |
| `ups` | none | The UPS behind this machine: its name, and the address of `upsd` |
| `tpm` | `auto` | `off`: the keys of this machine lie in plain files. For the time of a new mainboard |
| `plainHttpRegistries` | none | A list of registries that may be used without TLS |
| `envoyImage` | the one we tested | Another image of the proxy |

## /etc/kermanich/backup.yaml

`kermanich backup setup` writes it. It holds a secret. Do not write it by hand.

| Field | Meaning |
|---|---|
| `to` | `s3://<bucket>/<prefix>` or a folder |
| `region`, `endpoint` | For S3, or for another service that speaks S3 |
| `credentials` | A file. Without it the role of the machine in AWS counts |
| `key` | The public half of the recovery key, and a secret that shows where a backup comes from |
| `mark` | For a folder: how it is known again. So nobody writes into an empty folder when the disk is not mounted |

`backup-old.yaml` beside it has the same fields for the place from before. It is there after a restore, and after a `backup setup` with another bucket. kermanich only reads there. `kermanich backup forget-old` removes it.

## /etc/kermanich/audit.yaml

How long the record of who did what is kept. After a change: `systemctl restart kermanich-core`, one member after the other.

```yaml part
table-days: 30
table-entries: 100000
file-days: 400
file-megabytes: 5120
```

These are the defaults. The first two are about what `kermanich history` finds at once, the others about the files in `/var/lib/kermanich/audit`.

## /etc/kermanich/ui.yaml

The web console works without it, and then nobody can commit from there. After a change: `systemctl restart kermanich-ui`.

```yaml part
listen: 127.0.0.1:7600
names: [console.example.com]
people:
  ann: {name: Ann, email: ann@example.com}
commits:
  - repository: https://git.example.com/shop.git
    folders: [targets]
    direct: false
    credentials: /etc/kermanich/ui/shop.credentials
```

| Field | Default | Meaning |
|---|---|---|
| `listen` | `127.0.0.1:7600` | Only an address of the machine itself, because the console has no TLS. Use `ssh -L`, or a proxy with TLS on the same machine |
| `names` | none | The names under which such a proxy is called |
| `people` | none | Who stands in a commit, for each login |
| `commits` | none | Repositories in which the console may write. `direct: true` lets people commit to the branch that is applied. Otherwise there is a pull request. `credentials` and `key` as in `sources.yaml`; the branch is always the one that is applied |

## /etc/kermanich/accounts.yaml

The accounts of AWS that this installation may use, and how the broker proves who it is. It gives the core only logins that last an hour. `kermanich cloud connect aws` writes this file on every member, so you rarely do it by hand.

While this file is there, `kermanich-broker-aws` and `kermanich-engine-aws` run. Without it they are off. After a change by hand: `systemctl restart kermanich-broker-aws kermanich-engine-aws` on each member. `kermanich doctor` says whether AWS gives us the roles.

```yaml part
aws:
  "123456789012":
    reader: kermanich-prod-reader
    writer: kermanich-prod-writer
    certificate: {region: eu-central-1, alias: kermanich-prod}
```

| Field | Meaning |
|---|---|
| `reader`, `writer` | Two roles: one that can only look, one that can change. The same one twice is refused |

And exactly one proof:

| Field | Meaning |
|---|---|
| `machine: true` | The role of the machine. For members that run in AWS |
| `certificate` | A certificate that the installation gives to the broker for an hour (IAM Roles Anywhere). `region` and `alias` say where the trust anchor and the profile are. For members outside of AWS |
| `token` | A file with a token of an identity provider that AWS trusts (OIDC) |
| `key` | A file with the ID of an access key, a blank and the secret. It may do nothing but take those two roles. The last choice, because it counts until somebody deletes it |
