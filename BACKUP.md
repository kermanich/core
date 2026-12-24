# Backup and restore of the control plane

What is in a backup: the store (every object, its history and the audit log), everything in OpenBao, the keys that the members share, and the files in `/etc/kermanich`. **Not in it: data in volumes and databases, and files on NFS servers.** They need backups of their own. The keys of encrypted volumes are in it, so a volume that is still there opens again after a restore: see [encrypted volumes](https://github.com/kermanich/node/blob/main/spec7.md#2-encrypted-volumes).

## Set it up

1. Choose a place that does not go down with your machines: a bucket in another account or region, or a folder on a disk of another machine.
2. On the member that leads: `sudo kermanich backup setup --to s3://<bucket>/<prefix> --region <region>`. Without `--credentials <file>` the role of the machine in AWS counts. It needs `s3:PutObject`, `s3:GetObject` and `s3:ListBucket`. Without `s3:DeleteObject` old backups stay, which protects them from a thief.
3. It shows the **recovery key** once. Write it down and keep it away from the machines, **together with the address of the backups and a login for them.** You need all three when every machine is gone. Whoever has it and a backup can read every secret. Whoever loses it has no backups.
4. On the other members: the same command with `--same-key`, which asks for the recovery key. Members that join later get everything with `kermanich member kit`.

A folder gets a file `.kermanich-backups`. When the disk is not mounted, this file is missing and the backup fails, instead of filling the disk of the machine. `kermanich doctor` shows how the last try ended.

From then on the leader makes a backup every 15 minutes if something changed, and at least one a day. Each is restored once into an empty folder before it counts, and read back from its place afterwards. `kermanich status` says so when the last one is too old. All of two days stay, then one a day for 35 days, then one a month for a year.

**Every few months, as a drill:** `sudo kermanich backup check` asks for the recovery key, opens the newest backup and restores its store for trial.

## Bring an installation back

On one empty Debian 13 machine with the programs of kermanich:

1. If the backups are in a folder, mount it. For a bucket, have the credentials or the role.
2. `sudo kermanich setup --from <programs> --installation <name> --restore <place>`, with `--address <address>` if more members will follow. It asks for the recovery key. After an interruption, run the same command again.
3. `kermanich status` and `kermanich get` show what the backup knows. **Nothing is started, stopped or changed in this state**, in clouds neither. `status` also names every secret, and every key of an encrypted volume, that the store names and OpenBao does not have. If there are some, try another backup before you go on.
4. Make sure that the machines from before are off for good. Two installations that both believe to be the real one would fight over the same cloud resources and databases.
5. `kermanich backup release --why "<how you know>"`. It first lists the machines that have not come back. Repeat the command with `--dead <that list>`: they count as dead from now on, and their work starts elsewhere.
6. Add the other members and nodes as new ones, and set up the backup again. A restored installation has none, so that a drill never writes among the real backups.

## Why it is done this way

- **The store is saved before OpenBao**, so that every secret that the store names exists in the backup.
- **OpenBao's part always comes from its active member**, also when the core leads on another one. A standby gives what it has itself, without a word: cut off from the others, its snapshot had none of 50 new secrets. The member that makes the backup asks the others over the connection that only members have. If none is the active one, there is no backup, and `doctor` says so. Read: OpenBao 2.7.4, `internal/http/logical.go` and `handler.go` (`StandbyReadsEnabled`, `alwaysRedirectPaths`), MPL-2.0, only read.
- **After an upgrade from a release that did not do this, the first backup is made anew**, also if nothing has changed.
- **Machines have only the public half of the key.** A stolen machine cannot read old backups.
- **A backup shows where it comes from.** Whoever can write to the bucket, but has no machine of the installation, cannot plant one that opens. Somebody who took over a machine can.
- **Nothing old is deleted while the clock may be wrong**, and never more than eight at once. Old backups stay as long as the machine has no time server.
- **A new history.** Old members are refused, as after `kermanich store recover`.
- **An interruption may come at any moment**, also while Debian packages are being installed. Setup then finishes that work first, as `unattended-upgrades` does (`mvo5/unattended-upgrades` `b7a9c0c6`, `fix_interrupted_dpkg`; GPL, only read). We do it only after apt has refused, so another installer that is still at work is never disturbed.
- Read before: etcd's snapshot restore (new cluster ID, `--bump-revision`), OpenBao's raft snapshots and forced restore, Velero, and the STREAM construction as used by age for a file in parts.
