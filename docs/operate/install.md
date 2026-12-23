# Install a production cluster

From three empty servers to a cluster that keeps what you give it. Go through [First service on one server](../try/first-service.md) and [Survive the loss of a server](../try/lose-a-server.md) first. The commands are the same, and this page has what comes on top.

## 1. Debian on each machine

By hand, from the official Debian 13 image. Installing servers over the network is (planned).

- **Disks:** the system on its own (a mirror, if there are two). Leave the disk for the store and those for volumes alone: no partitions, no file system.
- **Choose only** "SSH server" and "standard system utilities".
- **A fixed address**, and the name that you have planned.
- **SSH with keys only**, for you.

Look at each machine before you go on:

```sh skip="these are your machines"
timedatectl
lsblk
ping -c 3 <other machine>
```

The time has to be right, the disks empty, and each machine has to reach each other one.

## 2. A group for volumes

On each machine that shall hold data. `<disk>` is your disk for volumes, or the mirror that you made of two.

> Everything on that disk is lost.

```sh skip="needs a second disk. The test of the full pool makes such a group"
apt-get install -y lvm2
vgcreate data /dev/<disk>
mkdir -p /etc/kermanich
echo 'volumeGroup: data' >> /etc/kermanich/node.yaml
```

Do that before the setup. Without it volumes lie in a file of at most 50 GiB on the disk of the system.

If the machine has several addresses, write the one for the other machines into the same file: `address: 192.0.2.11`. [All settings of a machine](../reference/settings.md#etc-kermanich-node-yaml).

## 3. The first member

```sh skip="needs a second disk. Without --store-disk it runs in the guide for one server"
/root/kermanich/kermanich setup --from /root/kermanich \
  --installation <name> --address <address> --store-disk /dev/<disk>
```

- `--installation` is a name such as `prod`. It cannot be changed later.
- `--address` is how the other machines reach this one. Give it now, also if they come later: an installation that will grow begins with it.
- `--store-disk` formats that disk, and refuses one that is not empty. You can also add it later, with the same command.
- `--no-programs`: this machine only keeps the store. That is good for large clusters. With three machines let them do both.

## 4. Take the recovery keys away

`/etc/kermanich/recovery/recovery.txt` opens OpenBao, which has all secrets. Print it, or put it into the password manager of your company. Keep it in two places. **Then delete it from the machine.** Whoever has this file and a disk of yours can read everything.

You get a second key when you set up the [backup](backup.md). Keep both together, and not in the building of the servers.

## 5. The other members

As in [Survive the loss of a server](../try/lose-a-server.md#2-add-the-second-server), one after the other, with `--store-disk` as above. Then:

```sh skip="runs in the guide for three servers"
kermanich member list
kermanich doctor
```

Under `ROLE` one member `leads` and **each of the others `votes`**. A member that does not vote does not count when another one dies. All have to say `up to date`, and `doctor` should find nothing on any of them.

## 6. More machines for programs

[Add a machine for programs](add-machine.md).

## 7. Your files

Until now `kermanich apply` sent files from a machine. For production let the installation read them from Git, so that each change is known and can be taken back:

```sh skip="needs a Git server of yours"
kermanich setup --source https://git.example.com/shop.git
```

Run it on **every member**: the file `/etc/kermanich/sources.yaml` has to be the same on all of them. How to give it a login: [sources.yaml](../reference/settings.md#etc-kermanich-sources-yaml).

## 8. The rest

In this order:

1. [Storage](storage.md)
2. [Addresses for your users](addresses.md)
3. [Names and certificates](certificates.md)
4. [People and rights](people.md)
5. [Backup](backup.md)
6. [Alerts](../alerts/index.md#how-you-are-told)
7. [Updates, hardware and power](care.md)
8. [Before real users come](go-live.md)
