#!/bin/bash
# Usage: compare.sh <release> <the same release, built elsewhere>
# Stops if one byte of any file differs, or if one has files that the other does not have.
set -euo pipefail
a=$(cd "$1" && pwd) b=$(cd "$2" && pwd)
[ "$a" != "$b" ] || { echo "this is one folder, not two builds" >&2; exit 1; }
bad=0; names=$( (sed -n 's/^file [^ ]* [^ ]* //p' "$a/release.txt"; sed -n 's/^file [^ ]* [^ ]* //p' "$b/release.txt") | sort -u)
[ -n "$names" ] || { echo "no files" >&2; exit 1; }
for n in $names release.txt; do
    if [ ! -f "$a/$n" ] || [ ! -f "$b/$n" ]; then echo "only in one: $n"; bad=1; elif ! cmp "$a/$n" "$b/$n"; then
        bad=1; case $n in *.tar.gz) w=$(mktemp -d); mkdir "$w/a" "$w/b"; tar -xzf "$a/$n" -C "$w/a"; tar -xzf "$b/$n" -C "$w/b"; diff -rq "$w/a" "$w/b" || true; rm -rf "$w";; esac
    fi
done
for d in "$a" "$b"; do (cd "$d" && sed -n 's/^file \([0-9a-f]*\) [0-9]* \(.*\)$/\1  \2/p' release.txt | if command -v shasum >/dev/null; then shasum -a 256 -c; else sha256sum -c; fi >/dev/null) || bad=1; done
[ $bad = 0 ] || { echo "the two builds are not the same: nothing may be signed" >&2; exit 1; }
echo "the same: $(echo "$names" | wc -w | tr -d ' ') files"
