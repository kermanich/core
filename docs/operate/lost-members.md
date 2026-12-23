# Members are lost

The members keep what the cluster knows. More than half of them have to be there, or nothing can be changed. **Programs go on in any case**, but nobody replaces a program that fails.

| Lost | What to do |
|---|---|
| One of three | Nothing is urgent, but there is no reserve: [replace it](dead-machine.md#5-put-a-new-machine-in-its-place) |
| Two of three | [Below](#two-of-three) |
| All | [Everything is gone](restore.md) |

If only the core on a machine does not run, and the machine does: [The core on one machine does not answer](../alerts/machine-core.md).

## Two of three

You see that on the last member: every change is refused. `kermanich status` can still answer, or say that [the core did not answer](../reference/known-faults.md#kermanich-status-does-not-answer-after-the-machine-that-led-went-off). `kermanich member list` answers in both cases.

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

> If one of them starts again later, it still believes in the old cluster. The others refuse it, but its programs may write where the new copies write. So pull the plugs, and wipe the disks before you use the machines again.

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

It repairs the store and OpenBao, which has the secrets and counts its own members. Before that it copies both, into a folder `before-…` beside the data. It refuses while another member still takes connections.

It wants the name of this machine typed. **What only the other two had confirmed is lost.** That is usually nothing or the last second.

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

With five members, of whom three are lost, take the one that knows most: `kermanich status` on both says its revision. Switch the other one off, and run `kermanich member alone` on the one with the higher number. The other one is lost too then, and has to be installed anew.
