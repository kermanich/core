#!/bin/bash
# Usage: sources.sh <version or `tree`> <new folder>
# Takes the sources of all six repositories, which lie side by side, into one folder.
# A version: exactly what the signed tags `v<version>` hold. `tree`: what lies there now, for trying things out.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd); what=$1; to=$2
[ ! -e "$to" ] || { echo "$to exists already" >&2; exit 1; }
mkdir -p "$to"; day=
for r in sdk core node postgres ui aws; do
    g="$ROOT/$r"; mkdir "$to/$r"
    if [ "$what" = tree ]; then
        id=$(git -C "$g" rev-parse HEAD)
        # Also what is new and not added yet. Never what is ignored.
        (cd "$g" && git ls-files -z --cached --others --exclude-standard | while IFS= read -r -d '' f; do [ ! -e "$f" ] || printf '%s\0' "$f"; done |
            tar -cf - --null -T -) | tar -xf - -C "$to/$r"
    else
        id=$(git -C "$g" rev-parse --verify --quiet "refs/tags/v$what^{commit}") || { echo "$r has no tag v$what" >&2; exit 1; }
        git -C "$g" archive "$id" | tar -xf - -C "$to/$r"
    fi
    d=$(TZ=UTC git -C "$g" log -1 --format=%cd --date=format-local:%Y-%m-%d "$id"); [[ "$d" < "$day" ]] || day=$d
    echo "commit $r $id"
done > "$to/commits"
# The day of the newest commit counts as the day of the release, so that every build says the same.
echo "$day" > "$to/day"
sed -n '/^macro_rules! name /,/^}/s/^ *"\(.*\)"$/\1/p' "$to/sdk/crates/proto/src/version.rs" > "$to/version"
v=$(cat "$to/version")
[ "$what" = tree ] || [ "$what" = "$v" ] || { echo "the tag says $what, and version.rs says $v" >&2; exit 1; }
echo "$to: $what, version $v, $day"
