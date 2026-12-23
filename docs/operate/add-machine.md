# Add a machine for programs

More room, without one more member. The new machine runs programs and does not keep the store.

You need an empty Debian 13 that reaches the others on [these ports](../reference/ports.md), and the programs in `/root/kermanich` there. Here it is called `m5`.

If it shall hold volumes, make the [group for them](install.md#2-a-group-for-volumes) first.

## 1. Ask for a place

On a member:

```sh m1
kermanich node add m5
```

```out
Run this on m5 within 15 minutes. …
  sudo kermanich setup --join <token>
…
```

It waits now. If your machines stand in different rooms, add `--zone <room>`.

## 2. Join

On the new machine run the same command, and say where the programs are:

```sh m5 meanwhile
/root/kermanich/kermanich setup --from /root/kermanich \
  --join <token>
```

```out
…
The code of this machine: <code>
…
```

It installs the packages and the programs, and then shows that code. **Type it on the member**, where the first command waits.

<!-- test m1 until=1m
kermanich node accept m5 <code>
-->

The machine gets no store, no secrets and no keys of the installation.

## 3. Look

```sh m1 until=2m
kermanich node list
```

```out
NAME  STATE  …
…
m5  ready  …
…
```

Programs go there when something new starts. Copies of a `Service` move over one by one if they are crowded elsewhere.

## Take a machine away again

```sh m1
kermanich node drain m5 --why "we need it elsewhere" --wait
```

```out
…
```

What has a disk there does not leave by itself. `kermanich node list` says what is still there. When nothing is:

```sh m5
systemctl stop kermanich-node
```

```sh m1 until=3m
kermanich node remove m5
```

Before the machine does anything else, [take kermanich off it](uninstall.md). If it leaves your hands, erase its disks: they had your secrets.

## Make it a member, and back

- **It shall keep the store too:** on a member `kermanich member add m5`, and on `m5` the command that it prints. It stays the same machine, and its programs go on.
- **It shall not any more:** `kermanich member leave` on that machine. It leaves only when another member has said that this one is out, and goes on running programs.

Both are tested with real cores, but not on machines yet.
