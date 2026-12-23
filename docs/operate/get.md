# Get the programs

How to get the programs onto your computer or a server, and how to see what the installer does before it does it.

> **No release is published yet (planned), so the addresses on this page do not work today.** Until then [build the programs](https://github.com/kermanich/core#build-it-from-source).
>
> The part for a server ran on 2026-12-22 on new virtual machines with Debian 13 and a 64-bit Intel or AMD processor, with releases that we made for the test. Nobody has tried it on ARM, and nobody has tried Homebrew.

Every way checks a signature. The key is in the installer and in the programs, so the place where a file comes from need not be trusted.

## On your computer

You get one program, `kermanich`. It checks files, shows plans and approves, and it talks to your servers.

```sh skip="needs a published release"
curl -fsSL https://kermanich.github.io/get/install.sh | sh
```

Or with Homebrew on macOS and Linux:

```sh skip="needs a published release"
brew install kermanich/tap/kermanich
```

The script puts the program into `~/.local/bin`. If your shell does not look there, it prints the line to add.

## On a server

The server needs Debian 13 and root. This installs all programs and begins an installation called `home`:

```sh skip="needs a published release"
curl -fsSL https://kermanich.github.io/get/install.sh | sudo sh -s -- --server --installation home
```

Everything after `--server` goes to `kermanich setup`. If something breaks off, run the same command again.

## Read it first

```sh skip="needs a published release"
curl -fsSLO https://kermanich.github.io/get/install.sh
less install.sh
sh install.sh --plan
```

`--plan` says what would be done, and does nothing.

## Another version

```sh skip="needs a published release"
sh install.sh --version 0.3.1
kermanich release list
```

A release that was taken back is refused, and you are told which one to take instead.

## If it stops

| It says | What to do |
|---|---|
| `signature is wrong` | Nothing was installed. Try once more. If it happens again, somebody may have changed the file: please tell us |
| `somebody shows an old one` | The list of releases is older than the one that this computer has seen. Try from another network |
| `was good until …` | The list of releases is out of date. Name the version with `--version` |
| `cannot be downloaded` | See [Install without internet](offline.md) |

## Take it away again

On your computer: `sh install.sh --remove`. On a server: [Take kermanich off a machine](uninstall.md).
