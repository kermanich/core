# Faults by name

Every fault has a name that stays the same, a sentence that says what is wrong, and mostly one that says what to do. **Read the sentence first:** it knows the case, and this page only the kind of case. The name is for searching, and for scripts: it is `code` in the output of `--json`.

Where you meet them: `kermanich why`, `kermanich get`, the history, the console, and the end of a command.

## A program does not run

| Name | What happened | What to do |
|---|---|---|
| `Crashed`, `CannotStart` | The program ended by itself, or could not even begin | `kermanich logs <object>`. For `CannotStart` look at `command`, the user and the files in the image |
| `OutOfMemory` | It used more memory than its limit | Raise `resources.memory`, or find out why it grows |
| `CheckFailed` | Its check gets no good answer | Is it the right port and path? Does it need longer to start? Then add `checks.started` |
| `DeadlineExceeded` | A job ran longer than its `deadline` | Raise it, or find out what it waits for |
| `ImageUnavailable` | The image could not be fetched. It is tried again | Is the registry reachable from the machine? Does it need a [login](kinds/Pod.md)? |
| `ImageNotFound` | The registry knows no such image. Many registries also say this instead of no | Check the name and the digest. Is it private? Then it needs a [login](kinds/Pod.md) |
| `ImageForOtherProcessor` | The image exists, but not for the processor of this machine | Build it for the one that the text names as well. An image without a list of processors is not checked: its program ends as soon as it starts |
| `ImageRefused`, `ImageInvalid` | The registry says no, or the content does not fit the digest | Check name, digest and login |
| `UserInvalid`, `RunsAsRoot` | The image says no usable user, or root | Set `user` to a number. If it has to be root: `relax`, with a reason |
| `NoRoom` | No machine has enough free CPU, memory or room for volumes | `kermanich node list`. Lower `resources`, or add a machine |
| `NoAddress` | All addresses of the machine are taken, or a machine has none for others | Fewer copies there. For a member: `kermanich setup --address <address>` |
| `NoNode`, `DisksApart` | No machine has all the disks that the copy needs | See the volumes with `kermanich get Volume` |
| `NodeLost`, `NodeOffline`, `NodeDead` | The machine of the copy does not answer, or was declared dead | [A machine does not answer](../alerts/machine-lost.md) |
| `NumberInUse`, `MayRunTwice` | A copy with this number, or this job, may still run somewhere | Wait for the machine, or say that it is dead: [A machine is dead](../operate/dead-machine.md) |
| `JobMissing`, `JobFailed` | A job that a rollout or workflow needs is not there, or did not succeed | `kermanich logs Job/<name>` |
| `RolloutStopped`, `UpdateStopped` | The new version did not work. The old one runs | Read why, correct it, and commit |
| `StillRunning`, `Skipped` | A run was not started, because one is active | That is what `overlap` says |
| `BadSchedule`, `Stopped`, `UnknownResult` | A schedule that cannot be read; a run that was stopped; a run of which nobody knows the end | See the sentence |
| `NoIdentity`, `CertificateUnavailable`, `TokenUnavailable` | The proof who the program is could not be made | Is the `Identity` there? Do the courier and OpenBao run? |
| `SecretsUnavailable`, `ValueMissing` | A secret is not there yet, or cannot be fetched | `kermanich secret set`, or start courier and OpenBao |
| `HostProblem`, `NetworkProblem`, `StartProblem`, `DiskProblem`, `HolderDied`, `RulesNotLoaded` | The machine could not prepare the copy | The sentence names the call that failed. `kermanich doctor` on that machine |
| `AssignmentInvalid`, `ServerNotReady`, `StillBusy`, `Interrupted` | A part was not ready, or was restarted. It is tried again | Wait. If it stays, look at the log of `kermanich-node` |
| `EdgeRefused` | The proxy did not take the new routes, and keeps the old ones | The sentence says which route |

## Volumes and data

| Name | What happened | What to do |
|---|---|---|
| `VolumeInUse`, `MayStillWrite`, `DiskMoves` | Another copy still writes, or the disk is on its way | Wait. If that machine is dead, say so |
| `OrderPassedOver` | After a restore of the core, the machine of a volume knows a later order than the core, and passes over this one. The core goes on by itself if the disk is to stay, but not if it is to be deleted | `kermanich undelete Volume/<name>` keeps the disk: [After a restore](../operate/restore.md#their-volumes) |
| `AgentTooOld` | A volume waits, because the agent on its machine does not know the order | [Upgrade](../operate/upgrade.md) it. For `class: ceph` the machine also needs `ceph-common` |
| `DiskTaken` | Another machine took the image of a `ceph` volume while a program here still runs with it. What the program writes is lost | [Another machine took a disk](../alerts/volume-taken.md) |
| `VolumeMissing`, `DataMissing`, `SnapshotMissing`, `KeyMissing` | What should be there is not. **Nothing new and empty is made in its place** | [A disk is dead](../operate/dead-disk.md). Do not order it again before you know why |
| `KeyOnlyThere`, and `CannotTell` at a volume | A disk of `class: ceph` or `aws` should leave its machine, but the secret store has lost its key, or does not answer. The next machine could not open it, so it stays | See the sentence: it says how the program runs again where it was. Do not install or remove that machine |
| `SecretLost` | The value of a secret is gone. Programs that have it already go on, new ones wait | [Set the lost secrets again](../operate/lost-members.md#set-the-lost-secrets-again) |
| `VolumeProblem`, `CannotEncrypt`, `StorageFull`, `DiskFull`, `DiskTrouble` | The disk or the pool does not do what was asked | [The disk for volumes is nearly full](../alerts/volumes-full.md), `kermanich doctor` |
| `NoBackupPlace` | A member has no login for the place of the backups, so machines cannot send theirs there | `kermanich backup setup` on that member. `systemctl status kermanich-backup-login`: it hands the login on after each start of the machine and every five minutes |
| `NoStorage`, `BadStorage` | The Ceph cluster is not known or not usable | `kermanich storage ceph list` |
| `NeedsSignature`, `NotApproved`, `NoApprover`, `BadApprover`, `NotAPermit` | Data would be lost, and nobody has signed, or nobody may | [Approve a loss](../operate/approvals.md) |
| `SoftwareKey`, `LastOne`, `Approved` | A key that can be copied; the last approver cannot go; it was signed before | See the sentence |
| `StillInUse`, `InUse`, `NotEmpty` | Something else needs it | First take away what the sentence names |
| `NoPassword`, `WrongKeys`, `WrongSecret`, `NotImported`, `EmptyValue` | A secret does not have the keys that are needed here | `kermanich get Secret/<name>` shows which it has |
| `RestoreFailed` | A lost database does not come back from its backups. It is tried again by itself for an hour, and then a person is asked | The text says why. The backup server has to be reachable, with a good login: [If the disks are lost](../operate/backup-server.md#if-the-disks-are-lost) |
| `OnlyDropped` | Its server runs, and only the database in it is gone, so somebody has dropped it. Nothing is restored over a server that runs | Make a new `Postgres` with [`from:`](../operate/backup-server.md) and a moment before that |
| `Contradiction`, `Missing`, `RoleTaken`, `NoSuchExtension`, `NoSuchVersion`, `ReservedName`, `UnknownStep` | A database cannot be made like this | Correct the `Postgres` object |
| `NoBackup`, `BadSource`, `NoSource`, `LongName`, `NotMoved` | `backup`, `from`, `movedTo` or the name of a database does not fit. Only with the class `production` (planned) | Correct the `Postgres` object as the sentence says |
| `NotUnderstood` | An entry in the state of a database cannot be read. It says which backups are still needed, so nothing is changed; programs go on. A deleted database stays until the entry can be read | Did an older release take over from a newer one? Go back to the newer one |
| `NotInBackup`, `OtherCopy` | The backup or the copy does not hold the database that was expected, so nothing was taken over (planned) | Is it the right object in `from`? |

## Files and commits

| Name | What happened | What to do |
|---|---|---|
| `BadFiles`, `Unreadable`, `Broken`, `BadSettings`, `BadRule`, `BadWorkflow` | A mistake in a file. **Nothing was changed** | [`kermanich check`](../develop/check.md) shows all of them with their lines |
| `NotTrusted`, `NoRepository`, `ManagedByGit` | The installation does not take files from there, or only from Git | [sources.yaml](settings.md#etc-kermanich-sources-yaml) |
| `HistoryChanged` | The branch was rewritten | Look at it, then `kermanich source accept` |
| `NameTaken`, `Exists`, `BadFolder` | The name or the folder belongs to something else | Take another one |
| `NeedsReplacement` | The change is only possible with a new object | Make a second one, and move over |
| `KindNotServed`, `UnknownType`, `NoEngine` | Nobody here knows the kind | Spelling, or an add-on that is not installed |
| `UnknownOperation`, `UnknownParameter`, `EmptyParameter`, `BadInput` | An operation, a job or a workflow does not know what you gave it | `kermanich explain <kind>` |
| `LooksLikeASecret`, `SecretInFile` | A value in a file looks like a password | Put it into a [Secret](../concepts/secrets.md) |
| `CannotEdit`, `CannotChange`, `CannotWrite`, `CannotRead`, `CannotFind`, `CannotSend`, `File`, `Files`, `Unwritable` | A file, or the thing itself, cannot be read or changed | Rights and room on the disk |
| `NoChange`, `NoMessage`, `Merge`, `BadFile`, `BadPath` | A commit from the console cannot be made like this | See the sentence |
| `BranchMoved`, `Moved`, `PlanChanged`, `Conflict`, `PushRefused`, `GitFailed` | Somebody else was faster, or Git said no. Nothing was committed | Look at the plan again, and repeat |

## Who you are and what you may

| Name | What happened | What to do |
|---|---|---|
| `WouldStop` | A role or a share, or taking one away, would stop names or accounts that are in use. Nothing was changed | `--keep` or `--yes`: [Before the first role](../operate/people.md#before-the-first-role) |
| `NotAllowed`, `Forbidden` | Your role is not enough | [Roles and rights](roles.md). An owner gives it |
| `NoRole`, `RightsChanged` | You have no role, or it has just changed | Sign in again, or ask an owner |
| `SignedOut`, `SignInEnded`, `SignIn`, `Blocked` | Your sign-in is over, took too long, or is refused | `kermanich signin`. `Blocked`: an owner has shut out this name, with its keys and roles. An owner can undo it with `kermanich person unblock <name>` |
| `Provider`, `NoProvider`, `NoClientSecret` | The sign-in provider does not answer or is not set up | [Signing in with your provider](../operate/people.md#signing-in-with-your-provider) |
| `KeyTaken`, `BadKey`, `WrongKey`, `WrongUser`, `Nobody`, `NotRoot` | The key or the user is not the right one for this | See the sentence |
| `NoToken`, `NoTokenKey`, `NoIssuer`, `NotPublished`, `TooEarly` | Tokens for others are not set up, or a key is still needed | [Tokens for others](../operate/tokens.md) |
| `OverLimit`, `TooMany`, `TooLarge`, `TooLong` | More than a limit allows | [Limits](limits.md) |
| `NoReason` | This needs a word why | Add `--why` |
| `WhichOne` | Several earlier namespaces with this name have left backups | Name one of those in the sentence: `--old <ID>` |

## Machines and members

| Name | What happened | What to do |
|---|---|---|
| `NoLeader`, `NotLeader`, `Unavailable` | No member leads at this moment. From `kermanich doctor` about OpenBao: the one on this machine has no contact | Wait some seconds. If it stays: [Members are lost](../operate/lost-members.md), and for OpenBao alone [its last part](../operate/lost-members.md#only-openbao-has-no-contact) |
| `SecretsMissing`, `SecretsNotKnown` | `kermanich member alone` found on a copy that a secret is missing on this machine, or could not find out. **Nothing was changed** | Keep the disks of the other members: [The last one goes on alone](../operate/lost-members.md#3-let-the-last-one-go-on-alone) |
| `Unreachable`, `Timeout`, `Silent`, `NoStore`, `NotReached` | No answer. **That does not say whether something was done** | Look before you repeat it. Does `kermanich-core` run? |
| `BadToken`, `BadCode`, `WrongCode`, `NotAccepted`, `Late`, `NeedsKeys` | A machine wants to join, and token or code are wrong or too old | Begin again: [Add a machine](../operate/add-machine.md) |
| `BadAddress`, `BadTunnelKey`, `NoNodeKey`, `Full` | The address or the key of a machine cannot be used | See the sentence |
| `NotLost`, `OtherBoot`, `NotDrained`, `CoreMember`, `Confirm` | It is not safe to go on: the machine lives, or is still needed | Do first what the sentence says |
| `NotHere`, `NotHeld`, `NotYet`, `NotNow`, `NotPossible`, `NotSupported`, `NotDeclared`, `NotActive`, `NotDeleted`, `NotAQuestion` | That does not fit the state in which things are | `kermanich why` or `kermanich status` shows the state |
| `UpgradeNotFinished`, `OldCore`, `OldAgent`, `Upgrade` | A program is older than the other | [Upgrade, and back](../operate/upgrade.md) |
| `NoPowerControl`, `BadPowerControl`, `PowerState`, `NotSwitched`, `SameController` | The controller of the machine is missing, answers strangely, did not switch, or is that of another machine | [The core cannot switch a machine off](../alerts/machine-power.md) |
| `Busy`, `Running`, `Changed`, `RateLimited`, `Throttled` | Something else is at it. It is tried again, or you repeat it | Wait |
| `Waits` | It waits for something that the sentence names | |
| `NoReceiver` | Nobody is told of alerts | [How you are told](../alerts/index.md#how-you-are-told) |
| `NoPort`, `Unused` | `connect` or `exec`: no such port, or closed after an hour without use | |

## Secrets and backups

| Name | What happened | What to do |
|---|---|---|
| `OpenBaoDown`, `OpenBao`, `NotSure` | OpenBao does not answer or is locked | `systemctl status openbao`, `kermanich doctor` |
| `NoKey` | The secret of a Postgres server has no usable key for orders to its copies. Only with the class `production` (planned) | |
| `NoAudit` | It could not be written down who gets a secret, so nobody gets it | Room on the disk of the member |
| `BackupMissing` | The backup that you chose in `kermanich answer … from-backup` is not there any more, or this volume cannot begin with it. Nothing was made | The question comes again and names the backup that there is. [Backup of volumes](../operate/volume-backup.md#3-bring-it-back) |
| `NoMemory` | The machine is too small to bring so many files back | It needs about 1 GB for each million files. Take a larger machine, or `create-empty` |
| `NoPlacements`, `NotStored` | The courier does not know the copy or the value yet | Wait. If it stays: does the core run? |
| `Backup`, `Setup`, `Damaged` | The backup or the setup did not go through | See the sentence. `kermanich setup` can be repeated |

## Names and certificates

[Certificates](../operate/certificates.md) tells the whole way, and [this page](../alerts/certificate.md) what to do when one runs out. Meanwhile the old certificate stays in use, and the next try comes by itself, later each time.

| Name | What happened | What to do |
|---|---|---|
| `NotReachable` | For an hour the name did not lead to your machines from outside, or somebody else answered there | Do the records of the name show the addresses of the `Entry`? Is port 80 open from the internet? |
| `Zone` | The record that proves the name could not be written, or the servers of the zone do not all show it | The sentence names the server or the secret. Look at the `Zone` with `kermanich get` |
| `NameServer` | Your name server does not answer, or says no to the change | Is the address right? May this key change the zone? The log of the name server says more |
| `Cloudflare` | Cloudflare says no | May the token edit the DNS of this one zone, and is the number of the zone right? |
| `BadCertificate` | A certificate that you brought cannot be used | The sentence says what is wrong: the order of the chain, a key that does not belong to it, another name, or an end that has passed |
| `AlreadyReplaced` | The service was told before that this certificate has been renewed | Nothing. The next try leaves that out |
| `NoAuthority` | There is no common root yet | It is made with the first `Route`. After an upgrade it comes only after `kermanich upgrade finish` |

## Releases

| Name | What happened | What to do |
|---|---|---|
| `Download`, `Release` | The release could not be fetched or read | Is the way to the internet open? [Install without internet](../operate/offline.md) |
| `BadSignature`, `FilesDiffer`, `OtherVersion`, `OldIndex`, `Withdrawn` | **The files are not what we have signed**, are older than those you know, or were taken back. Nothing was used | Do not go round it. [Check a release yourself](../operate/verify.md) |

## GitHub, GitLab and CI

| Name | What happened | What to do |
|---|---|---|
| `Forge`, `BadRepository`, `BadBranch`, `WeakSecret`, `Unclear` | The Git host is not set up for this, or its answer is not clear | [Plans in CI](../develop/ci.md) |
| `Fork` | A pull request from a fork is never planned by itself | A person of yours takes the change into a branch |

## Clouds

| Name | What happened | What to do |
|---|---|---|
| `NoAccount`, `OtherAccount`, `TwoRoles`, `UnknownAccount`, `NoRights`, `NoProof`, `NoBroker`, `AccessDenied` | The account is not connected, is another one, or a right is missing | `kermanich doctor aws` names what is missing |
| `ObserveOnly` | The target only looks: `manage: false` | Set it to true if you want to change something there |
| `NoShare` | The target may change the account, but the namespace has no share of it. Nothing is changed there | An owner of `/` runs the command that `kermanich why` shows. [Before the first role](../operate/people.md#before-the-first-role) |
| `OwnedByOthers`, `NotOurs`, `NotOurMachine`, `BeingReplaced`, `NoSuchMachine`, `NotACopy` | The thing there is not ours, or not the one we know. **It is not touched** | Look at it in the console of AWS |
| `CannotManage`, `ReadOnlyType`, `NoList`, `NeedsParent`, `NotInCloud`, `CannotList`, `CallFailed` | AWS or we cannot do that with this type | [Types of AWS](aws-types.md) |
| `ChangeLimit`, `CostLimit`, `OtherMoney`, `StrangeAnswer` | A limit for costs or for changes in a time | See the sentence |
| `Impossible`, `ReservedTag`, `WaitsForDeletion`, `CannotTell`, `Gone` | AWS does not allow it, or does not say how it is | See the sentence |

## What you asked for

| Name | What happened | What to do |
|---|---|---|
| `NotClear` | Two machines have this name, for instance after a restore onto a new one. The text has their IDs | The same command with the ID in place of the name |
| `NotFound` | There is nothing with this name | Spelling, and the namespace: `-n /shop` |
| `BadName`, `BadRequest`, `Usage` | It cannot be understood as you wrote it | The sentence says what is expected |
| `Refused` | It was understood, and does not go. The sentence says why | |
| `CannotSign` | `ssh-keygen` made no signature | Is the key there? Did you touch it? |
| `WrongHost` | The console was called under a name that it does not know | [ui.yaml](settings.md#etc-kermanich-ui-yaml) |
| `NoState`, `Dev` | There is no state of Terraform at that place; the machine of `kermanich dev` does not run | See the sentence |

## Trying something out with `patch`

| Name | What is wrong | What to do |
|---|---|---|
| `NotATestInstallation` | `patch` exists only in an installation that was set up for tests, or not all members say that it is one | Set up one of its own with `kermanich setup --test`. An installation never changes from one to the other |
| `BadPatch` | The change cannot be made like this, or nothing is named that should change | See the sentence. A change looks like `copies=3` |
| `NothingChanges` | It has these values already | Nothing |
| `NotPatchable` | The object belongs to no target, was made by another object, or counts for the whole installation | Patch the object that is named, or change the files |
| `Patched` | The target has patches, and files were to be applied to it | The sentence names the way out |
| `PatchedByOther` | Somebody else is trying something out in this target | Wait, or ask them for `kermanich patch drop` |
| `NotServed` | The change is written, and a program does not run with it | `kermanich logs` of the program that is named |
| `NotServedYet` | The change is written, and within the time of `--wait` it did not serve yet | It goes on. `kermanich status` shows it |
| `Held`, `DiskClosed`, `VolumeClosed` | The namespace is being captured. Until its disks are copied, nothing starts that uses them | Wait. `kermanich env captures` shows how far it is |
| `NotClosed`, `NotThere` | A disk was opened, or its copy is not there. The capture goes on from what is true now, or gives up | Wait, then look at `kermanich env captures` |
| `NoCapture` | The capture that the pool names is not there, or is not ready | `kermanich env captures`, then correct `capture` in the `TestPool` |
| `NeverReady` | Three environments in a row did not get ready, so the pool makes no more | The sentence says what was wrong with the last one. Repair it, make another capture and name that one in the pool |
| `NoEnvironment` | None was free within the time of `--wait` | `kermanich env list` shows who has them. Wait longer, or raise `most` |
| `NotReady` | The environment is being made or reset | Wait: `kermanich env list` |
| `NotYours`, `NotTaken` | Somebody else has it, or nobody, for example because the time was over | `kermanich env take` |
| `Unfit`, `Leaving`, `DiskGone` | The environment, or its pool, is on its way out | Take another one |
| `NotInEnvironment`, `InEnvironment` | This cannot be changed in an environment, because all of them share it or it was not captured | Do it in the namespace that was captured, and make another capture |
| `WaitsForSignature` | What a test wants to change would delete data | Take another way in the test, or let somebody sign: `kermanich approve` |
| `NotText` | The value of this secret is not text, so a test library cannot get it | Let the program there use it |
| `InPool` | The pool makes and throws away this environment itself | Give it back: `kermanich env give` |
| `TooOld` | The agent on that machine does not know test environments | [Upgrade](../operate/upgrade.md) it |
| `GivenUp` | The capture could not be finished. Everything runs again | The sentence says why. `kermanich env drop <name> --namespace <namespace>`, and try again |
| `PatchUnreadable` | The core cannot read what was patched. The target stays as it is | `kermanich patch drop` goes back to the files |
| `Detached` | The folder of the target has left its repository | Bring it back |
| `EngineTooOld` | An engine is older than the core and does not know this order | Install the engine of this release: [Upgrade, and back](../operate/upgrade.md) |

## A mistake of ours, or a broken installation

| Name | What happened | What to do |
|---|---|---|
| `Bug`, `Internal`, `Protocol`, `BadAnswer`, `BadReply`, `BadChild`, `BadCall` | Two of our programs do not understand each other | Are all of the same release? `kermanich status`. Otherwise please report it, with the sentence |
| `EngineCrashes`, `EngineMistake`, `StateTooLarge` | An add-on does not work as it should. Its objects stay as they are | The log of the add-on, and a report |
| `Store`, `NotWritten` | The store could not write | Room and health of the disk: [The core on one machine does not answer](../alerts/machine-core.md) |
| `Tls`, `Authority`, `NoCertificates` | The machine lacks something that belongs to every Debian, or a certificate is broken | `kermanich doctor` |
