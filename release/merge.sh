#!/bin/bash
# Usage: merge.sh <new folder> <results of build.sh>…
# Puts what several machines have built into one folder. All must have had the same sources and the same Rust.
set -euo pipefail
to=$1; shift; mkdir "$to"
for d in "$@"; do
    for f in "$d"/*; do n=$(basename "$f")
        if [ -e "$to/$n" ]; then diff -r "$f" "$to/$n" || { echo "$n differs between the builds" >&2; exit 1; }; else cp -R "$f" "$to/$n"; fi
    done
done
# An archive of GitHub's artifacts does not keep who may run a file.
chmod 755 "$to"/*/kermanich*
