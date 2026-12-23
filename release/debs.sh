#!/bin/bash
# Usage: debs.sh <folder with a signed release> <new folder>
# Two Debian packages for each kind of processor:
# - kermanich-cli: the command line, as /usr/bin/kermanich.
# - kermanich-server: the signed archive of a release as a file. It starts and replaces nothing, because the machines of
#   an installation are upgraded one after the other: `kermanich upgrade --from /usr/lib/kermanich/release`.
# The packages come from the release and not from a build, so they hold what the owner has signed.
set -euo pipefail
from=$(cd "$1" && pwd); mkdir "$2"; to=$(cd "$2" && pwd); w=$(mktemp -d); trap 'rm -rf "$w"' EXIT
v=$(sed -n 's/^version //p' "$from/release.txt"); day=$(sed -n 's/^made //p' "$from/release.txt")
[ -s "$from/release.txt.sig" ] || { echo "$from is not signed yet" >&2; exit 1; }
SOURCE_DATE_EPOCH=$(date -u -d "$day" +%s); export SOURCE_DATE_EPOCH
(cd "$from" && sed -n 's/^file \([0-9a-f]*\) [0-9]* \(kermanich.*linux.*\)$/\1  \2/p' release.txt | sha256sum -c --quiet)
umask 022
pack() { # name, cpu, about, depends; the files lie in $w/p
    local size; size=$(du -sk "$w/p" | cut -f1); mkdir -p "$w/p/DEBIAN" "$w/p/usr/share/doc/$1"
    cat > "$w/p/usr/share/doc/$1/copyright" <<EOF
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Source: https://github.com/kermanich

Files: *
Copyright: The authors of kermanich, and of the parts that LICENCES.txt.gz names
License: Apache-2.0
 The text is in /usr/share/common-licenses/Apache-2.0.
EOF
    tar -xOzf "$from/kermanich-cli-$v-linux-$2.tar.gz" LICENCES.txt | gzip -9n > "$w/p/usr/share/doc/$1/LICENCES.txt.gz"
    cat > "$w/p/DEBIAN/control" <<EOF
Package: $1
Version: $v
Architecture: $2
Maintainer: kermanich <https://github.com/kermanich/core/issues>
Installed-Size: $size
Section: admin
Priority: optional
Homepage: https://github.com/kermanich
${4:+Depends: $4
}Description: $3
EOF
    find "$w/p" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} +
    dpkg-deb --root-owner-group -Zxz --build "$w/p" "$to/$1_${v}_$2.deb" > /dev/null
    rm -rf "$w/p"; echo "$1_${v}_$2.deb"
}
for cpu in amd64 arm64; do
    [ -f "$from/kermanich-cli-$v-linux-$cpu.tar.gz" ] || continue
    mkdir -p "$w/p/usr/bin"; tar -xzf "$from/kermanich-cli-$v-linux-$cpu.tar.gz" -C "$w/p/usr/bin" kermanich
    if [ -d "${PAGES:-}" ]; then cp -R "$PAGES/." "$w/p/usr/"; fi
    pack kermanich-cli $cpu "command line of kermanich
 Checks, plans and approves what an installation of kermanich runs." ""
    mkdir -p "$w/p/usr/lib/kermanich/release"
    cp "$from/release.txt" "$from/release.txt.sig" "$from/kermanich-$v-linux-$cpu.tar.gz" "$w/p/usr/lib/kermanich/release/"
    pack kermanich-server $cpu "a signed release of kermanich for servers
 Brings the files along and starts nothing. A new installation:
 kermanich setup --from /usr/lib/kermanich/release --installation <name>.
 An installation that is there: kermanich upgrade --from /usr/lib/kermanich/release." "kermanich-cli (= $v)"
done
