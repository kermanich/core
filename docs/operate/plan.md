# Plan your servers

What to buy, how to connect it, and what to decide before the first installation. The numbers are what kermanich needs. Your own programs come on top.

> **Missing for production on your own servers today:** copies of a Postgres database on several machines (planned). [Before real users come](go-live.md) has the whole list.

## How many machines

| Machines | What it survives |
|---|---|
| 1 | Nothing. Good for trying and for tests |
| 2 | Not better than one: if one is lost, nobody can tell which of the two is right, and nothing moves |
| **3** | **One dead machine. The smallest production** |
| 5 with 5 members | Two dead machines |
| more | As many programs as you like. Three or five of them are members, the others only run programs |

**Members** keep the settings and the state of everything. More than half of them have to be there, or nothing can be changed. Programs go on without them.

Plan so much room that everything still fits when one machine is gone. With three machines that means: use two thirds.

## Each machine

| | A member | Only programs |
|---|---|---|
| Processor | x86-64 or ARM64 | the same |
| Memory for us | 1.3 GiB of 8, 2.4 GiB of 16 | 0.5 GiB of 8, 0.8 GiB of 16 |
| System | Debian 13, nothing else on it | the same |
| Disk for the system | SSD, 40 GiB or more, two as a mirror | the same |
| Disk for the store | **one of its own**, SSD, 20 GiB | none |
| Disk for volumes | SSD, as an LVM group | the same |

- **ECC memory.** Only it can tell you that it is broken. Without it a bad module spoils data and nobody knows.
- **SSDs that survive a power cut** (with "power loss protection") for the store and for databases. The store waits for the disk at every change.
- **A disk of its own for the store.** Otherwise a program that writes much makes every change slow. It must be empty.
- **A management controller** (BMC with Redfish), so that a lost machine can be switched off without a walk. So far that was tested with simulated controllers only.
- **A TPM 2.0**, so that the keys of a machine open nothing on another one.
- **Two power supplies** on different circuits, and a UPS that Network UPS Tools knows.

## Both kinds of processors

The simplest is one kind for all machines. x86-64 (`amd64`) and ARM64 (`arm64`) can be mixed, but nobody has run such an installation yet. If you want it:

- **Every image has to exist for both.** kermanich does not look for which processors your image was made. A copy can be put on a machine where it cannot run: [how to avoid that](../reference/known-faults.md#an-image-for-one-processor-only-in-a-mixed-installation).
- **Our PostgreSQL for production (planned) will exist for `amd64` only.** The core puts it only on such machines. So have enough of them for all copies of the database, also when one is gone.
- `kermanich node list` shows the processor of each machine.
- An upgrade needs [the programs for both](upgrade.md#2-see-what-would-happen).

## Mirror or not

kermanich makes no mirror of the disks in a machine, and a `Volume` on a machine is on that machine only. So decide for each kind of data:

| Way | What it survives |
|---|---|
| A mirror (Linux `md` or the controller) below the LVM group | One dead disk |
| Copies by the program itself, as numbered copies of a [StatefulService](../reference/kinds/StatefulService.md) | One dead machine |
| [A Ceph cluster that you run](storage.md#ceph) | One dead machine. The program starts elsewhere with its data |
| Copies outside, made by you | A fire, and a person's mistake |

You need the last one in any case.

## The network

- **All machines reach each other** directly, without NAT between them. [These ports](../reference/ports.md) have to be open between them.
- **No address of 100.64.0.0/10** in your own network. We use it inside.
- **Two ports for each machine**, to two switches, as a bond that you set up in Debian.
- **An address for your users** that moves when a machine fails: [Addresses](addresses.md). It has to be free, and outside of what DHCP gives away.
- **A network of its own for the management controllers**, which only members and you can reach.
- **The right time.** Debian does that by itself with `systemd-timesyncd`. Look with `timedatectl`.

## Places

If machines stand in different rooms or racks, give each one a zone when it joins. Copies then go to different zones first.

**Take three zones or one, not two.** If one of two is silent, nobody can tell a dead zone from a broken cable, and nothing moves. The members have to be in three zones too.

## Names

Give a machine a name that says nothing about its work, such as `m1`. A dead machine is replaced under a new name, so do not begin again at 1.

## Next

[Install a production cluster](install.md).
