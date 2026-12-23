# Take kermanich off a machine

How to remove kermanich from a server, what it leaves there, and when it refuses.

> This ran on 2026-12-22 on virtual machines with Debian 13 and a 64-bit Intel or AMD processor: on one machine of two, on the last one with and without its store, and once more after it was killed in the middle. Nobody has tried it on ARM.

Look first. This changes nothing:

```sh skip="its test is e2e/release"
kermanich uninstall --plan
```

Then, on a terminal, type the name of the machine when it asks:

```sh skip="its test is e2e/release"
kermanich uninstall
```

If it breaks off, run it again. It goes on where it was. What it did is in `/var/log/kermanich-uninstall.log`.

## One machine of several

If `m2` is a member, look at `kermanich member list` first. Every other member has to say `up to date`, and if one of them has only just joined, wait at least a minute. [Why](../reference/known-faults.md#two-members-are-up-and-nobody-leads).

The others have to let it go first. On another machine:

```sh skip="its test is e2e/release"
kermanich node drain m2 --why "it goes away"
kermanich member retire m2
kermanich node remove m2
```

Leave out `member retire` if `m2` only runs programs. Then `kermanich uninstall` on `m2` removes everything, the copy of the store too, because the others have it.

## The last machine

The programs go. **The store, the secrets and their keys stay**, because nobody else has them. `kermanich setup` on this machine then goes on with the same installation.

To let them go too, somebody who may [approve a loss](approvals.md) for `/` has to sign:

```sh skip="its test is e2e/release"
kermanich uninstall --with-store
```

It prints what to sign and the command for afterwards. The signature is good for this machine and for an hour. If there are volumes on it, they are named there one by one, and go too.

## When it refuses

| It says | Why, and what to do |
|---|---|
| `still counts on this machine` | Another machine knows it. Follow the commands that it prints |
| `nobody can tell whether …` | No core answers. Start it: `systemctl start kermanich-core kermanich-node`. If there really is no other machine any more, add `--last-machine` |
| `volumes lie on this machine` | There is data on its disks. `kermanich get Volume` shows whose it is. Take the volumes out of Git, and approve that the data goes. On the last machine `--with-store` lets everything go at once |
| `is mounted there` | You have mounted something in one of our folders. Take it out |

## What stays

- Debian packages that `setup` has installed. Something else may use them by now.
- A volume group that you made yourself. An empty pool of ours may be in it, and the log has the command that removes it.
- Some settings of the kernel, such as IP forwarding, until the machine starts again.
- The log of the removal.
