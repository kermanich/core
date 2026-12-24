# core: everything back from the backup alone

*(Built: step 1 of section 7, a lost disk that comes back from its own backup. All the rest is planned. What works today: [`docs/operate/restore.md`](docs/operate/restore.md) brings back the control plane, the objects and the secrets. Each volume then asks a person, and `kermanich answer <question> from-backup` brings its files back.)*

All machines are gone, or a whole site. A person has empty machines, the sheet of paper (recovery key, address of the place, a login for it) and our programs. This page is about the way from there to "everything runs again", with one command, and about the old installation, which may still be alive somewhere.

## 1. What a person does

```sh
kermanich setup --restore s3://example-backup/a --endpoint … --credentials reader.txt \
  --installation home --address 192.0.2.5 --everything --why "the building burnt down" < recovery.key
```

- Without `--everything` it is as today: the control plane is back, **nothing is started, stopped or changed**, and a person looks at it first. `kermanich backup release` then takes the same words: `--everything --why … --dead …`. So there is one way, and the long command only walks it without a pause.
- Before it does anything it shows: from when the backup is, which machines count as dead, how many volumes and databases come back from which moment, **which have no backup at all**, how much room and memory they need and what this machine has. The name of the installation is typed to confirm that.
- **In a production installation this needs a signature,** also when the name was typed. What is signed is the plan: for each volume and database from which moment it comes, how much is lost at the most, that is the time between that moment and the last sign of life in the backup, and which of them come from different moments, because a program that uses two of them can find that they do not fit together. The approvers are those in the backup, so their keys work at once. A test installation (`mode: test`) does not need a signature.
- **The words before it do not sound like proof.** They say: *Nobody can know from here whether the old one still runs. Say that its machines are off, only if you have seen to that.*
- It can be cut off and run again. Every step looks at what is there.
- More machines can join before or after that (`kermanich node add`, as always). What finds no room waits and says the number that it needs. Nothing fails because the second machine comes an hour later.

## 2. The order

| | What | Begins when | A person sees |
|---|---|---|---|
| 1 | OpenBao, the store: objects, history, settings, secrets | at once | the output of `setup` |
| 2 | The old machines count as dead, the old installation is told (section 4) | the name was typed | `released after a restore` in the history |
| 3 | Volumes, from the newest good backup of each | a machine has room and memory. One at a time on each machine, those with waiting programs first, small ones before large ones | `kermanich status`: so many of so many, and for each one what it waits for |
| 4 | Databases, from the place of their backups, up to the last log that is there | the same | the same |
| 5 | Programs | all that they use is ready. That is the ordinary order of the product and needs nothing new | the same |
| 6 | Schedules | the release, as today | |

There is no program for this order. **Each object waits for what it needs, as on any other day.** What is new is only that a lost disk is filled from its backup without one question each.

At the end `status` says what is not as it was: volumes without a backup, how old the files of the others are, machines that are missing.

## 3. A lost disk comes back in its place

*(Built, for disks of machines and for Ceph images. For a disk that a cloud attaches: planned.)* A lost disk asks: `look-again` or `create-empty`. If it has a backup, there is a third answer, **`from-backup`**: the same object, with the same name, gets a new disk with the files of its newest good backup.

- It is there on any day, not only after a restore: a dead machine, a disk that broke.
- **It goes the same way as `create-empty`.** The order carries the ID of the decision (`anew` in `VolumeWant`), and beside it the backup. A machine accepts each decision once and writes that down before it begins. From then on the volume is *being made*: whatever stops it, the same machine begins the same restore again, without a question. When all files are there and compared, it is *made*, and that is written down before the core hears of it. An order that comes again, late or from a restored core finds the decision used and changes nothing. So a lost report never starts a second restore over new data.
- The question says from when the backup is, how many files it has and how large it is. What was written after that is lost, and the answer says so. It needs what `create-empty` needs, because it loses less. If that backup is gone when the answer is carried out, it asks again. **It never takes an older one silently.**
- **While it is being made, nothing may make an empty disk instead:** not an older agent that comes back with `kermanich upgrade back`, nor an order without a backup from a restored core. So the machine notes that the volume exists and is being filled. Whoever does not understand that says `Missing`, and a person is asked.
- The old disk can come back during the hours that this takes, and it is newer than the backup. So the machine looks for it at each start, and once more before the new one gets its name. If it is there again in its own place under its own name, the machine takes it and forgets the restore, as the question says of `look-again`. If it is somewhere else, for example in a volume group of another name, it asks.
- **A restore that keeps failing asks again,** with all three answers. Otherwise a volume whose backup place is gone for good would wait for ever.
- If the machine of the lost disk is dead, the new machine needs the agent and the memory for it, not the old one.
- `from-backup@<moment>` takes an older one.
- The rules of `from:` count here too (spec16, section 9): room, memory, no program before all files are there, never an empty disk instead.
- **After `create-empty` it can still be wanted.** Then the disk is not lost any more, and something may have been written. So nothing is put over it: a new volume with `from:` gets the files, and the question says that beforehand.
- `--everything` gives this answer for all volumes of machines that were stated dead. A volume without a backup, or with one that failed its last trial, still asks. It is never made empty.

### Databases

A `Postgres` whose copies are all gone gets the same answer, `from-backup` or `from-backup@<moment>`, and comes back as the same object. So no program needs another `ref`. `postgres` builds it (`postgres/spec5.md`, section 7). What concerns this page:

- **Its disks do not ask one by one.** They have no `backup:`, so each would ask, and the database would never get to its own question. A `Volume` that belongs to a `Postgres` does not offer `from-backup`. With `--everything`, or once its `Postgres` was answered with `from-backup`, it counts as answered with `create-empty`. That is the only exception to "never made empty".
- It begins a new folder with a new key in the place, with a number after the highest one that is there. If there is a folder that the restored state does not know, the question says that newer backups exist and cannot be read.
- Lost is what came after the last piece of the log. The question names that moment.
- If the server runs and only the database in it is gone, somebody dropped it. Then it is a new object, as today.

## 4. The old one may still be alive

A site without a network looks like a burnt one. Then two installations believe to be the real one.

**They never write into the same folder.** The restored one begins new histories (spec16, section 3). For the control plane and for volumes it has no place for backups until a person gives it one. **A database is different:** its place stands in its own `spec`, so after the release it writes to the old place at once, into a new folder of its own. The login from the sheet of paper is used for reading only.

**The old one is told.** With the release the restored one leaves a note in the old place, `<prefix>/<installation>/replaced`. The old one looks for it before each backup and when a member begins to lead. When it finds the note it **holds**: the state of a restored installation before its release. **The note can do nothing but that. It never stops or deletes a program:** what runs goes on, and the installation starts, stops and changes nothing, in no cloud either. It raises an urgent alert that names who wrote the note, when, and with which reason. A person who knows better ends that with `kermanich backup release --why …`, on the old one.

- **Nobody else can write this note.** A thief with the login of the bucket must not be able to stop an installation. The note is sealed with the recovery key for the key of origin that only the members have (HPKE in its mode with a sender, as in the backups, in the other direction). One that does not open is an alert and nothing else.
- **What it cannot do:** an old installation that does not reach the bucket hears nothing. Its programs go on in any case, and write to databases and clouds that they still reach. So the words "all old machines are off for good" stay, and a person says them.
- If the login cannot write there, the restore goes on and says that the old one was not told.
- A note for a backup that is older than a release on the old one does not count: that was decided already.

### A drill

`--drill` is for the yearly exercise, on a machine that may reach the real place for backups. It cannot be mixed up with a real restore:

- **It is written into the store before anything else, and nothing takes it out again.** `backup release` refuses there for ever, and so does `backup setup`. Whoever needs a real one begins on an empty machine. That is said before the drill begins.
- `kermanich status`, the console on every page and every plan begin with *This is a drill of the backup from … Nothing here is real.*
- The place for backups is read and never written: no note, no backup, no check. The courier has only the login for reading and grants no other right. Engines get the word in `Subject`, so a database gets no place to write to.
- **Nothing outside is touched:** no cloud, no `Domain`, no addresses of an `Entry`, no certificates from outside, no pulls from Git and no comments there, no messages to people. The objects for these stay as they are in the store and say why nothing happens.
- Volumes and databases come back. Programs start, and reach nothing outside of the drill, because that is where they would write to something real. Schedules stay off.
- At the end it says how long everything took, what did not come back and why.

Each line of this list is a test of its own that fails when the rule is switched off.

## 5. Two places at once

Until a person gives the restored installation a new place, it reads from the old one. After that it writes to the new one and may still read the old one, for volumes that come back later. So a right that the core gives out (`PlacedBackup`) names its place, and the courier has a login for each. The one for the old place is written by `setup --restore`, and `kermanich backup forget-old` takes it away; before that it names the volumes that still have backups there.

The member looks into the old place once a day as well, because the store can be older than what lies there: it says which backups there are and what they are, and does nothing else. It never makes, checks, takes away or ends anything there, because the installation from before may be alive. So the password of such a history stays without an end (spec16, section 7), and its backups stay in the list.

The same holds when a person moves the backups to another place with `backup setup`: an hour after the last backup of the control plane went there, each volume begins a new history in the new place.

## 6. The proof

`core/e2e/full-restore/run.sh`, on the test host, with one VM at a time (4 GiB) and a small server for the place that stays on the host's side:

1. An installation with two volumes with files that are hard to copy, one without `backup:`, a database, a secret that a program uses, a schedule.
2. The VM is destroyed with its disks. **A new one gets only the sheet of paper and the programs.**
3. The one command. Every file is the same, the database has its rows, the program has its secret, the volume without a backup asks.
4. Cut off in each of the steps of section 2, and run again.
5. The disk of the first VM is started again, as "the site has its network back": it finds the note, holds, and writes nothing. A forged note does nothing.
6. A drill beside the first installation, which is alive: that one notices nothing, the place has the same files as before, and `backup release` is refused in the drill.
7. The time from the empty machine to the last program is written into the runbook.

## 7. Order of work

1. *(Built.)* `from-backup` for one lost disk (local and Ceph). It is useful on its own.
2. *(Built.)* A place in each right, two logins in the courier, the login of `setup --restore` for reading.
3. `--everything`, the summary before it, `status` meanwhile.
4. The signature with the plan, the note, holding.
5. `--drill`.
6. Databases, with `postgres`.
7. The script, the runbook, the time.

### Agreed with `cluster` for step 1 (23 December)

On top of its `anew` for `create-empty`, after both are shared. One function says which steps begin a volume again (`create-empty`, `from-backup`), and is used for the key, the machine, stopping copies, forgetting the old state, encryption and the decision. `backup` and `anew` go along when another order comes in between, a new `size` for example. "Found after all" counts only for `Ready` when the order has a backup. Cases for the table that binds the agent and its stand-in: stopped while it fills; the order again after `Ready`; lost once more; an older agent takes over while it fills; an order without a backup while it fills; the old disk is back while it fills; the backup fails, then `create-empty`; `size` changes while it fills; the machine is dead and another one fills. For Ceph: a half-filled image after a kill is not taken for one with content.

## Prior art

Read for the backups: see spec16. For the copy of the control plane: see BACKUP.md (etcd's new cluster ID, OpenBao's snapshots). **Two OpenBao clusters from one snapshot:** its pages on snapshots and on recovery mode say nothing about that (read on 23 December 2026). The danger known from such systems is that both end the same leases, for example a user in a database. Ours has none that reach outside: `kv`, `pki` with `no_store`, `transit`, and logins with batch tokens (`crates/courier/src/bootstrap.rs`). Whoever adds an engine that makes logins elsewhere has to solve this first. What does stay: both have the same authority and the same key for tokens, so each accepts the programs of the other until a person changes them.

| Source | Take | Do differently |
|---|---|---|
| spec5, section 4 | the restored one holds until a person releases it | that section wanted a release in parts. Each object waits for what it needs, so parts are not needed |
| Velero `e8e6ba076443` (Apache-2.0): `pkg/cmd/server/config/config.go`, `defaultRestorePriorities`; `pkg/restore/restore.go`, `itemsAvailable` | volumes before programs, secrets before both | a fixed list of kinds, with a time limit for what another thing waits for. Ours has neither: each object waits for what it uses, as long as it takes, and says for what |
| the same file, lines 1975 to 2030 | files are never restored into a volume that exists, and nobody may take the restore for complete then | there it is a warning in the result of a restore that otherwise went well, because the program was there before its files. Ours holds the program back until the files are there, so the case cannot come up |
| etcd `f85a0b355cd1` (Apache-2.0): `etcdutl/snapshot/v3_snapshot.go`, `modifyLatestRevision` | after a restore no client may meet a revision that it already knows with another content | `--bump-revision` is a number that a person has to guess. For machines that come back with a newer state than the core we rely on the decision with an ID (section 3) and not on numbers that grow |
