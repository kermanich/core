#!/bin/bash
# Usage: starts.sh <release> <kind, such as linux-arm64>
# Starts the programs of this kind of machine once, from the archives.
set -euo pipefail
r=$(cd "$1" && pwd) kind=$2; v=$(sed -n 's/^version //p' "$r/release.txt"); w=$(mktemp -d); trap 'rm -rf "$w"' EXIT
for a in "kermanich-cli-$v-$kind" "kermanich-$v-$kind"; do
    [ -f "$r/$a.tar.gz" ] || { [ "${kind%-*}" = macos ] && [ "$a" = "kermanich-$v-$kind" ] && continue; echo "$a.tar.gz is missing" >&2; exit 1; }
    mkdir "$w/$a"; tar -xzf "$r/$a.tar.gz" -C "$w/$a"; is=$("$w/$a/kermanich" --version)
    case $is in "kermanich $v" | "kermanich $v-dev") echo "$a: $is";; *) echo "$a says: $is" >&2; exit 1;; esac
    # The others have no such option. The loader of the system says whether they could start.
    case $kind in linux-*) for p in "$w/$a"/kermanich*; do if ldd "$p" 2>&1 | grep -E 'not found|version'; then echo "$p cannot start here" >&2; exit 1; fi; done;; esac
done
