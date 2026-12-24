#!/bin/bash
# Usage: apt.sh <folder with all .deb files> <new folder> [<key>]
# Makes the apt repository `<new folder>/apt`: https://kermanich.github.io/get/apt, suite `stable`.
# The packages of at most the two newest releases: GitHub Pages takes 1 GB. Only `dists` and `kermanich.gpg` go into the
# repository kermanich/get; site.sh there gets the packages from the releases.
# `apt.sh --renew <folder>/apt <key>` gives the same lists another 120 days.
# <key>: fingerprint of an OpenPGP key that `gpg` of this machine can use. Without it the lists stay unsigned, and
# `apt.sh --sign <folder>/apt <key>` signs them later, on the machine that reaches the key.
set -euo pipefail
# Before anything is made: half a repository looks like a whole one.
need() {
    local t m=""; for t in "$@"; do command -v "$t" > /dev/null || m="$m $t"; done
    [ -z "$m" ] || { echo "missing:$m. On Debian and Ubuntu: sudo apt-get install apt-utils gnupg xz-utils" >&2; exit 1; }
}
sign() {
    (cd "$1/dists/stable" && rm -f InRelease Release.gpg
        gpg --batch --yes --local-user "$2!" --digest-algo SHA512 --clearsign -o InRelease Release
        gpg --batch --yes --local-user "$2!" --digest-algo SHA512 --armor --detach-sign -o Release.gpg Release)
    gpg --batch --export "$2" > "$1/kermanich.gpg"
}
# apt refuses a list that is older than the one it has, or older than 120 days, as `kermanich` does with index.txt.
release() {
    (cd "$1" && apt-ftparchive -o APT::FTPArchive::Release::Origin=kermanich -o APT::FTPArchive::Release::Label=kermanich \
        -o APT::FTPArchive::Release::Suite=stable -o APT::FTPArchive::Release::Codename=stable \
        -o "APT::FTPArchive::Release::Architectures=amd64 arm64" -o APT::FTPArchive::Release::Components=main \
        -o "APT::FTPArchive::Release::Valid-Until=$(LC_ALL=C TZ=UTC date -d '+120 days' '+%a, %d %b %Y %H:%M:%S UTC')" \
        release dists/stable > new && mv new dists/stable/Release)
}
if [ "$1" = --renew ]; then rm -f "$2/dists/stable/InRelease" "$2/dists/stable/Release.gpg" "$2/dists/stable/Release"; release "$2"; sign "$2" "$3"; exit; fi
if [ "$1" = --sign ]; then sign "$2" "$3"; exit; fi
need apt-ftparchive gzip xz; [ -z "${3:-}" ] || need gpg
debs=$(cd "$1" && pwd); mkdir -p "$2"; r=$(cd "$2" && pwd)/apt; mkdir -p "$r/pool"
cp "$debs"/*.deb "$r/pool/"; cd "$r"
for cpu in amd64 arm64; do
    d=dists/stable/main/binary-$cpu; mkdir -p "$d"
    apt-ftparchive --arch "$cpu" packages pool > "$d/Packages"; gzip -9nk "$d/Packages"; xz -9k "$d/Packages"
done
release "$r"
[ -z "${3:-}" ] || sign "$r" "$3"
