# Commands

Every command of `kermanich`, which is also installed as `kerm`. This page is made from the program itself, and `kermanich help <command>` shows the same.

With `--json` every command prints data instead of text. Errors go to standard error, also as JSON. What the numbers mean with which a command ends: [Exit codes](exit-codes.md).

| Command | What it does |
|---|---|
| [setup](#kermanich-setup) | Install everything on this empty Debian 13 machine. |
| [backup](#kermanich-backup) | Backups of the installation, encrypted, outside of its machines. |
| [backup-server](#kermanich-backup-server) | A machine outside of the installation that keeps its backups. |
| [release](#kermanich-release) | Releases of kermanich: list them, get one, check one. |
| [upgrade](#kermanich-upgrade) | Go to a new release, one machine after the other. |
| [uninstall](#kermanich-uninstall) | Take kermanich off this machine. |
| [status](#kermanich-status) | What is applied, what waits and what is broken. |
| [doctor](#kermanich-doctor) | Check this machine: services, disks, OpenBao. |
| [cloud](#kermanich-cloud) | Connect accounts of a cloud, and take that back. |
| [import](#kermanich-import) | Write what exists in an account to files. Reads only. |
| [init](#kermanich-init) | Write files to begin with: a service, a database, or AWS. |
| [schema](#kermanich-schema) | Write JSON Schemas, so that an editor completes and checks files. |
| [check](#kermanich-check) | Say what is wrong with files, and what was probably meant. |
| [plan](#kermanich-plan) | Show what local files would change. Changes nothing. |
| [apply](#kermanich-apply) | Apply local files, without Git. |
| [patch](#kermanich-patch) | Change what runs for a while, in an installation for tests. |
| [env](#kermanich-env) | Hold what the disks of a namespace have at one moment, for tests. |
| [sync](#kermanich-sync) | Fetch the repositories now, instead of within 30 seconds. |
| [get](#kermanich-get) | List objects, or show one. |
| [explain](#kermanich-explain) | Describe a kind or one of its fields, such as Service.rollout. |
| [why](#kermanich-why) | Why an object is not ready, and what to do. |
| [history](#kermanich-history) | Who changed an object, and when. |
| [logs](#kermanich-logs) | Output of a program. |
| [connect](#kermanich-connect) | Open a port here that leads to a service or a database. |
| [exec](#kermanich-exec) | Run a command in a copy of a program. |
| [run](#kermanich-run) | Start a job. |
| [secret](#kermanich-secret) | Values that a person supplies. |
| [approve](#kermanich-approve) | Sign that something may be lost, after showing what. |
| [sign](#kermanich-sign) | Sign on the machine with the key, without an installation. |
| [approver](#kermanich-approver) | People who may approve losses. |
| [operations](#kermanich-operations) | What was asked for, what waits and what is held. |
| [cancel](#kermanich-cancel) | End a claim, or an operation that has not begun. |
| [claim](#kermanich-claim) | Hold something for a while: pause, freeze, hold or scale. |
| [rollout](#kermanich-rollout) | Decide about the rollout of a Service. |
| [workflow](#kermanich-workflow) | Start runs of a Workflow or a Promotion, and list them. |
| [answer](#kermanich-answer) | Answer a question of the installation. |
| [undelete](#kermanich-undelete) | Bring back an object that was deleted and can still be undone. |
| [operate](#kermanich-operate) | Start an operation of an object, such as `rotate` of a database. |
| [source](#kermanich-source) | Repositories that this installation trusts. |
| [node](#kermanich-node) | Machines that run copies. |
| [storage](#kermanich-storage) | Storage for volumes that somebody else runs, such as Ceph. |
| [member](#kermanich-member) | Machines that keep the store. |
| [role](#kermanich-role) | Who may do what. |
| [share](#kermanich-share) | Which namespaces may use which names and accounts of clouds. |
| [limit](#kermanich-limit) | How much a namespace may take, with everything below it. |
| [updates](#kermanich-updates) | Security updates of the machines, one after the other. |
| [alert](#kermanich-alert) | What needs a person now, who is told, and whether that works. |
| [identity](#kermanich-identity) | The key that signs what programs show to outsiders. |
| [authority](#kermanich-authority) | Who signs the certificates that no public authority signs. |
| [key](#kermanich-key) | Use kermanich from another machine, with a key. |
| [ci](#kermanich-ci) | Jobs of GitHub Actions or GitLab CI that may plan here. |
| [signin](#kermanich-signin) | Sign in from this computer, with a code at the console. |
| [person](#kermanich-person) | People who come from the sign-in provider, and who it is. |
| [store](#kermanich-store) | Repair the store on this machine, while its core does not run. |
| [ui](#kermanich-ui) | Open the web console: prints a link that works once. |
| [fmt](#kermanich-fmt) | Write files in their canonical form. |
| [id](#kermanich-id) | Print a new permanent ID. |
| [dev](#kermanich-dev) | An installation of your own, in a small VM on this computer. |
| [completion](#kermanich-completion) | Print what completes commands in bash, zsh, fish or PowerShell. |
| [man](#kermanich-man) | Write the man pages into a folder. |

## kermanich setup

Install everything on this empty Debian 13 machine.  It can be repeated. What is there and right already stays as it is.

```text
kermanich setup [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--version <VERSION>` |  | This release and no other, such as 0.3.1. |
| `--mirror <ADDRESS>` |  | Get releases from this address instead, which has `index.txt` and folders such as `v0.3.1`. It need not be trusted: signatures are checked in any case. Or the variable `KERMANICH_MIRROR`. |
| `--unsigned` |  | The programs in --from were built by you, and nobody has signed them. |
| `--from <FROM>` |  | Folder with a release, from `kermanich release get`, or with programs that you built. Without it the release of this program is downloaded. |
| `--installation <INSTALLATION>` |  | Name of a new installation. |
| `--test` |  | A new installation for tests. Only there do patches and test environments exist. This never changes: for production, set up another one. |
| `--source <SOURCES>` |  | Repository to trust, with all of its `targets/`. Can be repeated. |
| `--address <ADDRESS>` |  | Address under which other machines reach this one. Needed for more than one. A new member finds it by itself. |
| `--join <TOKEN>` |  | Token from `kermanich member add` or `kermanich node add`: this machine joins the others, as a member of the store or only to run programs. It shows a code, and is taken in once a person has typed that there. |
| `--kit <KIT>` |  | The keys as a file from `kermanich member kit`, if they are not to go over the network. |
| `--restore <RESTORE>` |  | Bring the installation back from a backup, on this empty machine: s3://\<bucket>/\<prefix> or a folder. Asks for the recovery key. |
| `--backup <BACKUP>` |  | Which backup, from `kermanich backup list`. Without it the newest. |
| `--region <REGION>` | `us-east-1` | Region of the bucket. |
| `--endpoint <ENDPOINT>` |  | Another service that speaks S3: https://\<host>. |
| `--ca <CA>` |  | File with the authority (PEM) that signed the certificate of --endpoint. Then no other one is believed. |
| `--credentials <CREDENTIALS>` |  | File with `aws_access_key_id = …` and `aws_secret_access_key = …`. Without it the role of this machine in AWS counts. |
| `--reader-credentials <READER_CREDENTIALS>` |  | File with a second login for the place, in the same form. Only for a server that keeps hidden backups until their check was good, as `kermanich backup-server` does: with this login the weekly check writes down there that it was. |
| `--store-disk <DEVICE>` |  | Empty disk for the store and OpenBao alone, such as /dev/vdb. It is formatted. Also later, for an installation that is in use: the core is off while its files are copied. |
| `--no-programs` |  | A new machine that only keeps the store. Later: `kermanich node close` and `open`. |
| `--image` |  | Make this machine ready to be an image, for the machines of a NodeGroup: only packages and programs. Nothing runs here, and it gets no name and no keys. |

```text
kermanich setup --installation home --source https://git.example.com/shop.git
kermanich setup --join <token>
kermanich setup --image
```

## kermanich backup

Backups of the installation, encrypted, outside of its machines.  They hold everything that it needs to rise again on empty machines.

### kermanich backup setup

Say where backups go, make the recovery key, and make the first backup. On every member.

```text
kermanich backup setup --to <TO> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--to <TO>` | **required** | s3://\<bucket>/\<prefix>, or a folder on a disk of another machine. |
| `--region <REGION>` | `us-east-1` | Region of the bucket. |
| `--endpoint <ENDPOINT>` |  | Another service that speaks S3: https://\<host>. |
| `--ca <CA>` |  | File with the authority (PEM) that signed the certificate of --endpoint. Then no other one is believed. |
| `--credentials <CREDENTIALS>` |  | File with `aws_access_key_id = …` and `aws_secret_access_key = …`. Without it the role of this machine in AWS counts. |
| `--reader-credentials <READER_CREDENTIALS>` |  | File with a second login for the place, in the same form. Only for a server that keeps hidden backups until their check was good, as `kermanich backup-server` does: with this login the weekly check writes down there that it was. |
| `--same-key` |  | There is a recovery key already: ask for it, instead of making a new one. |
| `--same-disk` |  | Also into a folder on the disk of the installation itself, which is lost with it. |
| `--key-file <KEY_FILE>` |  | Write the new recovery key into this file instead of showing it. Take the file away from here. |

```text
kermanich backup setup --to s3://backups.example.com/home --region eu-north-1
```

### kermanich backup now

Make a backup now. Only the member that leads does it.

```text
kermanich backup now [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--if-changed` |  | Nothing happens when nothing has changed. |

```text
kermanich backup now
```

### kermanich backup list

The backups that exist.

```text
kermanich backup list
```

```text
kermanich backup list
```

### kermanich backup check

Open a backup with the recovery key and restore its store for trial. Changes nothing.  With a volume: the member that leads reads everything that is in the place for it, once. That can take hours, and the place may take money for it.

```text
kermanich backup check [NAME] [options]
```

| Option | Default | Meaning |
|---|---|---|
| `[NAME]` |  | Without it the newest. Or a volume, such as Volume/uploads. |
| `-n, --namespace <NAMESPACE>` |  | Of the volume, such as /shop. Or the variable `KERMANICH_NAMESPACE`. |

```text
kermanich backup check
kermanich backup check Volume/uploads -n /shop
```

### kermanich backup key

Write down everything that brings the files of a volume back without kermanich.  A new folder with the password, and with the lines for the ordinary restic. The first time it asks for a signature, and works for an hour after that. As root on a member. Whoever has the folder can read the backups, so keep it with the recovery key.

```text
kermanich backup key <OBJECT> --to <TO> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<OBJECT>` | **required** | Such as Volume/uploads. |
| `-n, --namespace <NAMESPACE>` |  | Such as /shop. Not needed when the name is unique. Or the variable `KERMANICH_NAMESPACE`. |
| `--to <TO>` | **required** | The new folder. |

```text
kermanich backup key Volume/uploads -n /shop --to /root/uploads-backup
```

### kermanich backup adopt

A namespace was deleted and is there again: it may read the backups of the volumes and databases that it had before.

```text
kermanich backup adopt <NAMESPACE> --why <WHY> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<NAMESPACE>` | **required** | As in /shop. It has to exist. |
| `--old <OLD>` |  | The ID of the old one, if several had this name. Without it they are listed, and nothing happens. |
| `--why <WHY>` | **required** | How you know that they belong to it. |

```text
kermanich backup adopt /shop --why "the same team made it again"
```

### kermanich backup forget-old

The place from before is not read any more: after a restore, or after `backup setup` with another place.  Until then backups of volumes come back from there as well, and nothing is written there. First it says which volumes have backups there. On every member. The backups themselves stay, and so does the file with the login.

```text
kermanich backup forget-old [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--yes` |  | Also when volumes have backups there. Nobody can bring those back from here any more. |

```text
kermanich backup forget-old
```

### kermanich backup release

After a restore: the machines from before are off for good, and work goes on here.

```text
kermanich backup release --why <WHY> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--why <WHY>` | **required** | How you know that they are off. |
| `--dead <DEAD>` |  | The machines that count as dead from now on. Without it they are listed, and nothing happens. |

```text
kermanich backup release --why "both are unplugged" --dead m1,m2
```

## kermanich backup-server

A machine outside of the installation that keeps its backups.

### kermanich backup-server setup

Make this machine a place for backups. It can be repeated.  Installs the Versity S3 Gateway, which speaks S3, with a certificate of its own. It keeps every version of every file, and no login can remove one.

```text
kermanich backup-server setup --name <NAMES> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--at <AT>` | `/srv/backups` | Folder on a local disk that is meant for backups. Without `--disk` it has to be there. |
| `--disk <DISK>` |  | An empty disk, such as /dev/sdb. It gets a file system and is mounted at the folder. One that a backup server has used before keeps everything. |
| `--name <NAMES>` | **required** | How the other machines reach this one, such as backup.example.com. Can be repeated. |
| `--port <PORT>` | `7443` | Where it listens, with TLS. |
| `--from <FROM>` |  | Folder with a release (`kermanich release get --backup-server`), or with the archive of the S3 program. Without it that is downloaded: from our release, or by a program that you built from its makers. |
| `--mirror <ADDRESS>` |  | Get it from this address instead, as for `kermanich setup`. Or the variable `KERMANICH_MIRROR`. |
| `--new-disk` |  | The disk with the backups is lost, and this one is empty. |

```text
kermanich backup-server setup --disk /dev/sdb --name backup.example.com
```

### kermanich backup-server add

Make a folder for one database or one installation, with two logins.

```text
kermanich backup-server add <NAME> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | Small letters, digits and `-`. |
| `--days <DAYS>` | `14` | So many days its backups have to reach back before an old version goes. |
| `--limit <LIMIT>` |  | So much room it may take with all old versions, such as 200Gi. Above it only this login has to stop. |

```text
kermanich backup-server add orders --limit 200Gi --days 14
```

### kermanich backup-server stop

Let a login write nothing more, for example when somebody has stolen it. Reading goes on.

```text
kermanich backup-server stop <NAME>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | As it was given to `add`. |

```text
kermanich backup-server stop orders
```

### kermanich backup-server start

Let a login write again.

```text
kermanich backup-server start <NAME>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | As it was given to `add`. |

```text
kermanich backup-server start orders
```

### kermanich backup-server remove

Remove a folder with all versions and both logins. It is gone after 7 days.  Without `--confirm` it only tells what would go, and who wrote there in the last day. Until it is gone, `backup-server keep` takes it back.

```text
kermanich backup-server remove <NAME> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | As it was given to `add`. |
| `--path <PATH>` |  | Only what lies below this path, such as the backups of one database that is not needed any more. |
| `--confirm <CONFIRM>` |  | What the command named without this. |
| `--now` |  | Gone at once, for whoever needs the room. Nothing brings it back. |

```text
kermanich backup-server remove orders
kermanich backup-server remove orders --confirm orders
```

### kermanich backup-server keep

Take a removal back.

```text
kermanich backup-server keep <NAME> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | As it was given to `add`. |
| `--path <PATH>` |  | As it was given to `remove`. |

```text
kermanich backup-server keep orders
```

### kermanich backup-server login

Give a login a new secret and write it into a pipe. The one before ends.

```text
kermanich backup-server login <NAME> <WHICH>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | As it was given to `add`. |
| `<WHICH>` | **required** | Which of both logins. One of `write`, `read`. |

```text
kermanich backup-server login orders write
```

### kermanich backup-server status

How full the disk is, and what was removed.

```text
kermanich backup-server status
```

```text
kermanich backup-server status
```

### kermanich backup-server clean

Look at everything now and remove versions that nobody needs. A timer does it every day.

```text
kermanich backup-server clean
```

```text
kermanich backup-server clean
```

## kermanich release

Releases of kermanich: list them, get one, check one.  One that was fetched here installs machines that have no internet.

### kermanich release list

Which releases there are, and which were taken back.

```text
kermanich release list [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--mirror <ADDRESS>` |  | Address of a copy of the releases, instead of the one at GitHub. Or the variable `KERMANICH_MIRROR`. |

```text
kermanich release list
```

### kermanich release get

Download a release and check it, for machines without internet: `setup --from` and `upgrade --from` take the folder.

```text
kermanich release get [VERSION] --to <TO> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `[VERSION]` |  | Such as 0.3.1. Without it the newest. |
| `--for <KIND>` |  | Kind of machine: linux-amd64 or linux-arm64. Can be repeated. Without it both. One of `linux-amd64`, `linux-arm64`. |
| `--to <TO>` | **required** | Folder in which a folder `v<version>` is made. |
| `--cli <KIND>` |  | Also the command line alone, for this kind: linux-amd64, linux-arm64, macos-amd64 or macos-arm64. Can be repeated. |
| `--backup-server` |  | Also the S3 server that `kermanich backup-server setup` installs, for the same kinds of machines. |
| `--mirror <ADDRESS>` |  | Address of a copy of the releases, instead of the one at GitHub. Or the variable `KERMANICH_MIRROR`. |
| `--registry <ADDRESS>` |  | Fetch the image of the proxy (Envoy) here instead of Docker Hub, such as registry.example.com/docker-hub. It need not be trusted: every part is checked. One that wants a login does not work yet (planned). Or the variable `KERMANICH_REGISTRY`. |

```text
kermanich release get --to releases
kermanich release get 0.2.0 --for linux-amd64 --to releases
kermanich release get --to releases --registry registry.example.com/docker-hub
```

### kermanich release check

Check the signature of a release in a folder, and every file of it that lies there.

```text
kermanich release check <FOLDER>
```

| Option | Default | Meaning |
|---|---|---|
| `<FOLDER>` | **required** | A folder that `release get` has made. |

```text
kermanich release check releases/v0.2.0
```

## kermanich upgrade

Go to a new release, one machine after the other.  Replaces the programs of all machines. Until `finish` there is a way back.

```text
kermanich upgrade [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--from <FROM>` |  | Folder with the new release, from `kermanich release get`. Without it the next release is downloaded. For programs that you built: the folder with them, once for each kind of processor. |
| `--version <VERSION>` |  | This release and no other, such as 0.3.1. |
| `--mirror <ADDRESS>` |  | Get releases from this address instead, which has `index.txt` and folders such as `v0.3.1`. It need not be trusted: signatures are checked in any case. Or the variable `KERMANICH_MIRROR`. |
| `--unsigned` |  | The programs in --from were built by you, and nobody has signed them. |
| `--check` |  | Only say whether there is something newer, and whether this release was taken back. |
| `--without-backup <REASON>` |  | Go on without a good backup of the installation. The reason goes into the audit log. |
| `--plan` |  | Only show what would be done. |
| `--yes` |  | Do not ask. |
| `--ssh <SSH>` | `ssh` | Program and options that reach a machine. |
| `--user <USER>` | `root` | User on the other machines: root, or one that may use `sudo` without a password. |
| `--at <NAME=HOST>` |  | Where SSH finds a machine, if not at the address that the cluster knows. Can be repeated. |
| `--without <NAME>` |  | Leave out a machine that is off. It has to be upgraded or removed before `finish`. Can be repeated. |
| `--patience <SECONDS>` | `300` | How long a machine may take to become well again. |

```text
kermanich upgrade --from release --plan
kermanich upgrade --from release
```

### kermanich upgrade back

Bring the programs from before the last upgrade back. Possible until `finish`.

```text
kermanich upgrade back
```

```text
kermanich upgrade back
```

### kermanich upgrade finish

Allow the new programs to write what those from before cannot read. This ends the way back.

```text
kermanich upgrade finish
```

```text
kermanich upgrade finish
```

### kermanich upgrade pack

For whoever makes a release: write `manifest.json` for the programs in this folder.

```text
kermanich upgrade pack <FOLDER>
```

| Option | Default | Meaning |
|---|---|---|
| `<FOLDER>` | **required** | The folder with the programs. |

```text
kermanich upgrade pack release
```

## kermanich uninstall

Take kermanich off this machine.  Says first what goes and what stays, and refuses while the installation still counts on the machine or volumes lie on it.

```text
kermanich uninstall [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--plan` |  | Say what would be removed and what would stay, and do nothing. |
| `--last-machine` |  | Nobody can tell whether other machines belong to this installation, and you know that there are none. |
| `--with-store` |  | On the last machine: also the store, all secrets and their keys. Needs the signature of an approver. |
| `--content <CONTENT>` |  | What was signed, as `--with-store` alone has printed it. The signature comes from standard input or from `--signature`. |
| `--signature <SIGNATURE>` |  | File with the signature that `kermanich sign` has printed. |
| `--yes` |  | Do not ask before it begins. |

```text
kermanich uninstall --plan
kermanich uninstall
```

## kermanich status

What is applied, what waits and what is broken.

```text
kermanich status [CLOUD]
```

| Option | Default | Meaning |
|---|---|---|
| `[CLOUD]` |  | `aws`: calls, waiting times and changes made outside, by account. |

```text
kermanich status
kermanich status --json
kermanich status aws
```

## kermanich doctor

Check this machine: services, disks, OpenBao.

```text
kermanich doctor [CLOUD] [options]
```

| Option | Default | Meaning |
|---|---|---|
| `[CLOUD]` |  | `aws`: check the roles instead, and say which rights they lack. |
| `--account <ACCOUNT>` |  | Only this account, also when no target names it yet. |
| `--region <REGION>` |  | Such as eu-central-1. |

```text
kermanich doctor
kermanich doctor aws
```

## kermanich cloud

Connect accounts of a cloud, and take that back.

### kermanich cloud start

The first machines in an empty account: writes a CloudFormation file with a network and one or three bare machines, and the command with which a person applies it. Runs anywhere, also on a laptop.

```text
kermanich cloud start <CLOUD> --installation <INSTALLATION> --region <REGION> --ssh-key <FILE> --ssh-from <ADDRESSES> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<CLOUD>` | **required** | `aws`. |
| `--installation <INSTALLATION>` | **required** | Name of the installation, such as `prod`. |
| `--region <REGION>` | **required** | Such as eu-central-1. |
| `--members <MEMBERS>` | `3` | 1 or 3. Three survive the loss of a zone. One can become three later. |
| `--machine <MACHINE>` | `t4g.medium` | Type of the machines, such as `t4g.medium` or `m7i.large`. It has to fit `--processor`. |
| `--processor <PROCESSOR>` | `arm64` | Processor of the machines, arm64 or amd64. One of `arm64`, `amd64`. |
| `--ssh-key <FILE>` | **required** | File with your public key for SSH. |
| `--ssh-from <ADDRESSES>` | **required** | From where SSH is allowed, such as `192.0.2.7/32`. |
| `--trial` |  | Cheap spot machines that AWS can stop at any time. Not for data that you need. |
| `--file <FILE>` |  | Where to write the file. |

```text
kermanich cloud start aws --installation prod --region eu-central-1 --ssh-key ~/.ssh/id_ed25519.pub --ssh-from 192.0.2.7/32
```

### kermanich cloud connect

Connect an account: writes the file with the rights that a person applies there, and tells every member. Reading only, until you say `--write`. Can be repeated, also to change the rights.

```text
kermanich cloud connect <CLOUD> --account <ACCOUNT> --region <REGION> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<CLOUD>` | **required** | `aws`. |
| `--account <ACCOUNT>` | **required** | Its number, 12 digits. |
| `--region <REGION>` | **required** | Where the file is applied. The rights count in all regions. |
| `--write` |  | Also allow to change things. |
| `--from <FOLDER>` |  | Folder with files whose types need rights too, such as targets/prod. Can be repeated. |
| `--also <SERVICE>` |  | Service, such as `dynamodb`, that roles made by kermanich may use. Can be repeated. |
| `--take-over` |  | While machines and disks that exist are taken over: the writer may mark every one of the account as ours. |
| `--proof <PROOF>` |  | How the members prove who they are. Without it: `machine` if all of them run in AWS, otherwise `certificate`. One of `machine`, `certificate`. |
| `--file <FILE>` |  | Where to write the file with the rights. |
| `--plan` |  | Only show what would be done. |
| `--yes` |  | Do not ask. |
| `--ssh <SSH>` | `ssh` | Program and options that reach a machine. |
| `--user <USER>` | `root` | User on the other machines: root, or one that may use `sudo` without a password. |
| `--at <NAME=HOST>` |  | Where SSH finds a machine, if not at the address that the cluster knows. Can be repeated. |
| `--without <NAME>` |  | Leave out a machine that is off. It has to be upgraded or removed before `finish`. Can be repeated. |
| `--patience <SECONDS>` | `300` | How long a machine may take to become well again. |

```text
kermanich cloud connect aws --account 123456789012 --region eu-central-1
kermanich cloud connect aws --account 123456789012 --region eu-central-1 --write --from targets/prod
```

### kermanich cloud disconnect

Forget an account on every member, and say how its rights are taken back. Deletes nothing in it.

```text
kermanich cloud disconnect <CLOUD> --account <ACCOUNT> --region <REGION> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<CLOUD>` | **required** | `aws`. |
| `--account <ACCOUNT>` | **required** | The number of the account. |
| `--region <REGION>` | **required** | Where the file with the rights was applied. |
| `--plan` |  | Only show what would be done. |
| `--yes` |  | Do not ask. |
| `--ssh <SSH>` | `ssh` | Program and options that reach a machine. |
| `--user <USER>` | `root` | User on the other machines: root, or one that may use `sudo` without a password. |
| `--at <NAME=HOST>` |  | Where SSH finds a machine, if not at the address that the cluster knows. Can be repeated. |
| `--without <NAME>` |  | Leave out a machine that is off. It has to be upgraded or removed before `finish`. Can be repeated. |
| `--patience <SECONDS>` | `300` | How long a machine may take to become well again. |

```text
kermanich cloud disconnect aws --account 123456789012 --region eu-central-1
```

### kermanich cloud left

What kermanich has made in an account and is still there. Before you leave it, and after.  Exit code: 0 nothing is left, 2 something is there, 1 an error, and then nobody knows.

```text
kermanich cloud left <CLOUD> --account <ACCOUNT> --region <REGION>
```

| Option | Default | Meaning |
|---|---|---|
| `<CLOUD>` | **required** | `aws`. |
| `--account <ACCOUNT>` | **required** | The number of the account. |
| `--region <REGION>` | **required** | Such as eu-central-1. |

```text
kermanich cloud left aws --account 123456789012 --region eu-central-1
```

### kermanich cloud price

What the files of a target would cost a month, against what is there now. Makes nothing.

```text
kermanich cloud price <FOLDER>
```

| Option | Default | Meaning |
|---|---|---|
| `<FOLDER>` | **required** | Folder of a target with an account, such as targets/prod. |

```text
kermanich cloud price targets/prod
```

### kermanich cloud costs

What the connected accounts have cost, by day and by service.

```text
kermanich cloud costs [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--days <DAYS>` | `7` | How many full days, at most 90. Today is never among them: AWS needs up to a day. |

```text
kermanich cloud costs --days 7
```

## kermanich import

Write what exists in an account to files. Reads only.

```text
kermanich import <CLOUD> --account <ACCOUNT> --region <REGION> --to <TO> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<CLOUD>` | **required** | `aws`. |
| `--account <ACCOUNT>` | **required** | The number of the account. |
| `--region <REGION>` | **required** | Such as eu-central-1. |
| `--to <TO>` | **required** | New folder, such as targets/aws-test. |
| `--kind <KINDS>` |  | Only this kind, such as AWS::S3::Bucket. Can be repeated. |
| `--terraform <TERRAFORM>` |  | Only what Terraform has made: a file with the output of `terraform show -json`, or `-` for the input. Also writes a script that takes these things out of the state of Terraform, and the way back. |

```text
kermanich import aws --account 123456789012 --region eu-north-1 --to targets/aws
kermanich import aws --account 123456789012 --region eu-north-1 --to targets/shop --terraform state.json
```

## kermanich init

Write files to begin with: a service, a database, or AWS.  Asks what it needs to know, unless the options say it. Writes over nothing.

```text
kermanich init [FOLDER] [options]
```

| Option | Default | Meaning |
|---|---|---|
| `[FOLDER]` | `.` | Folder of the repository. It is made when it is not there. |
| `--starter <STARTER>` |  | What to begin with. One of `service`, `database`, `aws`. |
| `--installation <INSTALLATION>` |  | Name of the installation, as `kermanich status` shows it. |
| `--name <NAME>` |  | Name of the service. Its namespace is called the same. |
| `--host <HOST>` |  | Name that callers from outside use, such as shop.example.com. |
| `--image <IMAGE>` |  | What the service runs, with its digest. It has to listen on port 8080 and to answer /health. Without it: a small program that comes with kermanich. |
| `--account <ACCOUNT>` |  | Number of the account of AWS. |
| `--region <REGION>` |  | Region of AWS, such as eu-north-1. |

```text
kermanich init shop --starter service --name shop --host shop.example.com
kermanich init shop --starter database --name shop
```

## kermanich schema

Write JSON Schemas, so that an editor completes and checks files.

```text
kermanich schema [FOLDER] [options]
```

| Option | Default | Meaning |
|---|---|---|
| `[FOLDER]` | `.` | Folder of the repository. |
| `--kind <KINDS>` |  | Also this kind of a cloud, such as AWS::S3::Bucket. Those in the files are there without it. |
| `--check` |  | Write nothing. Exit code 1: the files are missing or from another release. |
| `--print <KIND>` |  | Print the schema of one kind, or of Target, Namespace or Package, and write nothing. |

```text
kermanich schema
kermanich schema --check
kermanich schema --print Service
```

## kermanich check

Say what is wrong with files, and what was probably meant.  Needs no installation, and says what only one could check. Exit code: 0 no mistakes, 1 mistakes.

```text
kermanich check [FOLDERS] [options]
```

| Option | Default | Meaning |
|---|---|---|
| `[FOLDERS]` | `.` | A target, a package, one file, or a whole repository. |
| `--strict` |  | Warnings count as mistakes. |
| `--format <FORMAT>` |  | Without it: `github` inside of GitHub Actions, otherwise `text`. One of `text`, `json`, `sarif`, `github`, `junit`. |
| `--output <FILE>` |  | Write the report there, and the text for people to standard output. |

```text
kermanich check
kermanich check targets/dev
kermanich check --strict --format sarif --output check.sarif
```

## kermanich plan

Show what local files would change. Changes nothing.  Exit code: 0 nothing, 2 changes, 3 a person is needed, 1 an error.

```text
kermanich plan <FOLDER> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<FOLDER>` | **required** | Folders of targets, such as targets/dev. |
| `--format <FORMAT>` | `text` | How to write it down. One of `text`, `json`, `markdown`, `junit`. |
| `--output <OUTPUT>` |  | Write it into this file instead. |
| `--counts` |  | With `markdown` and `junit`: only kinds and numbers, no names. For repositories that everybody can read. |
| `--commit <COMMIT>` | `` | With `markdown`: the commit that the files are from. |

```text
kermanich plan targets/dev
kermanich plan targets/dev --json
kermanich plan targets/dev targets/live --format markdown
```

## kermanich apply

Apply local files, without Git.  Exit code: 0 applied, 3 a person is needed for a part of it, 1 an error.

```text
kermanich apply <FOLDER> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<FOLDER>` | **required** | The target, such as targets/dev. |
| `--expect <EXPECT>` |  | Hash of the plan that was looked at. Anything worse than it stops. |

```text
kermanich apply targets/dev
kermanich apply targets/dev --expect 3f2a77ab
```

## kermanich patch

Change what runs for a while, in an installation for tests.  Nothing of it goes to Git, and new commits of the target wait until the last patch has ended. Exit code: as for `plan` and `apply`.

```text
kermanich patch [OBJECT] [PATH=VALUE] [options]
```

| Option | Default | Meaning |
|---|---|---|
| `[OBJECT]` |  | Such as Service/shop. |
| `[PATH=VALUE]` |  | Fields as `kermanich get -o yaml` shows them, such as copies=3. `image`, `command`, `args` and `env` are those of the main container. Nothing after the `=` takes the field away. |
| `--from <FOLDER>` |  | Instead: everything in which the files of this target differ from what runs. |
| `-n, --namespace <NAMESPACE>` |  | Namespace, such as /shop. Not needed when the name is unique. With --from: the environment that gets the change, and not the target itself. Or the variable `KERMANICH_NAMESPACE`. |
| `--for <TIME>` |  | How long it stays, such as 30m. Default: 2h, at most 7d. |
| `--wait <TIME>` | `10m` | How long to wait until the changed programs serve and the old ones are gone. 0: not at all. |
| `--plan` |  | Only show what it would change. |

```text
kermanich patch Service/shop copies=3 --for 30m
kermanich patch Service/shop env.LOG_LEVEL=debug --plan
kermanich patch --from targets/dev
kermanich patch --from targets/dev --namespace /test/shop-3
```

### kermanich patch list

What lies over which target, by whom and until when.

```text
kermanich patch list [options]
```

| Option | Default | Meaning |
|---|---|---|
| `-n, --namespace <NAMESPACE>` |  | Such as /shop. Or the variable `KERMANICH_NAMESPACE`. |

```text
kermanich patch list
kermanich patch list --json
```

### kermanich patch drop

Take a patch away, or all of a target. What Git says runs again.

```text
kermanich patch drop [NUMBER] [options]
```

| Option | Default | Meaning |
|---|---|---|
| `[NUMBER]` |  | From `kermanich patch list`. Without it: all. |
| `-n, --namespace <NAMESPACE>` |  | Not needed as long as only one target has patches. Or the variable `KERMANICH_NAMESPACE`. |
| `--wait <TIME>` | `10m` | How long to wait until what the files say serves again. 0: not at all. |
| `--plan` |  | Only show what it would change. |

```text
kermanich patch drop
kermanich patch drop 3 --namespace /shop
```

## kermanich env

Hold what the disks of a namespace have at one moment, for tests.

### kermanich env capture

Hold what the disks of a namespace have at one moment.  All programs there stop, those that use something before what they use, and start again as soon as the copies are made. The command waits for that. If it is broken off, the capture goes on. Exit code: 0 it is there, 1 it was given up; with `--plan` 2, because there is something to do.

```text
kermanich env capture <NAMESPACE> --name <NAME> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<NAMESPACE>` | **required** | Such as /test/shop. The namespaces below it belong to it. |
| `--name <NAME>` | **required** | Name of the machine. |
| `--without <OBJECT>` |  | Leave the data of this one out, such as Volume/photos. Can be repeated. |
| `--plan` |  | Only show what it would hold, and what stops for it. |

```text
kermanich env capture /test/shop --name seeded --plan
kermanich env capture /test/shop --name seeded --without Volume/photos
```

### kermanich env captures

The captures, how far they are and what they hold.

```text
kermanich env captures [options]
```

| Option | Default | Meaning |
|---|---|---|
| `-n, --namespace <NAMESPACE>` |  | Such as /shop. Or the variable `KERMANICH_NAMESPACE`. |

```text
kermanich env captures
kermanich env captures --json
```

### kermanich env drop

Delete a capture, or an environment that somebody kept. The disks go only with a signature.

```text
kermanich env drop <NAME> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | Of a capture, from `kermanich env captures`. Or the path of a kept environment, such as /test/shop-3. |
| `-n, --namespace <NAMESPACE>` |  | Of the capture. Or the variable `KERMANICH_NAMESPACE`. |

```text
kermanich env drop seeded --namespace /test/shop
kermanich env drop /test/shop-3
```

### kermanich env take

Get an environment for yourself. Prints its namespace, and nothing else.  If none is free, it waits. Whoever has the fewest is next, then whoever has waited longest.

```text
kermanich env take <POOL> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<POOL>` | **required** | Name of the pool. |
| `-n, --namespace <NAMESPACE>` |  | Of the pool. Not needed when the name is unique. Or the variable `KERMANICH_NAMESPACE`. |
| `--for <TIME>` |  | How long you have it, such as 30m. Default: 1h, or the longest time of the pool. |
| `--wait <TIME>` | `10m` | How long to wait for a free one. 0: not at all. |

```text
kermanich env take shop
kermanich env take shop --for 30m --wait 0
```

### kermanich env run

Run a command with an environment of its own, and give it back whatever happens.  The command finds the environment in KERMANICH_ENV and KERMANICH_NAMESPACE, so `kermanich` in it needs no namespace. Its exit code is that of this command. It is given back also after Ctrl-C, and 10 minutes after this computer was lost.

```text
kermanich env run <POOL> <COMMAND> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<POOL>` | **required** | Name of the pool. |
| `-n, --namespace <NAMESPACE>` |  | Of the pool. Not needed when the name is unique. Or the variable `KERMANICH_NAMESPACE`. |
| `--patch <OBJECT:PATH=VALUE>` |  | Lay a change over it first, such as Service/payments:image=ghcr.io/acme/payments@sha256:…. Can be repeated. |
| `--connect <OBJECT>` |  | Lead a free port of this computer to an object there, such as Service/web, or Service/web:8080 if it has several ports. The command finds host and port in KERMANICH_SERVICE_WEB. Can be repeated. |
| `--wait <TIME>` | `10m` | How long to wait for a free environment, and for the changes to serve. 0: not at all. |
| `<COMMAND>` | **required** | The command and its arguments. |

```text
kermanich env run shop --connect Service/web -- npm test
kermanich env run shop --patch Service/web:copies=2 -- ./test.sh
```

### kermanich env give

Give an environment back. Everything that was done in it goes.

```text
kermanich env give <ENVIRONMENT>
```

| Option | Default | Meaning |
|---|---|---|
| `<ENVIRONMENT>` | **required** | Its namespace, such as /test/shop-3. Or the variable `KERMANICH_ENV`. |

```text
kermanich env give /test/shop-3
```

### kermanich env renew

Have it for longer, counted from now.

```text
kermanich env renew <ENVIRONMENT> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<ENVIRONMENT>` | **required** | Its namespace, such as /test/shop-3. Or the variable `KERMANICH_ENV`. |
| `--for <TIME>` |  | Default: 1h. Never more in all than the longest time of the pool. |

```text
kermanich env renew /test/shop-3 --for 1h
```

### kermanich env reset

Back to how it was when you took it: disks, files and patches. You keep it.

```text
kermanich env reset <ENVIRONMENT> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<ENVIRONMENT>` | **required** | Its namespace, such as /test/shop-3. Or the variable `KERMANICH_ENV`. |
| `--wait <TIME>` | `10m` | How long to wait until it can be used again. 0: not at all. |

```text
kermanich env reset /test/shop-3
```

### kermanich env keep

Take it out of the pool for ever, for example to look at a fault. From then on deleting its data needs a signature.

```text
kermanich env keep <ENVIRONMENT> --why <WHY>
```

| Option | Default | Meaning |
|---|---|---|
| `<ENVIRONMENT>` | **required** | Its namespace, such as /test/shop-3. Or the variable `KERMANICH_ENV`. |
| `--why <WHY>` | **required** | The reason, for whoever reads the history later. |

```text
kermanich env keep /test/shop-3 --why "bug 812"
```

### kermanich env list

The pools with their environments, who has them and until when.

```text
kermanich env list [options]
```

| Option | Default | Meaning |
|---|---|---|
| `-n, --namespace <NAMESPACE>` |  | Only below this one. Or the variable `KERMANICH_NAMESPACE`. |

```text
kermanich env list
kermanich env list --json
```

## kermanich sync

Fetch the repositories now, instead of within 30 seconds.

```text
kermanich sync [TARGET]
```

| Option | Default | Meaning |
|---|---|---|
| `[TARGET]` |  | Only this one, such as targets/dev. Without it: all. |

```text
kermanich sync
kermanich sync targets/dev
```

## kermanich get

List objects, or show one.

```text
kermanich get [WHAT] [options]
```

| Option | Default | Meaning |
|---|---|---|
| `[WHAT]` |  | A kind such as Service, or Service/shop. Nothing lists everything. |
| `-n, --namespace <NAMESPACE>` |  | Such as /shop. Or the variable `KERMANICH_NAMESPACE`. |
| `-o, --output <OUTPUT>` |  | Everything about it in this form, instead of a table. One of `yaml`, `json`. |

```text
kermanich get
kermanich get Service
kermanich get Service/shop
kermanich get Service/shop -o yaml
```

## kermanich explain

Describe a kind or one of its fields, such as Service.rollout.  Without a name: all kinds. Needs no installation.

```text
kermanich explain [PATH]
```

| Option | Default | Meaning |
|---|---|---|
| `[PATH]` |  | A kind or a field, such as Service or Service.spec.copies. Without it: all kinds. |

```text
kermanich explain
kermanich explain Service
kermanich explain Service.rollout
```

## kermanich why

Why an object is not ready, and what to do.

```text
kermanich why <OBJECT> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<OBJECT>` | **required** | Such as Service/shop. |
| `-n, --namespace <NAMESPACE>` |  | Namespace, such as /shop. Not needed when the name is unique. Or the variable `KERMANICH_NAMESPACE`. |
| `--to <TO>` |  | Instead: whether it may connect to this one, such as Service/shop. |

```text
kermanich why Service/shop
kermanich why Service/shop --to Postgres/shop
```

## kermanich history

Who changed an object, and when.

```text
kermanich history <OBJECT> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<OBJECT>` | **required** | Such as Service/shop. |
| `-n, --namespace <NAMESPACE>` |  | Namespace, such as /shop. Not needed when the name is unique. Or the variable `KERMANICH_NAMESPACE`. |
| `--limit <LIMIT>` | `50` | So many entries, the newest. |

```text
kermanich history Service/shop
```

## kermanich logs

Output of a program.

```text
kermanich logs <OBJECT> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<OBJECT>` | **required** | Such as Service/shop. |
| `-n, --namespace <NAMESPACE>` |  | Namespace, such as /shop. Not needed when the name is unique. Or the variable `KERMANICH_NAMESPACE`. |
| `-c, --container <CONTAINER>` |  | Container of the copy, if it has several. |
| `--tail <TAIL>` | `100` | So many of the last lines of each copy. |
| `-f, --follow` |  | Go on with new lines until Ctrl-C, also of copies that start later. |
| `--copy <COPY>` |  | ID of one copy, from `kermanich get`. |
| `--one` |  | Only one copy: the one that has a problem, or the newest. |
| `--times` |  | With the time of each line. Not together with --copy or --one. |

```text
kermanich logs Service/shop
kermanich logs Service/shop --follow
```

## kermanich connect

Open a port here that leads to a service or a database.  Every connection goes over the core to a copy that works, so nothing is opened to the network. It needs the role `operator`, and the history of the object says who did it. A program still asks for its password.

```text
kermanich connect <OBJECT> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<OBJECT>` | **required** | Such as Service/shop. |
| `-n, --namespace <NAMESPACE>` |  | Namespace, such as /shop. Not needed when the name is unique. Or the variable `KERMANICH_NAMESPACE`. |
| `--port <PORT>` |  | Port of the object. Needed only if it has several. |
| `--local <PORT>` |  | Port on this computer. Default: the same number, or a free one. |
| `--socket <FILE>` |  | A socket in the file system instead of a port. Only you can open it, and a port is open to every user of this computer. |
| `--for <TIME>` | `8h` | It ends after this time, such as 30m or 8h. At most 12h. |

```text
kermanich connect Postgres/shop
kermanich connect Service/shop --port 80 --local 8080 --for 1h
```

## kermanich exec

Run a command in a copy of a program.

```text
kermanich exec <OBJECT> <COMMAND> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<OBJECT>` | **required** | Such as Service/shop. |
| `-n, --namespace <NAMESPACE>` |  | Namespace, such as /shop. Not needed when the name is unique. Or the variable `KERMANICH_NAMESPACE`. |
| `-c, --container <CONTAINER>` |  | Container of the copy, if it has several. |
| `--copy <COPY>` |  | ID of one copy, from `kermanich get`. Without it: one that works. |
| `-t, --terminal` |  | Run it on a terminal, as in `exec -it Service/shop -- sh`. |
| `-i, --input` |  | Send standard input to the command. |
| `<COMMAND>` | **required** | The command and its words, after `--`. |

```text
kermanich exec Service/shop -- ls /
kermanich exec -it Service/shop -- sh
```

## kermanich run

Start a job.

```text
kermanich run <OBJECT> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<OBJECT>` | **required** | Such as Service/shop. |
| `-n, --namespace <NAMESPACE>` |  | Namespace, such as /shop. Not needed when the name is unique. Or the variable `KERMANICH_NAMESPACE`. |
| `--set <KEY=VALUE>` |  | A parameter of the job. Can be repeated. |

```text
kermanich run Job/report --set day=2027-01-31
```

## kermanich secret

Values that a person supplies.

### kermanich secret set

Store a new version. Values are typed at a hidden prompt, or one comes from standard input, or each from a file.

```text
kermanich secret set <OBJECT> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<OBJECT>` | **required** | Such as Service/shop. |
| `-n, --namespace <NAMESPACE>` |  | Namespace, such as /shop. Not needed when the name is unique. Or the variable `KERMANICH_NAMESPACE`. |
| `--key <KEYS>` |  | Name of a value in the Secret. Can be repeated. |
| `--file <KEY=PATH>` |  | The value of a key is this file, such as tls.crt=shop.crt. More than one is possible. |
| `--map` |  | Standard input is one JSON object with a text for each key, as `backup-server login` writes it. |
| `--exact` |  | Keep a line break at the end of the input. |

```text
kermanich secret set Secret/shop --key password
kermanich secret set Secret/shop --key password < password.txt
kermanich secret set Secret/shop-tls --file tls.crt=shop.crt --file tls.key=shop.key
```

## kermanich approve

Sign that something may be lost, after showing what.

```text
kermanich approve [OPERATIONS] [options]
```

| Option | Default | Meaning |
|---|---|---|
| `[OPERATIONS]` |  | IDs from `kermanich operations`. |
| `--plan <PLAN>` |  | Everything that waits with this plan, with one signature. `kermanich status` shows the plan. |
| `-k, --key <KEY>` |  | Key to sign with. A `.pub` file uses the key in ssh-agent. Default: ~/.ssh/id_ed25519_sk. |
| `--print` |  | Print what has to be signed, for `kermanich sign` on the machine with the key. |
| `--content <CONTENT>` |  | What was signed elsewhere, as `--print` gave it. The signature comes from standard input. |
| `--yes` |  | Do not ask before signing. |

```text
kermanich approve op-7f3a
```

## kermanich sign

Sign on the machine with the key, without an installation.  Prints the signature. `kermanich approve` takes it on the other machine.

```text
kermanich sign <CONTENT> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<CONTENT>` | **required** | What `kermanich approve --print` or the web console gave. |
| `-k, --key <KEY>` |  | Your key. Without it: ~/.ssh/id_ed25519_sk. |
| `--yes` |  | Do not ask. |

```text
kermanich sign <content>
```

## kermanich approver

People who may approve losses.

### kermanich approver list

Everybody who may approve losses, and where.

```text
kermanich approver list
```

```text
kermanich approver list
```

### kermanich approver add

Let somebody approve losses. The first one needs root, later ones need signatures.

```text
kermanich approver add <NAME> <KEY> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | How the approver is called here. |
| `<KEY>` | **required** | Their public key, such as id_ed25519_sk.pub. |
| `-n, --namespace <NAMESPACES>` |  | Where they may approve. Can be repeated. Default: everywhere. |
| `--software` |  | Accept a key that is only a file. Whoever copies the file can sign. |

```text
kermanich approver add kim id_ed25519_sk.pub
kermanich approver add kim id_ed25519_sk.pub -n /shop
```

### kermanich approver remove

They approve nothing any more. Needs signatures, like `add`.

```text
kermanich approver remove <NAME>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | How the approver is called here. |

```text
kermanich approver remove kim
```

## kermanich operations

What was asked for, what waits and what is held.

```text
kermanich operations [ID] [options]
```

| Option | Default | Meaning |
|---|---|---|
| `[ID]` |  | Only this one, with everything about it. |
| `--all` |  | Also those that are over. |

```text
kermanich operations
kermanich operations --all
```

## kermanich cancel

End a claim, or an operation that has not begun.

```text
kermanich cancel <ID>
```

| Option | Default | Meaning |
|---|---|---|
| `<ID>` | **required** | From `kermanich operations`. |

```text
kermanich cancel op-7f3a
```

## kermanich claim

Hold something for a while: pause, freeze, hold or scale.

```text
kermanich claim <KIND> <OBJECT> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<KIND>` | **required** | What to hold on to. One of `pause`, `freeze`, `hold`, `scale`. |
| `<OBJECT>` | **required** | Such as Service/shop. |
| `-n, --namespace <NAMESPACE>` |  | Namespace, such as /shop. Not needed when the name is unique. Or the variable `KERMANICH_NAMESPACE`. |
| `--copies <COPIES>` | `0` | For `scale`: at least this many copies. |
| `--for <TIME>` |  | Such as 2h. Default: 24h, at most 7d. |
| `--reason <REASON>` | `` | The reason, for whoever reads the history later. |

```text
kermanich claim pause Service/shop --for 2h --reason "looking at it"
kermanich claim scale Service/shop --copies 10 --for 8h
```

## kermanich rollout

Decide about the rollout of a Service.

### kermanich rollout back

Back to the version before, now.

```text
kermanich rollout back <OBJECT> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<OBJECT>` | **required** | Such as Service/shop. |
| `-n, --namespace <NAMESPACE>` |  | Namespace, such as /shop. Not needed when the name is unique. Or the variable `KERMANICH_NAMESPACE`. |
| `--reason <REASON>` | `` | The reason, for whoever reads the history later. |

```text
kermanich rollout back Service/shop --reason "orders fail"
```

### kermanich rollout retry

Try a rejected version again.

```text
kermanich rollout retry <OBJECT> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<OBJECT>` | **required** | Such as Service/shop. |
| `-n, --namespace <NAMESPACE>` |  | Namespace, such as /shop. Not needed when the name is unique. Or the variable `KERMANICH_NAMESPACE`. |
| `--reason <REASON>` | `` | The reason, for whoever reads the history later. |

```text
kermanich rollout retry Service/shop
```

### kermanich rollout skip

Go on although the numbers are missing or bad.

```text
kermanich rollout skip <OBJECT> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<OBJECT>` | **required** | Such as Service/shop. |
| `-n, --namespace <NAMESPACE>` |  | Namespace, such as /shop. Not needed when the name is unique. Or the variable `KERMANICH_NAMESPACE`. |
| `--reason <REASON>` | `` | The reason, for whoever reads the history later. |

```text
kermanich rollout skip Service/shop --reason "nobody calls it at night"
```

## kermanich workflow

Start runs of a Workflow or a Promotion, and list them.

### kermanich workflow run

Start a run: kermanich workflow run Workflow/release --set version=1.2, or of a Promotion.

```text
kermanich workflow run <OBJECT> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<OBJECT>` | **required** | Such as Service/shop. |
| `-n, --namespace <NAMESPACE>` |  | Namespace, such as /shop. Not needed when the name is unique. Or the variable `KERMANICH_NAMESPACE`. |
| `--set <KEY=VALUE>` |  | A parameter of the run. Can be repeated. |

```text
kermanich workflow run Workflow/release --set version=1.2
```

### kermanich workflow runs

Runs of one Workflow or Promotion, or of all.

```text
kermanich workflow runs [OBJECT] [options]
```

| Option | Default | Meaning |
|---|---|---|
| `[OBJECT]` |  | Such as Workflow/release. Without it: of all. |
| `-n, --namespace <NAMESPACE>` |  | Such as /shop. Or the variable `KERMANICH_NAMESPACE`. |

```text
kermanich workflow runs
kermanich workflow runs Workflow/release
```

## kermanich answer

Answer a question of the installation.  Without a choice it shows the question.

```text
kermanich answer <QUESTION> [CHOICE]
```

| Option | Default | Meaning |
|---|---|---|
| `<QUESTION>` | **required** | Its ID, from `kermanich operations`. |
| `[CHOICE]` |  | One of the answers that the question offers. |

```text
kermanich answer op-7f3a
kermanich answer op-7f3a yes
```

## kermanich undelete

Bring back an object that was deleted and can still be undone.

```text
kermanich undelete <OBJECT> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<OBJECT>` | **required** | Such as Service/shop. |
| `-n, --namespace <NAMESPACE>` |  | Namespace, such as /shop. Not needed when the name is unique. Or the variable `KERMANICH_NAMESPACE`. |

```text
kermanich undelete Postgres/shop
```

## kermanich operate

Start an operation of an object, such as `rotate` of a database.  `kermanich explain Postgres` says which operations a kind has.

```text
kermanich operate <OBJECT> <OPERATION> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<OBJECT>` | **required** | Such as Service/shop. |
| `-n, --namespace <NAMESPACE>` |  | Namespace, such as /shop. Not needed when the name is unique. Or the variable `KERMANICH_NAMESPACE`. |
| `<OPERATION>` | **required** | What to do, such as `rotate`. |

```text
kermanich operate Postgres/shop rotate
```

## kermanich source

Repositories that this installation trusts.

### kermanich source accept

Accept a history that was rewritten.

```text
kermanich source accept <COMMIT> --target <TARGET>
```

| Option | Default | Meaning |
|---|---|---|
| `<COMMIT>` | **required** | The commit that counts from now on. |
| `--target <TARGET>` | **required** | Folder of the target, such as targets/dev. |

```text
kermanich source accept <commit> --target targets/dev
```

## kermanich node

Machines that run copies.

### kermanich node list

All of them, with their state.

```text
kermanich node list
```

```text
kermanich node list
```

### kermanich node health

What the machines say about their memory, disks, heat and network ports.

```text
kermanich node health [NAME]
```

| Option | Default | Meaning |
|---|---|---|
| `[NAME]` |  | Only this one, with everything that it says. |

```text
kermanich node health
kermanich node health m2
```

### kermanich node add

Print a token for one machine. It is good once, for 15 minutes.

```text
kermanich node add <NAME> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | Name of the machine. |
| `--zone <ZONE>` |  | What fails together with it: a room, a rack or a place. Copies of a `Service` go to different ones. |
| `--label <KEY=VALUE>` |  | Such as disk=fast. Decides where copies may go, and only people change it. |
| `--no-programs` |  | It shall run no programs. `kermanich node open` changes that later. |

```text
kermanich node add m2 --zone rack-1 --label disk=fast
```

### kermanich node close

Give a machine no new copies from now on, also after restarts. What runs there stays. Copies whose disk lies there may start there again. For maintenance use `drain`, which ends by itself.

```text
kermanich node close <NAME> --why <WHY>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | Name of the machine. |
| `--why <WHY>` | **required** | The reason, for whoever reads the history later. |

```text
kermanich node close m2 --why "will be sold"
```

### kermanich node open

End `close`.

```text
kermanich node open <NAME>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | Name of the machine. |

```text
kermanich node open m2
```

### kermanich node replace-key

Print a token for a node that has lost its keys, such as after a new mainboard, or whose keys somebody may have. It stays the same node, with its disks and copies.

```text
kermanich node replace-key <NAME>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | The machine that lost its keys. |

```text
kermanich node replace-key m2
```

### kermanich node accept

Take in a machine that asks, after comparing its key with its screen.

```text
kermanich node accept <NAME> <CODE>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | Name of the machine. |
| `<CODE>` | **required** | From the screen of the new machine. Or the whole key, `SHA256:…`. |

```text
kermanich node accept m2 K7QM-2XWD-9R4T-HB3C
```

### kermanich node label

Change labels, such as zone=a. KEY- removes one.

```text
kermanich node label <NAME> [LABELS]
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | Name of the machine. |
| `[LABELS]` |  | Such as zone=a, or `zone-` to remove it. Without any: show them. |

```text
kermanich node label m2 zone=a disk-
```

### kermanich node drain

Move everything away, and give it nothing new.

```text
kermanich node drain <NAME> --why <WHY> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | Name of the machine. |
| `--why <WHY>` | **required** | The reason, for whoever reads the history later. |
| `--for <TIME>` | `2h` | Ends by itself after this time. |
| `--wait` |  | Return once nothing is left on it. |

```text
kermanich node drain m2 --why "new memory" --wait
```

### kermanich node undrain

End a drain. Also lets a blocked node in again.

```text
kermanich node undrain <NAME>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | Name of the machine. |

```text
kermanich node undrain m2
```

### kermanich node confirm-dead

State that a machine is off. Its volumes may then be used elsewhere, so a wrong word can damage data. Shows the machine and what follows, and asks for its name to be typed.

```text
kermanich node confirm-dead <NAME> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | The machine that never comes back as it was. |
| `--boot <BOOT>` |  | For scripts, instead of the question: ID of its last boot, from `kermanich node list --json`. |
| `--why <WHY>` |  | How you know it. |

```text
kermanich node confirm-dead m2
kermanich node confirm-dead m2 --boot <boot> --why "unplugged it"
```

### kermanich node power

Switch machines off and on through their management controllers (BMC, Redfish).

### kermanich node power list

Which machines the core can switch off, whether that would work, and what it does now.

```text
kermanich node power list
```

```text
kermanich node power list
```

### kermanich node power set

Say how a machine is switched. The controller is read at once, and nothing is switched.

```text
kermanich node power set <NAME> --address <ADDRESS> --secret <SECRET> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | Name of the machine. |
| `--address <ADDRESS>` | **required** | Such as https://10.0.0.21. |
| `--system <SYSTEM>` | `` | Such as /redfish/v1/Systems/1, if the controller has several. |
| `--secret <SECRET>` | **required** | A Secret with the keys `username` and `password`, such as Secret/bmc-m2. |
| `-n, --namespace <NAMESPACE>` | `/` | Where the Secret is. |
| `--certificate <CERTIFICATE>` |  | SHA-256 of the certificate of the controller, if no authority has signed it. |
| `--fence <FENCE>` | `ask` | With `automatic`, a lost machine is switched off without a question when a program waits for that. One of `ask`, `automatic`. |

```text
kermanich node power set m2 --address https://192.0.2.21 --secret Secret/bmc-m2
```

### kermanich node power check

Read the state of a machine from its controller now.

```text
kermanich node power check <NAME>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | Name of the machine. |

```text
kermanich node power check m2
```

### kermanich node power forget

Only people switch this machine from now on.

```text
kermanich node power forget <NAME>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | Name of the machine. |

```text
kermanich node power forget m2
```

### kermanich node power on

Switch a machine on that is off.

```text
kermanich node power on <NAME> --why <WHY>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | Name of the machine. |
| `--why <WHY>` | **required** | The reason, for whoever reads the history later. |

```text
kermanich node power on m2 --why "repaired"
```

### kermanich node remove

Forget an empty node.

```text
kermanich node remove <NAME>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | A machine that runs nothing any more. |

```text
kermanich node remove m2
```

## kermanich storage

Storage for volumes that somebody else runs, such as Ceph.

### kermanich storage ceph

Ceph clusters, for volumes with `class: ceph`.

### kermanich storage ceph list

Which clusters there are, how many volumes use them, and which machines can.

```text
kermanich storage ceph list
```

```text
kermanich storage ceph list
```

### kermanich storage ceph set

Add a cluster, or change its monitors, user or secret.

```text
kermanich storage ceph set <NAME> --monitors <MONITORS> --fsid <FSID> --pool <POOL> --secret <SECRET> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | `main` is the one that a volume uses if it names none. |
| `--monitors <MONITORS>` | **required** | Such as 10.0.0.1,10.0.0.2,10.0.0.3. |
| `--fsid <FSID>` | **required** | What `ceph fsid` prints. |
| `--pool <POOL>` | **required** | The pool in which the volumes are made. |
| `--rados-namespace <RADOS_NAMESPACE>` | `` | A namespace in the pool, if other installations use the pool too. |
| `--user <USER>` | `kermanich` | Without `client.`. |
| `--secret <SECRET>` | **required** | A Secret with the key `key`, such as Secret/ceph. |
| `-n, --namespace <NAMESPACE>` | `/` | Where the Secret is. |

```text
kermanich storage ceph set main --monitors 192.0.2.1,192.0.2.2,192.0.2.3 --fsid <fsid> --pool volumes --secret Secret/ceph
```

### kermanich storage ceph forget

Forget a cluster that no volume uses. Nothing in it changes.

```text
kermanich storage ceph forget <NAME>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | Name of the cluster here, such as main. |

```text
kermanich storage ceph forget main
```

## kermanich member

Machines that keep the store.

### kermanich member list

All of them, who leads, and how far each one is.

```text
kermanich member list
```

```text
kermanich member list
```

### kermanich member add

Bring in one more member. Prints a command for the new machine, waits for it, and asks for the code that it shows. Two members that have caught up become voters together.

```text
kermanich member add <NAME> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | Name of the machine. |
| `--no-programs` |  | It only keeps the store and runs no programs. |

```text
kermanich member add m2
```

### kermanich member accept

Let a machine in that ran the command of `member add`, and give it the keys. For when nothing waits any more, and for scripts.

```text
kermanich member accept <NAME> <CODE>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | Name of the machine. |
| `<CODE>` | **required** | From the screen of the new machine. |

```text
kermanich member accept m2 K7QM-2XWD-9R4T-HB3C
```

### kermanich member leave

Run on a member, as root: it leaves the store, and goes on as a machine that only runs programs. The way back is `member add`.

```text
kermanich member leave [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--yes` |  | Do not ask. |

```text
kermanich member leave
```

### kermanich member alone

Run on the last member, as root, after the majority is lost FOR GOOD: it goes on alone, with its secrets. What only the others had is lost. First it tries that on a copy, and stops if a secret is missing here.

```text
kermanich member alone [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--yes` |  | Do not ask. |
| `--without-secrets <REASON>` |  | Go on although secrets are missing here, or nobody can tell. Say why: it goes into the audit log. The disks of the others may be the last ones that have them. |

```text
kermanich member alone
```

### kermanich member kit

Write the keys that a new member needs into a file, if they are not to go over the network. Whoever has it and a disk reads every secret.

```text
kermanich member kit <FILE>
```

| Option | Default | Meaning |
|---|---|---|
| `<FILE>` | **required** | A new file, best on a disk that you take away. |

```text
kermanich member kit kit
```

### kermanich member retire

Take members out for good. Refused while another one that votes is away: bring that one back first, or name it too.

```text
kermanich member retire <NAMES>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAMES>` | **required** | Name of the machine. Several that are lost go in one order. |

```text
kermanich member retire m2
kermanich member retire m4 m5
```

### kermanich member check

Read everything that the member on this machine has, and print its revision and one hash of it.

```text
kermanich member check
```

```text
kermanich member check
```

### kermanich member hand-over

Let another member lead, before work on this machine, or a certain one. For a moment nobody takes orders. Programs go on.

```text
kermanich member hand-over [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--to <MEMBER>` |  | This member and no other. It needs a vote and everything that the others have. If it does not take over in time, the old one leads again. |
| `--plan` |  | Only say whether it could. |

```text
kermanich member hand-over
kermanich member hand-over --to m2 --plan
kermanich member hand-over --to m2
```

## kermanich role

Who may do what.

### kermanich role list

Who has which role, and where.

```text
kermanich role list
```

```text
kermanich role list
```

### kermanich role grant

Give a role in a namespace and everything below it. The first one ends the rule that every member of the group `kermanich` may do everything.

```text
kermanich role grant <PERSON> <ROLE> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<PERSON>` | **required** | Name of a person, or `group:` and a name of the provider. |
| `<ROLE>` | **required** | planner (plans files and sees nothing else, for CI), viewer, tester (takes environments, and does everything in its own), developer (changes what runs), operator (permits, drains) or owner (roles, exec). |
| `-n, --namespace <NAMESPACE>` | `/` | In this one, and in everything below it. |
| `--keep` |  | If this is the first role or share: also give the shares for what is in use, so nothing stops. |
| `--yes` |  | Do it although names or accounts in use stop. |

```text
kermanich role grant kim owner --keep
kermanich role grant kim developer -n /shop
kermanich role grant group:operators operator
```

### kermanich role revoke

Take the role away that somebody has in this namespace.

```text
kermanich role revoke <PERSON> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<PERSON>` | **required** | Name of a person, or `group:` and a name of the provider. |
| `-n, --namespace <NAMESPACE>` | `/` | In this one, and in everything below it. |

```text
kermanich role revoke kim -n /shop
```

## kermanich share

Which namespaces may use which names and accounts of clouds.  Until there is a role or a share, everybody may use all of them.

### kermanich share list

What is shared, and with which namespace.

```text
kermanich share list
```

```text
kermanich share list
```

### kermanich share zone

`Domain` objects of this namespace may have names in this zone, such as corp.example.

```text
kermanich share zone <NAME> <NAMESPACE> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | The zone, such as corp.example. |
| `<NAMESPACE>` | **required** | This one, and everything below it. |
| `--remove` |  | Take it back. |
| `--keep` |  | If this is the first role or share: also give the shares for what is in use, so nothing stops. |
| `--yes` |  | Do it although names or accounts in use stop. |

```text
kermanich share zone example.com /shop
```

### kermanich share account

Targets of this namespace may use this account of a cloud.

```text
kermanich share account <ID> <NAMESPACE> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<ID>` | **required** | The number of the account. |
| `<NAMESPACE>` | **required** | This one, and everything below it. |
| `--manage` |  | Also change it, not only look. |
| `--remove` |  | Take it back. |
| `--keep` |  | If this is the first role or share: also give the shares for what is in use, so nothing stops. |
| `--yes` |  | Do it although names or accounts in use stop. |

```text
kermanich share account 123456789012 /shop --manage
```

## kermanich limit

How much a namespace may take, with everything below it.

### kermanich limit list

Limits of this namespace, above it and below it, with what is taken.

```text
kermanich limit list [NAMESPACE]
```

| Option | Default | Meaning |
|---|---|---|
| `[NAMESPACE]` |  | Such as /shop. Without it: all limits. |

```text
kermanich limit list
kermanich limit list /shop
```

### kermanich limit set

Changes only what is named. `none` lifts that part.

```text
kermanich limit set <NAMESPACE> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<NAMESPACE>` | **required** | Such as /shop. |
| `--cpu <CPU>` |  | Reserved together, such as 8 or 1500m. |
| `--memory <MEMORY>` |  | Reserved together, such as 16Gi. |
| `--disk <DISK>` |  | Volumes on own machines together, such as 100Gi. |
| `--copies <COPIES>` |  | So many copies together, such as 20. |

```text
kermanich limit set /shop --cpu 8 --memory 16Gi
kermanich limit set /shop --cpu none
```

### kermanich limit remove

Lift all limits of this namespace. Those above it stay.

```text
kermanich limit remove <NAMESPACE>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAMESPACE>` | **required** | Such as /shop. |

```text
kermanich limit remove /shop
```

## kermanich updates

Security updates of the machines, one after the other.  Without a word after it: what is due, and what is in the way.

```text
kermanich updates
kermanich updates start
```

### kermanich updates list

What would be done, and what is in the way. The same as without a word. Changes nothing.

```text
kermanich updates list
```

```text
kermanich updates list
```

### kermanich updates start

Begin now, without waiting for the window, and also after a stop.

```text
kermanich updates start
```

```text
kermanich updates start
```

### kermanich updates stop

Begin with no other machine, until `start`. The one that has begun is finished.

```text
kermanich updates stop --why <WHY>
```

| Option | Default | Meaning |
|---|---|---|
| `--why <WHY>` | **required** | The reason, for whoever reads the history later. |

```text
kermanich updates stop --why "the shop is slow"
```

## kermanich alert

What needs a person now, who is told, and whether that works.

```text
kermanich alert
kermanich alert quiet --for 2h --why "new disks"
```

### kermanich alert list

All of them, with those who are told. The same as without a word.

```text
kermanich alert list
```

```text
kermanich alert list
```

### kermanich alert quiet

Tell nobody for a time. It ends by itself.

```text
kermanich alert quiet [ALERT] --why <WHY> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `[ALERT]` |  | As `kermanich alert` shows it. Without it: all alerts, also those that come new. |
| `--for <TIME>` | `2h` | So long, such as 30m or 2h. At most 30 days. |
| `--why <WHY>` | **required** | The reason, for whoever reads the history later. |

```text
kermanich alert quiet --for 2h --why "new disks"
```

### kermanich alert loud

End a quiet time.

```text
kermanich alert loud [ALERT]
```

| Option | Default | Meaning |
|---|---|---|
| `[ALERT]` |  | As `kermanich alert` shows it. Without it: every quiet time. |

```text
kermanich alert loud
```

### kermanich alert test

Send everybody a message that says it is a test, and show who got it.

```text
kermanich alert test
```

```text
kermanich alert test
```

## kermanich identity

The key that signs what programs show to outsiders.  Programs prove with a token who they are, for example to AWS. This is about its issuer and its keys.

```text
kermanich identity
kermanich identity issuer https://id.example.com
```

### kermanich identity issuer

Set the address that outsiders know, such as https://id.example.com. Any web host will do.

```text
kermanich identity issuer <ADDRESS> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<ADDRESS>` | **required** | With https://. The files of `identity files` lie below it. |
| `--replace` |  | Also when copies have tokens of the address before. |

```text
kermanich identity issuer https://id.example.com
```

### kermanich identity files

Write the files that have to be readable below that address.

```text
kermanich identity files <FOLDER>
```

| Option | Default | Meaning |
|---|---|---|
| `<FOLDER>` | **required** | Where to write them. A web host gets all that is in it. |

```text
kermanich identity files public
```

### kermanich identity new-key

Make the next key. It signs nothing yet: publish the files again, then `use-key` after two days.

```text
kermanich identity new-key
```

```text
kermanich identity new-key
```

### kermanich identity use-key

Sign with this key. The one before stays readable until `drop-keys`.

```text
kermanich identity use-key <VERSION> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<VERSION>` | **required** | Its number, from `kermanich identity`. |
| `--now` |  | After a theft: at once, also when outsiders do not know the key yet. |

```text
kermanich identity use-key 2
```

### kermanich identity drop-keys

Remove the keys before the one that signs. Publish the files again afterwards.

```text
kermanich identity drop-keys [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--now` |  | After a theft: at once, also when copies still have tokens of theirs. |

```text
kermanich identity drop-keys
```

## kermanich authority

Who signs the certificates that no public authority signs.  It also prints the root that browsers need.

### kermanich authority list

All of them. The same as without a word.

```text
kermanich authority list
```

```text
kermanich authority list
```

### kermanich authority root

Print the root that people install in their browsers and systems. It is no secret.

```text
kermanich authority root [NUMBER]
```

| Option | Default | Meaning |
|---|---|---|
| `[NUMBER]` |  | Not the one that signs, but this one. |

```text
kermanich authority root
kermanich authority root 2
```

### kermanich authority new

Make the next one. It signs nothing until `use`, so that people can install it first.

```text
kermanich authority new [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--only <NAME>` |  | It counts only for this name and those below it, such as example.com. More than one is possible. |

```text
kermanich authority new
kermanich authority new --only example.com
```

### kermanich authority use

Sign with this one from now on. Every page gets a new certificate, which can take up to a quarter of an hour.

```text
kermanich authority use <NUMBER>
```

| Option | Default | Meaning |
|---|---|---|
| `<NUMBER>` | **required** | Its number, as `kermanich authority` shows it. |

```text
kermanich authority use 2
```

## kermanich key

Use kermanich from another machine, with a key.  Nobody needs a login on the machines of the installation.

### kermanich key new

On the other machine: make a key there and print its public half.

```text
kermanich key new
```

```text
kermanich key new
```

### kermanich key add

On the core: whoever has this key is this person. Prints what that person needs.

```text
kermanich key add <PERSON> <KEY>
```

| Option | Default | Meaning |
|---|---|---|
| `<PERSON>` | **required** | How the person is called here. |
| `<KEY>` | **required** | What that person's computer shows: 64 digits from 0 to f. |

```text
kermanich key add kim <key>
```

### kermanich key use

On the other machine: use what `add` has printed.

```text
kermanich key use <TOKEN>
```

| Option | Default | Meaning |
|---|---|---|
| `<TOKEN>` | **required** | The whole word that `key add` has printed. |

```text
kermanich key use <token>
```

### kermanich key administrator

As root on a member: make a key that may do everything, for emergencies, in a new folder. Keep it with the recovery kit, not on a machine. Everybody sees when it is used.

```text
kermanich key administrator <FOLDER>
```

| Option | Default | Meaning |
|---|---|---|
| `<FOLDER>` | **required** | A folder that does not exist yet. |

```text
kermanich key administrator /media/usb/administrator
```

### kermanich key list

Keys that open this installation, whose they are, and when they were used.

```text
kermanich key list
```

```text
kermanich key list
```

### kermanich key remove

The key with this fingerprint opens nothing any more.

```text
kermanich key remove <FINGERPRINT>
```

| Option | Default | Meaning |
|---|---|---|
| `<FINGERPRINT>` | **required** | From `kermanich key list`. |

```text
kermanich key remove <fingerprint>
```

## kermanich ci

Jobs of GitHub Actions or GitLab CI that may plan here.  They keep no key there, and can never apply anything.

### kermanich ci allow

Let jobs of one repository plan or test here. Every condition has to be met, and at least one of event, branch and environment is needed. Prints what goes into the files of the job.

```text
kermanich ci allow <NAME> -n, --namespace <NAMESPACES> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | How the rule is called. An existing one is replaced, and jobs that came in through it are out. |
| `--github <GITHUB>` |  | The repository at GitHub, such as acme/shop. |
| `--gitlab <GITLAB>` |  | The address of GitLab, such as https://gitlab.com. |
| `--project <PROJECT>` |  | The project there, such as acme/shop. |
| `--number <NUMBER>` |  | The number of the repository, when it cannot be asked for because the repository is private. |
| `--event <EVENT>` |  | Such as pull_request, or merge_request_event at GitLab. |
| `--branch <BRANCH>` |  | The whole name. For a pull request: the branch that it wants to go into. |
| `--environment <ENVIRONMENT>` |  | Only jobs of this environment, such as production. |
| `--protected` |  | Only for branches that are protected there. |
| `-n, --namespace <NAMESPACES>` | **required** | Where files may be planned, or environments taken, with everything below it. Can be repeated. |
| `--role <ROLE>` | `planner` | planner: it plans files, and sees nothing else. tester: it takes environments from the pools there, and may do everything in one as long as it has it. Only in installations for tests. One of `planner`, `tester`. |

```text
kermanich ci allow shop --github acme/shop --event pull_request --branch main --namespace /shop
```

### kermanich ci list

Which jobs may plan or test here, and when one came last.

```text
kermanich ci list
```

```text
kermanich ci list
```

### kermanich ci forget

Take the rule away. Jobs that came in through it are out at once.

```text
kermanich ci forget <NAME>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | The rule, from `kermanich ci list`. |

```text
kermanich ci forget shop
```

### kermanich ci login

In a job: get in with the token that GitHub or GitLab gives to it. After it `kermanich plan` works, or `kermanich env run`.

```text
kermanich ci login --server <SERVER> --rule <RULE>
```

| Option | Default | Meaning |
|---|---|---|
| `--server <SERVER>` | **required** | What `kermanich ci allow` has printed. There is no secret in it. Or the variable `KERMANICH_SERVER`. |
| `--rule <RULE>` | **required** | Name of the rule, from `kermanich ci allow`. Or the variable `KERMANICH_RULE`. |

```text
kermanich ci login --server <server> --rule shop
```

## kermanich signin

Sign in from this computer, with a code at the console.  It uses the sign-in provider of the installation.

```text
kermanich signin [TOKEN] [options]
```

| Option | Default | Meaning |
|---|---|---|
| `[TOKEN]` |  | Only the first time: what the console shows under "Another computer". It says where the cores are. |
| `--out` |  | Sign this computer out. |

```text
kermanich signin
kermanich signin --out
```

## kermanich person

People who come from the sign-in provider, and who it is.

### kermanich person list

The sign-in provider, who has come from it, and who waits.

```text
kermanich person list
```

```text
kermanich person list
```

### kermanich person accept

Whoever got this code at the console is this person from now on. Without a role they see nothing.

```text
kermanich person accept <CODE> --as <NAME>
```

| Option | Default | Meaning |
|---|---|---|
| `<CODE>` | **required** | What the console shows to whoever signed in for the first time. |
| `--as <NAME>` | **required** | How they are called here, in roles and in the audit log. |

```text
kermanich person accept <code> --as kim
```

### kermanich person block

Shut somebody out at once: signed out everywhere, no new sign-in, and their keys and roles open nothing. The name may also be one that has only a key or a role.

```text
kermanich person block <NAME>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | As `kermanich person list` shows them. |

```text
kermanich person block kim
```

### kermanich person unblock

Their keys and roles count again, and they may sign in.

```text
kermanich person unblock <NAME>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | As `kermanich person list` shows them. |

```text
kermanich person unblock kim
```

### kermanich person remove

Forget them and their keys. Take their roles away first.

```text
kermanich person remove <NAME>
```

| Option | Default | Meaning |
|---|---|---|
| `<NAME>` | **required** | As `kermanich person list` shows them. |

```text
kermanich person remove kim
```

### kermanich person provider

Let people sign in with an OpenID Connect provider. Whoever is signed in there is not yet somebody here: an owner accepts them, or a group has a role (`role grant group:<name> …`).

```text
kermanich person provider --issuer <ISSUER> --client <CLIENT> --secret <SECRET> --console <CONSOLE> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--issuer <ISSUER>` | **required** | https://accounts.google.com. |
| `--client <CLIENT>` | **required** | The client ID that the provider gave. |
| `--secret <SECRET>` | **required** | The `Secret` with the client secret, such as Secret/signin. |
| `--key <KEY>` | `client-secret` | The value in that Secret which holds it. |
| `-n, --namespace <NAMESPACE>` | `/` | Namespace of the secret. |
| `--console <CONSOLE>` | **required** | Address of the console. At the provider, `<address>/signin` is the redirect address. |
| `--groups <GROUPS>` |  | Name of the claim that lists groups. Google has none. |
| `--require <CLAIM=TEXT>` |  | Only people with this claim, such as hd=example.com for one company at Google. Can be repeated. |
| `--for <TIME>` | `12h` | How long one sign-in lasts. |

```text
kermanich person provider --issuer https://accounts.google.com --client <id> --secret Secret/signin --console https://console.example.com --require hd=example.com
```

### kermanich person no-provider

Nobody signs in with a provider any more. Everybody who did is signed out.

```text
kermanich person no-provider
```

```text
kermanich person no-provider
```

## kermanich store

Repair the store on this machine, while its core does not run.

### kermanich store recover

Go on with this machine alone, after the majority is lost FOR GOOD. What only the others had is lost.

```text
kermanich store recover [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--yes` |  | Do not ask. |

```text
kermanich store recover
```

### kermanich store skip

Leave out one record that stops every member. Has to be done on every member.

```text
kermanich store skip <NUMBER> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<NUMBER>` | **required** | The revision, from the message with which the core stopped. |
| `--yes` |  | Do not ask. |

```text
kermanich store skip 4711
```

## kermanich ui

Open the web console: prints a link that works once.

```text
kermanich ui [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--end` |  | End your sessions instead. As root: those of everybody. |

```text
kermanich ui
kermanich ui --end
```

## kermanich fmt

Write files in their canonical form.

```text
kermanich fmt <FOLDER> [options]
```

| Option | Default | Meaning |
|---|---|---|
| `<FOLDER>` | **required** | A folder or a file. |
| `--check` |  | Change nothing, and fail if a file differs. |

```text
kermanich fmt targets
kermanich fmt targets --check
```

## kermanich id

Print a new permanent ID.

```text
kermanich id
```

```text
kermanich id
```

## kermanich dev

An installation of your own, in a small VM on this computer.  The same files work as in production. Only the class of some objects differs, such as `class: dev` for a database. For Linux with KVM, or macOS 13 or later (tried on one Mac with an Apple processor).

### kermanich dev up

Make the VM or start it, and apply a target in it.  The first start downloads Debian and the programs, and takes some minutes. After that it needs no internet. The name of the installation is the one in the target.yaml of the folder.

```text
kermanich dev up [FOLDER] [options]
```

| Option | Default | Meaning |
|---|---|---|
| `[FOLDER]` |  | A target to apply, such as targets/dev. |
| `-f, --follow` |  | Stay, and apply again after each change of the files or the images. |
| `--image <REPOSITORY=IMAGE>` |  | Instead of this image take one from Docker or Podman on this computer. Can be repeated. |
| `--cpus <CPUS>` |  | Processors of the VM. |
| `--memory <MEMORY>` |  | Memory of the VM, such as 4Gi. At most half of this computer. Default: a quarter. |
| `--disk <DISK>` |  | Size to which each of its two disks may grow, such as 60Gi. Never smaller than before. |
| `--awake <true\|false>` |  | Never let it sleep, and `--awake=false` takes that back.  On a Mac the VM goes to sleep when nobody used it for 30 minutes, and gives its memory back. The next command or request wakes it up. Jobs with a schedule do not run while it sleeps. On Linux it never sleeps, because there it gives memory back all the time. One of `true`, `false`. |
| `--version <VERSION>` |  | This release and no other, such as 0.3.1. |
| `--mirror <ADDRESS>` |  | Get releases from this address instead, which has `index.txt` and folders such as `v0.3.1`. It need not be trusted: signatures are checked in any case. Or the variable `KERMANICH_MIRROR`. |
| `--unsigned` |  | The programs in --from were built by you, and nobody has signed them. |
| `--from <FROM>` |  | Folder with a release, or with programs for Linux that you built. Without it the release of this program is downloaded. |

```text
kermanich dev up targets/dev
kermanich dev up targets/dev --follow --image registry.example.com/shop=shop:dev
```

### kermanich dev status

Whether it runs, its addresses, and what it takes of this computer.

```text
kermanich dev status
```

```text
kermanich dev status
```

### kermanich dev trust

Let this computer trust the certificates of the VM, after a question.

```text
kermanich dev trust [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--remove` |  | Take it back. |
| `--yes` |  | Do not ask. |

```text
kermanich dev trust
kermanich dev trust --remove
```

### kermanich dev reset

Back to the state after the installation. Everything that was applied is gone.

```text
kermanich dev reset [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--all` |  | Also without the images that were downloaded. Everything is made again. |
| `--yes` |  | Do not ask. |

```text
kermanich dev reset
```

### kermanich dev upgrade

The programs of this release into the VM.

```text
kermanich dev upgrade [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--version <VERSION>` |  | This release and no other, such as 0.3.1. |
| `--mirror <ADDRESS>` |  | Get releases from this address instead, which has `index.txt` and folders such as `v0.3.1`. It need not be trusted: signatures are checked in any case. Or the variable `KERMANICH_MIRROR`. |
| `--unsigned` |  | The programs in --from were built by you, and nobody has signed them. |
| `--from <FROM>` |  | Folder with a release, or with programs for Linux that you built. Without it the release of this program is downloaded. |

```text
kermanich dev upgrade
```

### kermanich dev down

Stop the VM. Everything stays.

```text
kermanich dev down
```

```text
kermanich dev down
```

### kermanich dev remove

Delete the VM, its disks, its folder and the trust in its certificates.

```text
kermanich dev remove [options]
```

| Option | Default | Meaning |
|---|---|---|
| `--yes` |  | Do not ask. |

```text
kermanich dev remove
```

## kermanich completion

Print what completes commands in bash, zsh, fish or PowerShell.  It completes commands, options, kinds and fields, and names of objects from the installation. The scripts for bash, zsh and fish are tested. The one for PowerShell may not have run yet.

```text
kermanich completion <SHELL>
```

| Option | Default | Meaning |
|---|---|---|
| `<SHELL>` | **required** | The shell that will read it. One of `bash`, `zsh`, `fish`, `powershell`. |

```text
kermanich completion bash
kermanich completion zsh
```

## kermanich man

Write the man pages into a folder.

```text
kermanich man <FOLDER>
```

| Option | Default | Meaning |
|---|---|---|
| `<FOLDER>` | **required** | Folder for the pages, such as ~/.local/share/man/man1. It is made when it is not there. |

```text
kermanich man ~/.local/share/man/man1
```
