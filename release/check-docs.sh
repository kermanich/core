#!/bin/bash
# Usage: check-docs.sh <version> [<address of the docs>]
# Asks for every page of the docs that a program links to. Run before a program gets public, on the sources of its tag.
# Every link goes through `version::docs`, so the sources name them all.
set -euo pipefail
v=$1 docs=${2:-https://kermanich.github.io/docs}; short=${v%.*}
w=$(mktemp -d); trap 'rm -rf "$w"' EXIT
curl -q -fsSL --retry 3 --max-time 60 -o "$w/pages" "$docs/$short/pages.txt" || { echo "the docs of $short are not there: $docs/$short/pages.txt" >&2; exit 1; }
sort -u "$w/pages" > "$w/there"; [ -s "$w/there" ] || { echo "$docs/$short/pages.txt is empty" >&2; exit 1; }
root=$(cd "$(dirname "$0")/../.." && pwd)
grep -rhoE 'version::docs\((&format!\()?"[^"]*"' "$root"/{sdk,core,node,postgres,ui,aws}/{crates,src} --include='*.rs' 2>/dev/null |
    sed 's/.*"\([^"]*\)"$/\1/' | sed 's/#.*//' | sort -u > "$w/links" || true
bad=0
while read -r l; do
    case $l in
        *'{'*) p=$(printf '%s' "$l" | sed 's/[.]/\\./g; s/{[^}]*}/[^\/]+/g'); grep -qE "^$p$" "$w/there" || { echo "no page like $l"; bad=1; };;
        *) grep -qxF "$l" "$w/there" || { echo "missing page: $l"; bad=1; };;
    esac
done < "$w/links"
echo "$(wc -l < "$w/links" | tr -d ' ') links of the programs, $(wc -l < "$w/there" | tr -d ' ') pages at $docs/$short/"
[ $bad = 0 ] || { echo "publish the docs first" >&2; exit 1; }
