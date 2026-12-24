# Install without internet

How to carry a release to a server that cannot reach the internet.

> **No release is published yet (planned), so there is nothing to carry today.** Until then [build the programs](https://github.com/kermanich/core#build-it-from-source).
>
> This was tried on 23 December 2026 on a virtual machine with a 64-bit Intel or AMD processor, with a release that we made for the test. `release get` brought the image from Docker Hub, and `release check` found all of it unchanged. Then the machine was cut off from the internet, and `setup --from` the folder, the files of `kermanich init` and a `Route` worked. The installation and the packages from Debian were there before. Not tried without internet: a server that has nothing yet, `upgrade --from`, ARM, and a mirror for many servers.

On any computer that has internet and `kermanich`:

```sh skip="needs a published release"
kermanich release get --for linux-amd64 --to usb
```

That makes a folder such as `usb/v0.3.1`, with the programs of kermanich, OpenBao, GoBGP and restic. The signature of all of them has been checked. Take `--for linux-arm64` for ARM. Without `--for` you get both.

The image of the proxy, Envoy, comes along from Docker Hub, about 45 MB for each kind. Every `Route` needs it, and every service whose port says `protocol: http` or `grpc`.

- **Your company has a mirror of Docker Hub?** `--registry registry.example.com/docker-hub`. Nobody has to trust it: the signed release names the image by its checksum. A mirror that wants a login does not work yet (planned).
- **Docker Hub gives out no more for now?** The command says so and ends with code 1. The folder can be used, and only the proxy is missing. Run the same command again later. It goes on where it stopped.

Take the command line along too, if the server does not have it: add `--cli linux-amd64`, and unpack `kermanich-cli-….tar.gz` on the server.

For a [backup server](backup-server.md), add `--backup-server`: the S3 server that it installs lies in the same folder then.

On the server:

```sh skip="needs a published release"
./kermanich release check v0.3.1
sudo ./kermanich setup --from v0.3.1 --installation home
```

An installation that is there already takes the same folder:

```sh skip="needs a published release"
kermanich upgrade --from v0.3.1
```

The servers take the proxy from the folder too. Nothing has to be set for that.

**Debian packages.** `setup` installs some packages from Debian. The server needs a mirror of Debian in your network for that, or the packages must be there already. `kermanich release get` does not bring them along yet (planned).

**Images** of your services come from a registry that the servers can reach.

## A mirror for many servers

Any web server will do. It needs the files of <https://kermanich.github.io/get/> and a folder `v0.3.1` for each release, as `kermanich release get` makes them, with the image of the proxy. Then:

```sh skip="needs a mirror"
sudo KERMANICH_MIRROR=https://mirror.example.com sh install.sh --server --installation home
```

Nobody has to trust the mirror. It cannot change a program, and it cannot offer an older list of releases than a machine has already seen.
