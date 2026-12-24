#!/bin/bash
# Usage: site.sh <new folder>
# Puts the pages together. Checks that the lists still hold, and that every package is what the signed list names.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); mkdir "$1"; to=$(cd "$1" && pwd); cd "$here"
cp -R install.sh index.txt index.txt.sig gitlab "$to/"
days() { echo $((($(date -u -d "$1" +%s) - $(date -u +%s)) / 86400)); }
left=$(days "$(sed -n 's/^until //p' index.txt)")
if [ -d apt ]; then
    cp -R apt "$to/apt"; mkdir -p "$to/apt/pool"
    a=$(days "$(sed -n 's/^Valid-Until: //p' apt/dists/stable/InRelease)"); [ "$a" -ge "$left" ] || left=$a
    gpgv --quiet --keyring "$here/apt/kermanich.gpg" apt/dists/stable/InRelease
    for cpu in amd64 arm64; do
        l=apt/dists/stable/main/binary-$cpu/Packages
        grep -q " $(sha256sum < $l | cut -d' ' -f1) .* main/binary-$cpu/Packages\$" apt/dists/stable/InRelease || { echo "$l is not the signed one" >&2; exit 1; }
        while read -r file sum; do
            n=$(basename "$file"); v=$(echo "$n" | cut -d_ -f2)
            curl -q -fsSL --proto =https --retry 3 -o "$to/apt/pool/$n" "https://github.com/kermanich/core/releases/download/v$v/$n"
            echo "$sum  $to/apt/pool/$n" | sha256sum -c --quiet
        done < <(awk '$1 == "Filename:" { f = $2 } $1 == "SHA256:" { s = $2 } /^$/ && f { print f, s; f = "" } END { if (f) print f, s }' $l)
    done
fi
size=$(du -sm "$to" | cut -f1); echo "$size MB, holds for $left more days"
[ "$size" -lt 950 ] || { echo "GitHub Pages takes 1 GB: leave older packages out" >&2; exit 1; }
[ "$left" -ge "${ENOUGH:-0}" ] || { echo "sign the lists again: see README.md" >&2; exit 1; }
