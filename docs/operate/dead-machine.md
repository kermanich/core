# A machine is dead

A server does not answer any more. This page says what goes on without you, what waits for you, and how you replace the machine without losing more than its disks.

<!-- given stop -->

<!-- test m1
mkdir -p /root/shop/targets/home
printf 'target: %s\ninstallation: home\nnamespace: /shop\n' "$(kermanich id)" > /root/shop/targets/home/target.yaml
cat > /root/shop/targets/home/volume.yaml <<'Y'
kind: Volume
name: notes
spec: {size: 1Gi}
Y
cat > /root/shop/targets/home/service.yaml <<'Y'
kind: Service
name: notes
spec:
  copies: 1
  oneVersionOnly: true
  pod:
    containers:
      main:
        image: docker.io/library/busybox@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028
        command: [sleep, "1000000"]
        user: 1000
        resources: {cpu: 20m, memory: 16Mi}
  uses:
    - {ref: Volume/notes, at: /data}
Y
kermanich node close m1 --why "the disk of this test belongs on m2"
kermanich node close m3 --why "the disk of this test belongs on m2"
kermanich apply /root/shop/targets/home
-->

<!-- test m1 until=5m
kermanich get Service/notes
---
Service/notes in /shop: ready
…
-->

<!-- test m1
kermanich node open m1
kermanich node open m3
-->

<!-- test host
<stop>-m2
-->

> **First: do not hurry.** Services go on elsewhere by themselves. The one step that can destroy data is to say "it is dead" while it still runs somewhere. That is step 3.

## What happens without you

| After | What happens |
|---|---|
| about 1 second | The other machines send no new calls there. In very large installations it takes a few seconds |
| 15 seconds | The machine is `silent`. It gets nothing new |
| 30 seconds | It is `lost`. Copies of a `Service` start on other machines, if there is room |
| 1 minute later | The urgent alert "the machine m2 is lost" goes out |

If more than a third of all machines go silent together, nothing moves. Then the fault is probably in the network, and moving everything would make it worse. With only two machines this is always so.

These wait for you:

- **Everything with a disk on that machine**: a `Volume`, the numbers of a `StatefulService`, a `Postgres`. The data is there and nowhere else.
- **The store**, if the machine was one of three members. The other two go on. If one more fails, nothing can be changed until one of them is back.

## 1. Look

On any other member:

```sh m1 until=2m
kermanich node list
```

```out
NAME  STATE  …
m1  ready  …
m2  lost  …
m3  ready  …
…
```

| State | Meaning | Go to |
|---|---|---|
| `silent` | No sign for 15 seconds | Wait a minute |
| `unreachable` | We do not hear it, but a neighbour does. Its copies work | The network, not the machine |
| `lost` | Nobody hears it. Nobody knows whether it still runs | Step 2 |
| `off` | Its power was taken through its management controller, and that was read back | Step 2 |
| `barred` | It counted as off and still ran. Programs may have run twice | Start the machine again |

What does not work now, and why:

```sh m1
kermanich status
```

```out
…
```

## 2. Can it come back?

Go to the machine, or to its management controller. Look at power, network cable and screen.

**If you can start it, do that, and you are done.** It finds its disks and its copies again by itself. Its state becomes `ready`, and the alert ends within 5 minutes.

If the core knows the controller of the machine, it can switch it on:

```sh skip="needs a server with a management controller. So far this ran against a simulated one only"
kermanich node power on m2 --why "it was off, and the disks are fine"
```

**If only the mainboard is broken, move the disks** into the same kind of server. Then the machine is the same one with the same data. If its keys were sealed in the old TPM, it needs new ones: [The TPM or the mainboard is gone](lost-keys.md).

Go on only if the machine or its disks never come back.

## 3. Say that it is dead

> **Take its power away first, and keep it away.** Pull the plugs, both of them. If the machine still runs and only the network is broken, the same program may soon write in two places.

```sh skip="it asks a person. The test runs the same with --boot"
kermanich node confirm-dead m2
```

It shows when the machine was heard last, whether a neighbour still reaches it, and what will start elsewhere. If it was heard a short time ago, it warns you: a machine that starts again is silent for minutes too. Then it wants the name typed, and how you know it.

<!-- test m1
boot=$(kermanich node list --json | python3 -c "import json,sys; print(next(n['boot'] for n in json.load(sys.stdin) if n['name'] == 'm2'))")
kermanich node confirm-dead m2 --boot "$boot" --why "power supply burnt, server is out of the rack"
---
…
m2  dead  …
…
-->

If you were wrong and it comes back in the same boot, it is `barred`: it gets nothing until it is started again, and an urgent alert says so.

## 4. Decide about the disks

Now every object with a disk on `m2` asks what to do:

```sh m1 until=1m
kermanich status
```

```out
…
Volume/notes in /shop: DataMissing waits for a person
…
kermanich answer <question>
…
```

| What it was | What you can do |
|---|---|
| `Volume` with a [backup](volume-backup.md) | `kermanich answer <question> from-backup` brings it back on another machine, with the files of its last backup. The question says from when that is |
| `Volume` without one | `kermanich answer <question> create-empty` makes a new, **empty** disk on another machine, and kermanich never attaches the old one again, even if the old machine comes back. Then bring your data back from your own copy |
| `StatefulService` | If other copies have the data: `kermanich operate StatefulService/<name> replace` gives the lost numbers up for good. New numbers start with empty disks, and your program copies its data from the others, if it can do that. If all copies are lost and their volumes have a backup, answer `from-backup` for each |
| `Postgres` | Its one server was there. The database asks as well. `recreate` makes an **empty** one, and you load your last dump. With `backup.to` (planned: the class for it is not open yet) `from-backup` [brings it back](backup-server.md#if-the-disks-are-lost). Copies on several machines are (planned) |

**Nothing here is urgent.** Until you answer, nothing is lost, and there is no limit in time: if the old machine starts again with its disk, the question goes away and the program goes on with its data. So leave it open as long as you may still get the server or its disk to work.

Afterwards the old content still lies on the old disk, and nothing deletes it. But only a person can read it, [by hand and with the recovery keys](https://github.com/kermanich/node/blob/main/spec7.md#2-encrypted-volumes).

> A [backup of the installation](backup.md) holds what shall run, all secrets and all settings. It does **not** hold what is in databases and volumes. A volume with `backup:` has [its own](volume-backup.md#3-bring-it-back). Copy the rest yourself.

```sh m1
kermanich answer <question> create-empty
```

## 5. Put a new machine in its place

Give it a **new name**. The old name belongs to the dead machine until it is forgotten in step 6.

If `m2` was a member of the store, add the new one as a member, as in [Survive the loss of a server](../try/lose-a-server.md#2-add-the-second-server), and then let the old one go.

> **Add first, retire then.** The new member only listens at first and does not count, so it can break nothing. `retire` then exchanges the two in one step. The other way round is refused.
>
> **`retire` is refused while another member that votes is away,** and names it. A member trusts only those that it knows, and one that is off learns nothing of new ones. Bring it back first, or take it out. If two of five are dead, name both in one order: `kermanich member retire m4 m5`.
>
> Until that is done there is no reserve: **if one of the two remaining members fails as well, nothing can be changed** until one of the old ones is back. Programs go on running, but nobody replaces what fails. So do this step soon, and do not restart the other two meanwhile. If the new machine fails, nothing is lost.

```sh m1
kermanich member add m4
```

```out
Run this on m4 within 15 minutes. …
  sudo kermanich setup --join <token4>
…
```

It waits now. On `m4` run the same command, and say where the programs are:

```sh m4 meanwhile
/root/kermanich/kermanich setup --from /root/kermanich \
  --join <token4>
```

```out
…
The code of this machine: <code4>
…
Ready
```

**Type this code on `m1`**, where the first command waits.

<!-- test m1
kermanich member accept m4 <code4>
-->

`retire` refuses as long as the new member has not caught up. Repeat it until it works:

```sh m1 until=5m
kermanich member retire m2
```

```sh m1 until=2m
kermanich member list
```

```out
NAME  ROLE  STATE  ADDRESS  RELEASE
m1  …  up to date  …
m3  …  up to date  …
m4  …  up to date  …
```

If `m2` only ran programs, take `kermanich node add m4` instead, and nothing has to be retired: [Add a machine for programs](add-machine.md).

## 6. Forget the old one

```sh m1
kermanich node remove m2
```

```out
…
```

If it says `m2 still has` something, a disk is still noted for that machine. One that was given up is kept for 7 days, or as long as `keepAfterDelete` says. Try again after that. Until then a dead machine in the list harms nobody.

## When is it over?

```sh m1 until=10m
kermanich status
```

```out
Asked: this machine
home: settled, …
…
```

- `kermanich status` says `settled`.
- `kermanich member list` shows three members, all `up to date`.
- `kermanich alert` lists nothing about `m2`.

If the old server is repaired later, install Debian on it anew and add it under a new name. Never let it start with its old disks: it would not be let in, but nobody should have to find that out.
