# Members are lost

The members keep what the cluster knows. More than half of them have to be there, or nothing can be changed. **Programs go on in any case**, but nobody replaces a program that fails.

| Lost | What to do |
|---|---|
| One of three | Nothing is urgent, but there is no reserve: [replace it](dead-machine.md#5-put-a-new-machine-in-its-place) |
| Two of three | [Below](#two-of-three) |
| Three of five | [The one that knows most goes on](#more-than-one-is-left-but-not-enough) |
| None, or too few to explain it, and still nobody leads | [They do not know each other](#they-run-and-nobody-leads) |
| All | [Everything is gone](restore.md) |

If only the core on a machine does not run, and the machine does: [The core on one machine does not answer](../alerts/machine-core.md).

## Two of three

You see that on the last member: `kermanich status` still answers, and every change is refused.

<!-- given stop -->

<!-- test m1
mkdir -p /root/known/targets/home
printf 'target: %s\ninstallation: home\nnamespace: /known\n' "$(kermanich id)" > /root/known/targets/home/target.yaml
cat > /root/known/targets/home/all.yaml <<'Y'
kind: Secret
name: probe
spec: {source: {import: {keys: [word]}}}
Y
kermanich apply /root/known/targets/home
echo before | kermanich secret set Secret/probe -n /known --key word
-->

<!-- test host
<stop>-m3
<stop>-m4
-->

### 1. Bring one of them back

**That is by far the best way.** One of the two is enough, and then nothing is lost: start it, repair its power, put its disks into another machine of the same kind. As soon as two members see each other, all goes on by itself.

Go on only if **both** never come back.

### 2. Take the power of the others away, for good

> If one of them starts again later, it still believes in the old cluster. The others refuse it, but its programs may write where the new copies write. So pull the plugs. **Keep their disks as they are** until the programs here have started again with their secrets and their encrypted volumes are open: if a secret is missing here, only those disks still have it. After that, wipe them before you use the machines again.

### 3. Let the last one go on alone

On the last member, as root:

```sh skip="it asks a person. The test runs the same with --yes"
kermanich member alone
```

<!-- test m1
kermanich member alone --yes
---
…
It leads alone. …
…
-->

It repairs the store and OpenBao, which has the secrets and counts its own members. It refuses while another member still takes connections.

**First it tries all that on a copy**, and asks the copy for every secret that the store names, also for the keys of encrypted volumes and of backups. The programs run on meanwhile. Only if all are there does it begin, and then it keeps both as they were, in a folder `before-…` beside the data.

If one is missing, or nobody can tell, it stops, changes nothing and names it:

```text
nothing was changed. The store names what the OpenBao here does not have: /shop Secret/db version 2
```

Then the disks of the others may be the last ones that have it. If one of the other machines can start, even for a short time, start it and wait until `kermanich member list` says `up to date` for all that run. If none can: `kermanich member alone --without-secrets "<reason>"` goes on without them. The reason goes into the audit log. **Keep those disks**, and go on with [Set the lost secrets again](#set-the-lost-secrets-again).

It wants the name of this machine typed. **What only the other two had confirmed is lost.** That is usually nothing or the last second.

#### Set the lost secrets again

Only after `--without-secrets`. **The command lists everything that is missing. Keep that list.**

**Programs that have a lost secret already go on**, also after a new start of their machine, because that machine keeps what its programs need. The same is true for an encrypted volume whose key is lost: it stays open and opens again there. But only that one machine can still open it, and nobody is asked about it. The list is the only place that names it. **Do not install that machine again and do not remove it before the files are copied:** its key goes with it, and then the files are lost.

This is also true for volumes of `class: ceph` and `class: aws`: **do not drain a machine with such a volume before the files are copied.** The disk stays on its machine then, but the drain has already stopped the program. It is down until you say `kermanich node undrain <machine>`. Do not delete such a volume either if you may want it back: `kermanich undelete` brings the disk back, but nobody can open it. This was tried only with simulated storage.

`kermanich operations` asks one question for each `Secret` whose value is gone. Lost keys of volumes and certificates stand only in the list:

| What is lost | What to do |
|---|---|
| A value that a person stored | Store it again with the command in the question: `kermanich secret set Secret/word -n /shop --key word`. That ends the question |
| A value that kermanich made | `kermanich answer <question> reissue` makes a new one. Whatever knows the old one, such as a database, has to get the new one too |
| The key of an encrypted volume | Nobody can make it again. While its machine still has it, copy the files to a new volume **now**: let the program use both for a moment. Otherwise bring the volume back [from its backup](volume-backup.md#3-bring-it-back) |
| The key of a root for certificates | Nobody can make it again. Make a new one, let people install it, and use it then: [A certificate for your own people](certificates.md#a-certificate-for-your-own-people). This was not tried with a lost key |
| The key of a certificate | The next renewal makes a new key. This was not tried with a lost key |

A program that starts for the first time and needs a lost secret waits, and `kermanich why` says for what. Everything else starts as usual.

**If a program uses two lost secrets, set them right after each other.** It gets a new copy as soon as the first one is stored, and this copy waits for the second one. With `oneVersionOnly` the old copy has ended by then, so the program is away until both are there.

### 4. Look

```sh m1 until=3m
kermanich member list
```

```out
NAME  ROLE  STATE  ADDRESS  RELEASE
m1  leads  up to date  …
```

<!-- test m1 until=3m
echo after | kermanich secret set Secret/probe -n /known --key word && echo written
---
…
written
-->

### 5. Say that the others are dead

**Do not skip this. Nothing moves until you do.** When most of the machines go silent at the same moment, the fault is more often the network than the machines, so kermanich waits for a person. Until you say which ones are dead, their programs do not start here, and a new program can stay without a copy too.

For each of the two machines: [Say that it is dead](dead-machine.md#3-say-that-it-is-dead), and [decide about its disks](dead-machine.md#4-decide-about-the-disks).

<!-- test m1 until=3m
set -e
for m in m3 m4; do
  boot=$(kermanich node list --json | python3 -c "import json,sys; print(next(n['boot'] for n in json.load(sys.stdin) if n['name'] == '$m'))")
  kermanich node confirm-dead "$m" --boot "$boot" --why "both are switched off for good"
done
-->

### 6. Have three again, today

You have one member now, so **the next fault is the end** and only the backup is left. Add two machines at once: [Survive the loss of a server](../try/lose-a-server.md#2-add-the-second-server). Then look whether [the backup](backup.md) still runs, with `kermanich doctor`.

When all works, delete the folders `before-…` in `/var/lib/kermanich` and `/var/lib/openbao`. They have your secrets.

## More than one is left, but not enough

With five members, of whom three are lost, take the one that knows most. `kermanich status` says on each of them:

```text
no core leads: … The last record here is 7-1032
```

**Compare the first number, and only if it is the same the second one.** 7-1032 is more than 6-1100. If both are the same, take any.

On the other one, as root: `systemctl disable --now kermanich-ui kermanich-core kermanich-courier openbao`. Its programs run on. Then run `kermanich member alone` on the one that knows most. What only the three lost ones had confirmed is lost, as [above](#3-let-the-last-one-go-on-alone).

Then the other one joins again as a new member: `kermanich member add <name>`, and on it the command that this prints. What it had before is moved into folders `before-…`. Nobody has to say that it is dead: it is not.

## They run, and nobody leads

`kermanich status` on one of them says that another one **is there and does not know this member**, and `kermanich doctor` has a problem in the line `members`.

This can only come from the release of 23 December 2026 or an older one: a member was off while others were replaced, and then the last one that it knew was lost. It is back now and takes the new ones for strangers. Newer programs refuse such a change.

1. **Is the lost one really lost?** If the member that led before can be started again, do that, and all goes on by itself.
2. If not: **nothing that was confirmed is lost, as long as more than half of the members run.** One of them has all of it. Find it by the last record, and go on as [above](#more-than-one-is-left-but-not-enough).

This was tried four times on five virtual machines, with the programs of 23 December 2026: two of three ran, nobody led, and `member alone` brought the last order back. Then the others joined again, and a secret could be stored. In two of these runs three secrets had been stored before, the last one seconds before the old member was taken out, and a program could read all three afterwards. In the last run the machine with an encrypted volume was started anew as well, and the volume opened with what was on it. While nobody led, no secret could be stored. **Keep the disks of the others all the same,** until your programs run with their secrets.

A member that is far behind was tried on three virtual machines with newer programs: its OpenBao was cut off, and 300 values were stored without it. `member alone` was refused there and named what was missing. When another member was back and the port was open, it got everything by itself.

In the same run the two others were then lost for good, with a stored secret, a made one and the key of a volume that only they had. `--without-secrets` went on, the programs on a fourth machine ran on and came back after a new start of it, both secrets were set again, and the files were copied from the volume without a key to a new one.

## Only OpenBao has no contact

The core and OpenBao talk to the others through different ports. If a firewall lets the core through and not OpenBao, `kermanich member list` says `OpenBao: cut off` for that member after some seconds. `kermanich member retire` is refused then, because the others may be the only ones that have a secret. `OpenBao: silent` is something else: there the OpenBao of that member does not answer at all. **With the release of 23 December 2026 or an older one** the list can still say `up to date` in this state, so look with `doctor` before you retire a member. As root on each member:

```sh skip="only when a port between the members is closed"
kermanich doctor
```

The line `OpenBao` then says `unlocked, but it sees no member that leads`.

| Where it says so | What is wrong | What to do |
|---|---|---|
| On one member | That one is cut off. The others go on without it | Open [8201/tcp](../reference/ports.md) between all members, both ways |
| On all members | None of them sees more than half. No secret can be stored | The same. Or start the machines that `doctor` cannot reach |

**Until it is repaired, a secret that this member gives out can be an old one**, and nothing new can be stored through it. It needs up to 15 seconds to notice, and it goes on by itself when the way is open.

This was tried on three virtual machines, with the port 8201 closed on one of them.
