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
| `VolumeMissing`, `DataMissing`, `SnapshotMissing`, `SecretLost`, `KeyMissing` | What should be there is not. **Nothing new and empty is made in its place** | [A disk is dead](../operate/dead-disk.md). Do not order it again before you know why |
| `VolumeProblem`, `CannotEncrypt`, `StorageFull`, `DiskFull`, `DiskTrouble` | The disk or the pool does not do what was asked | [The disk for volumes is nearly full](../alerts/volumes-full.md), `kermanich doctor` |
| `NoStorage`, `BadStorage` | The Ceph cluster is not known or not usable | `kermanich storage ceph list` |
| `NeedsSignature`, `NotApproved`, `NoApprover`, `BadApprover`, `NotAPermit` | Data would be lost, and nobody has signed, or nobody may | [Approve a loss](../operate/approvals.md) |
| `SoftwareKey`, `LastOne`, `Approved` | A key that can be copied; the last approver cannot go; it was signed before | See the sentence |
| `StillInUse`, `InUse`, `NotEmpty` | Something else needs it | First take away what the sentence names |
| `NoPassword`, `WrongKeys`, `WrongSecret`, `NotImported`, `EmptyValue` | A secret does not have the keys that are needed here | `kermanich get Secret/<name>` shows which it has |
| `Contradiction`, `Missing`, `RoleTaken`, `NoSuchExtension`, `NoSuchVersion`, `ReservedName`, `UnknownStep` | A database cannot be made like this | Correct the `Postgres` object |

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
| `NotAllowed`, `Forbidden` | Your role is not enough | [Roles and rights](roles.md). An owner gives it |
| `NoRole`, `RightsChanged` | You have no role, or it has just changed | Sign in again, or ask an owner |
| `SignedOut`, `SignInEnded`, `SignIn`, `Blocked` | Your sign-in is over, took too long, or is refused | `kermanich signin`. `Blocked`: an owner has shut you out |
| `Provider`, `NoProvider`, `NoClientSecret` | The sign-in provider does not answer or is not set up | [Signing in with your provider](../operate/people.md#signing-in-with-your-provider) |
| `KeyTaken`, `BadKey`, `WrongKey`, `WrongUser`, `Nobody`, `NotRoot` | The key or the user is not the right one for this | See the sentence |
| `NoToken`, `NoTokenKey`, `NoIssuer`, `NotPublished`, `TooEarly` | Tokens for others are not set up, or a key is still needed | [Tokens for others](../operate/tokens.md) |
| `OverLimit`, `TooMany`, `TooLarge`, `TooLong` | More than a limit allows | [Limits](limits.md) |
| `NoReason` | This needs a word why | Add `--why` |

## Machines and members

| Name | What happened | What to do |
|---|---|---|
| `NoLeader`, `NotLeader`, `Unavailable` | No member leads at this moment | Wait some seconds. If it stays: [Members are lost](../operate/lost-members.md) |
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
| `NoPlacements`, `NotStored` | The courier does not know the copy or the value yet | Wait. If it stays: does the core run? |
| `Backup`, `Setup`, `Damaged` | The backup or the setup did not go through | See the sentence. `kermanich setup` can be repeated |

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
| `OwnedByOthers`, `NotOurs`, `NotOurMachine`, `BeingReplaced`, `NoSuchMachine`, `NotACopy` | The thing there is not ours, or not the one we know. **It is not touched** | Look at it in the console of AWS |
| `CannotManage`, `ReadOnlyType`, `NoList`, `NeedsParent`, `NotInCloud`, `CannotList`, `CallFailed` | AWS or we cannot do that with this type | [Types of AWS](aws-types.md) |
| `ChangeLimit`, `CostLimit`, `OtherMoney`, `StrangeAnswer` | A limit for costs or for changes in a time | See the sentence |
| `Impossible`, `ReservedTag`, `WaitsForDeletion`, `CannotTell`, `Gone` | AWS does not allow it, or does not say how it is | See the sentence |

## What you asked for

| Name | What happened | What to do |
|---|---|---|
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
| `PatchUnreadable` | The core cannot read what was patched. The target stays as it is | `kermanich patch drop` goes back to the files |
| `Detached` | The folder of the target has left its repository | Bring it back |
| `OldFormat` | The upgrade is not finished | `kermanich upgrade finish` |

## A mistake of ours, or a broken installation

| Name | What happened | What to do |
|---|---|---|
| `Bug`, `Internal`, `Protocol`, `BadAnswer`, `BadReply`, `BadChild`, `BadCall` | Two of our programs do not understand each other | Are all of the same release? `kermanich status`. Otherwise please report it, with the sentence |
| `EngineCrashes`, `EngineMistake`, `StateTooLarge` | An add-on does not work as it should. Its objects stay as they are | The log of the add-on, and a report |
| `Store`, `NotWritten` | The store could not write | Room and health of the disk: [The core on one machine does not answer](../alerts/machine-core.md) |
| `Tls`, `Authority`, `NoCertificates` | The machine lacks something that belongs to every Debian, or a certificate is broken | `kermanich doctor` |
