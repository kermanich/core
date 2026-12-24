#!/bin/bash
# Usage: build.sh [--here] <version or `tree`> <folder for the results>
#
# Builds the programs of kermanich, always with the same bytes.
# - On Linux amd64 for amd64 and arm64, in a container (docker or podman) whose image is named by its checksum in
#   `toolchain`. `--here`: without one, for the processor of this machine alone. The result works, but another system may have another
#   linker, so do not compare it.
# - On a Mac there is no such container. The same Xcode tools give the same bytes.
# TYPES: the file that `schemas.sh` makes. From it comes `aws.types`, and only with it do the programs for AWS belong to
# the result. A release stops without it, unless WITHOUT_AWS=1 says that it shall have none.
# POSTGRES (planned): the folder that `postgres.sh` makes. From it comes our image for `class: production` of a Postgres,
# and with it the engine accepts that class. The class is not finished, so a release refuses the folder. TRY=1 and `tree`
# take it.
# HELLO: on a Mac, the digest in the file `hello` of the results for Linux. `kermanich init` names that image.
# `tree` builds what lies in the folders now. It says `-dev` in its version and never becomes a release.
#
# TRY=1: a version, but only to see on machines whether a repair helps: for one processor, with what an earlier build has
# left. `assemble.sh` takes the result only with TRY=1.
#
# It needs 8 GB of free room in /var/tmp, and stops before it begins if there is less.
#
# Afterwards `assemble.sh` makes the archives, on one Linux machine for all kinds.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); . "$HERE/toolchain"
here=; [ "${1:-}" != --here ] || { here=1; shift; }
[ $# = 2 ] || { sed -n '2,/^set/p' "$0" | sed '$d; s/^# \{0,1\}//' >&2; exit 1; }
what=$1 types=${TYPES:-}
[ -z "$types" ] || [ -f "$types" ] || { echo "$types is missing. schemas.sh makes it" >&2; exit 1; }
[ "$what" = tree ] || [ -n "$types$([ "${WITHOUT_AWS:-}" != 1 ] || echo none)" ] || [ "$(uname -s)" = Darwin ] || { echo "TYPES is missing: release/schemas.sh makes it. WITHOUT_AWS=1 for a release without the parts for AWS" >&2; exit 1; }
postgres=${POSTGRES:-}
if [ -n "$postgres" ]; then
    [ -f "$postgres/config-amd64.json" ] || { echo "$postgres is not whole. postgres.sh makes it" >&2; exit 1; }
    [ "$what" = tree ] || [ -n "${TRY:-}" ] || { echo "POSTGRES: \`class: production\` is not finished, so no release may open it" >&2; exit 1; }
fi
mkdir -p "$2"; out=$(cd "$2" && pwd)
# The path of the sources gets into the names of symbols, so it is the same everywhere.
work=$(cd /var/tmp && pwd -P)/kermanich-build
if ! mkdir -m 700 "$work" 2>/dev/null; then
    # Another build may be at work, or have been cut off.
    [ -O "$work" ] && [ ! -L "$work" ] || { echo "$work belongs to somebody else" >&2; exit 1; }
    other=$(cat "$work/pid" 2>/dev/null || true)
    if [ -n "$other" ] && kill -0 "$other" 2>/dev/null; then echo "a build runs already ($other)" >&2; exit 1; fi
    rm -rf "$work/src"
fi
# A full disk also stops whatever else runs on this machine, so not even a try. What an earlier build left counts as room.
need=${ROOM_GB:-8}; left=$(($(df -Pk "$work" | awk 'NR == 2 { print $4 }') + $(du -sk "$work" | cut -f1)))
[ $((left / 1048576)) -ge "$need" ] || { echo "$work has room for $((left / 1048576)) GB, and a build needs $need. Free some, or set ROOM_GB if you know better" >&2; exit 1; }
echo $$ > "$work/pid"; trap 'rm -rf "$work/src" "$work/pid"' EXIT
"$HERE/sources.sh" "$what" "$work/src"
# Cargo compares times, and the files of a tag have that of the commit. If that is older than what an earlier build has
# left, it would take the old library for the new one and say nothing. So for a release nothing is left of an earlier one,
# and while trying things out every file of ours is new.
if [ "$what" = tree ] || [ -n "${TRY:-}" ]; then find "$work/src" -type f -exec touch {} +; else rm -rf "$work/target"; fi
[ -z "$types" ] || cp "$types" "$work/src/types.zip"
[ -z "$postgres" ] || cp -R "$postgres" "$work/src/postgres-parts"
released=; [ "$what" = tree ] || released=$(cat "$work/src/version")

case $(uname -m) in x86_64) cpu=amd64;; aarch64 | arm64) cpu=arm64;; *) echo "no programs for $(uname -m)" >&2; exit 1;; esac
export RELEASED=$released FETCH=${CI:-}
case $(uname -s)$here in
    Darwin*) export HELLO=${HELLO:-}; CPUS=${MAC_CPUS:-$([ -n "$here" ] && echo $cpu || echo arm64 amd64)} bash "$work/src/core/release/compile.sh" macos "$work/out";;
    Linux1) FETCH="" CPUS=$cpu bash "$work/src/core/release/compile.sh" linux "$work/out";;
    Linux)
        [ $cpu = amd64 ] || { echo "releases are built on amd64. For this machine alone: --here" >&2; exit 1; }
        mkdir -p "$work/home"; export FETCH=1 CPUS="amd64$([ -n "${TRY:-}" ] || echo " arm64")"
        VARIABLES="RELEASED FETCH CPUS TEST_KEYS" "$HERE/container.sh" "$IMAGE" "$work" bash "$work/src/core/release/compile.sh" linux "$work/out";;
    *) echo "no programs for $(uname -s)" >&2; exit 1;;
esac
for d in "$work"/out/*; do n=$(basename "$d"); rm -rf "${out:?}/$n"; cp -R "$d" "$out/$n"; done
cp "$work/src/commits" "$work/src/day" "$work/src/version" "$out/"
rm -rf "$work/out" "$out/try"; [ -z "${TRY:-}" ] || date > "$out/try"
(cd "$out" && find . -type f -name 'kermanich*' | sort | while read -r f; do if command -v sha256sum >/dev/null; then sha256sum "$f"; else shasum -a 256 "$f"; fi; done)
