# Try it on your own computer

> **No release is published yet (planned)**, so `kermanich dev up` has nothing to download, and as it stands below it ends with `this program is no release`. Until then [build the programs](https://github.com/kermanich/core#build-it-from-source) on a computer with Linux. Then use `built/server-linux-amd64/kermanich` as the command `kermanich` on this page, and name the folder at the first start:
>
> `kermanich dev up shop/targets/laptop --from built/server-linux-amd64 --unsigned`
>
> A Mac with an Apple processor needs the folder `server-linux-arm64`, built on Linux with such a processor, and [the program for a Mac](https://github.com/kermanich/core#build-it-from-source) beside it.
>
> It is tested on Linux with a 64-bit Intel or AMD processor. On a Mac it ran once, on 22 December 2026, with an Apple processor and one version of macOS; going to sleep and waking up ran the day after. Not tried there: `kermanich dev trust`, `--image`, that `http` leads to `https`, an older macOS, and an Intel processor.

`kermanich dev up` makes a whole installation in a small virtual machine on your computer. You use the same files and the same commands as on servers. Nothing in it can reach a real installation.

## What it needs

| | Linux | Mac |
|---|---|---|
| System | a processor with virtualization, and the right to use `/dev/kvm` | macOS 13 or later |
| Programs | QEMU, `curl`, `xz`. If one is missing, the command tells you how to install it | nothing |
| Memory | a quarter of what the computer has, at most 8 GiB. It needs 12 GiB in the computer, or `--memory 3Gi` | the same |
| Disk | 12 GiB free | the same |
| Internet | for the first start, and for images that never ran there | the same |

## Start

```sh skip="needs a computer with KVM. A test of its own does this"
kermanich init shop --starter service --installation laptop --name shop --host shop.localhost
kermanich dev up shop/targets/laptop
```

The first start downloads Debian (about 220 MB) and more, and installs everything. After the download of Debian it took about two minutes on our test computer, and each start after that about ten seconds. The VM then takes about 4 GB of your disk. `installation:` in the `target.yaml` gives the name. Names that end with `.localhost` lead to your own computer in every browser, so the service is at `https://shop.localhost`.

`kermanich dev status` says at which ports it answers. On Linux an ordinary user may not have 80 and 443, so it takes 8080 and 8443, and tells you how to change that. Until then the service is at `https://shop.localhost:8443`, and `http://shop.localhost:8080` leads there.

## Work on your files

```sh skip="needs a computer with KVM. A test of its own does this"
kermanich dev up shop/targets/laptop --follow
```

It applies the files again after each change. A mistake is shown with its file and line, and what runs goes on.

An image that you have just built needs no registry:

```sh skip="needs a computer with KVM. A test of its own does this"
kermanich dev up shop/targets/laptop --follow --image registry.example.com/shop=shop:dev
```

It takes `shop:dev` from Docker or Podman on your computer wherever the files say `registry.example.com/shop`. The files stay as they are.

All other commands go to the virtual machine as long as this computer knows no other installation. With a key to a real one, add `--dev`. `kermanich status` says in its first line where it asked.

## Let the browser trust it

The certificates come from an authority inside the virtual machine, so a browser warns.

```sh skip="needs a computer with KVM. A test of its own does this"
kermanich dev trust
```

It asks first. Whoever controls this virtual machine could then show your computer a false certificate for any name. `kermanich dev trust --remove` takes it back.

## What it takes, and how to get it back

| | |
|---|---|
| On Linux | memory that the virtual machine does not use goes back to your computer all the time |
| On a Mac | after 30 minutes without use it goes to sleep, sooner if memory is short, and gives all of it back. The next command or request wakes it up. Jobs with a schedule do not run meanwhile. `--awake` turns this off. It needs macOS 14 |
| `kermanich dev down` | stops it. Everything in it stays |
| `kermanich dev reset` | back to the state after the installation. What you applied is gone |
| `kermanich dev remove` | takes everything away: the virtual machine, its disks, its folder |

If less than 1 GiB of your disk is free, it stands still until there are 2 GiB.

## What is different from servers

- One machine, so nothing survives its end.
- A database is `class: dev`: one server without copies.
- A `Bucket` and a queue have no class for a computer like yours (planned).
- Objects of a cloud are not made. `dev up` names each one that it leaves out.
- A package that is pinned to a commit does not work, because there is no repository inside.
- On Linux, programs inside can reach services that listen on `127.0.0.1` of your computer, at the address 10.0.2.2. Run only what you would also run outside of it.

Every option: [`dev`](../reference/commands.md#kermanich-dev).
