# Install without internet

How to carry a release to a server that cannot reach the internet.

> **No release is published yet (planned), so there is nothing to carry today.** Until then [build the programs](https://github.com/kermanich/core#build-it-from-source).
>
> `setup --from` a folder ran on 2026-12-22 on a virtual machine that could not reach the internet, with a 64-bit Intel or AMD processor and a release that we made for the test. The installation and the packages from Debian were there before. The files of `kermanich init` ran there too. A server that has nothing yet, ARM and a mirror for many servers were not tried without internet. `release get` and `release check` have only been tested with made-up releases, not on a server.

On any computer that has internet and `kermanich`:

```sh skip="needs a published release"
kermanich release get --for linux-amd64 --to usb
```

That makes a folder such as `usb/v0.3.1`, with the programs of kermanich, OpenBao and GoBGP. The signature of all of them has been checked. Take `--for linux-arm64` for ARM. Without `--for` you get both.

Take the command line along too, if the server does not have it: add `--cli linux-amd64`, and unpack `kermanich-cli-….tar.gz` on the server.

On the server:

```sh skip="needs a published release"
./kermanich release check v0.3.1
sudo ./kermanich setup --from v0.3.1 --installation home
```

An installation that is there already takes the same folder:

```sh skip="needs a published release"
kermanich upgrade --from v0.3.1
```

**Debian packages.** `setup` installs some packages from Debian. The server needs a mirror of Debian in your network for that, or the packages must be there already. `kermanich release get` does not bring them along yet (planned).

**Images** of your services come from a registry that the servers can reach.

**The proxy for a `Route` and for services that speak `http`** is Envoy, and its image comes from Docker Hub. Without it no `Route` answers, and no service whose port says `protocol: http` or `grpc`. Copy the image into your registry, and name it on every machine in `/etc/kermanich/node.yaml`, as `envoyImage`. While it is missing, `journalctl -u kermanich-node` says which one is wanted. `kermanich release get` does not bring it along yet (planned).

## A mirror for many servers

Any web server will do. It needs the files of <https://kermanich.github.io/get/> and a folder `v0.3.1` for each release, as `kermanich release get` makes them. Then:

```sh skip="needs a mirror"
sudo KERMANICH_MIRROR=https://mirror.example.com sh install.sh --server --installation home
```

Nobody has to trust the mirror. It cannot change a program, and it cannot offer an older list of releases than a machine has already seen.
