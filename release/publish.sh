#!/bin/bash
# Usage: publish.sh <signed release> [<folder of debs.sh>]
# Adds the signature to the draft on GitHub and makes it public, marked as an early version. Then nothing of it can be
# changed any more, if `immutable releases` is switched on for the repository, which this script checks first.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); r=$(cd "$1" && pwd); v=$(sed -n 's/^version //p' "$r/release.txt"); repo=kermanich/core
w=$(mktemp -d); trap 'rm -rf "$w"' EXIT
grep -E '^(main|spare) ' "$HERE/keys" > "$w/allowed"
ssh-keygen -Y verify -f "$w/allowed" -I main -n release@kermanich -s "$r/release.txt.sig" < "$r/release.txt" ||
    ssh-keygen -Y verify -f "$w/allowed" -I spare -n release@kermanich -s "$r/release.txt.sig" < "$r/release.txt"
[ "$(gh api "repos/$repo/immutable-releases" --jq .enabled)" = true ] || { echo "switch on immutable releases in the settings of $repo first" >&2; exit 1; }
[ "$(gh release view "v$v" --repo $repo --json isDraft --jq .isDraft)" = true ] || { echo "v$v is no draft" >&2; exit 1; }
# What lies there has to be what was signed, not what was there yesterday.
gh release download "v$v" --repo $repo --dir "$w/there"
rm -f "$w/there/release.txt.sig"; "$HERE/compare.sh" "$r" "$w/there"
gh release upload "v$v" --repo $repo "$r/release.txt.sig" --clobber
# Afterwards nothing can be added. apt checks these with its own signed lists.
[ -z "${2:-}" ] || gh release upload "v$v" --repo $repo "$2"/*.deb --clobber
gh release edit "v$v" --repo $repo --draft=false --prerelease
echo "v$v is public. Next: $HERE/index.sh <kermanich/get> <key> --add $v"
