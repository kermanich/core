# Check a release yourself

How to check the signature of a release with tools that are not ours, and what the signature does and does not say.

> **No release is published yet (planned), so there is nothing to check today.** Until then [build the programs](https://github.com/kermanich/core#build-it-from-source).
>
> That the installer and `upgrade` refuse a changed program and a list with a strange signature was tried on virtual machines. The two commands of step 3 ran on 2026-12-23 on a virtual machine with Debian 13, with a release that we made for the test. Nobody has tried `gh attestation verify`, or got the key from the published page.

The installer, `setup` and `upgrade` do this each time. By hand you need `ssh-keygen` and `sha256sum`.

1. Get the key from two places that you trust, and compare them: `core/release/keys` in the source, and the page <https://kermanich.github.io/get/>. Save the line that begins with `main` as `keys`.
2. Get `release.txt`, `release.txt.sig` and the archive that you want from the page of the release at GitHub.
3. Check the signature, and then the archive:

```sh skip="needs a published release"
ssh-keygen -Y verify -f keys -I main -n release@kermanich -s release.txt.sig < release.txt
sed -n 's/^file \([0-9a-f]*\) [0-9]* /\1  /p' release.txt | sha256sum -c --ignore-missing
```

The first has to say `Good "release@kermanich" signature`, the second `OK` behind the name of your archive.

## What it says

- **The signature** says that whoever holds the key wanted exactly these files as this release. The key is not at GitHub, and it asks its owner each time.
- **The attestation** says that GitHub built them from the sources of that tag: `gh attestation verify <file> --repo kermanich/core`.
- **You can build them again** and compare: `core/release/build.sh <version> <folder>` in the source. A release is signed only after it was built on two machines and both were the same, byte for byte.

It does not say that the programs have no mistakes.

## What is inside

`kermanich-<version>.spdx.json` lists every part with its version and licence. `kermanich-<version>-licences.txt` has the texts. OpenBao is under the MPL-2.0 and comes unmodified. Its source is a file of the same release.
