#!/bin/bash
# Usage: sign.sh <release from GitHub> <the same release, built on another machine> <public key file> [<address of the docs>]
# The owner runs this. It looks at everything first, shows what will be signed, and only then asks the key.
# The first folder: `gh release download v<version> --repo kermanich/core --dir <folder>`, also from a draft.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); r=$(cd "$1" && pwd); v=$(sed -n 's/^version //p' "$r/release.txt")
root=$(cd "$HERE/../.." && pwd)
echo "== two builds"; "$HERE/compare.sh" "$1" "$2"
echo "== the keys in the programs"; python3 -I "$HERE/check-keys.py" "$r"
echo "== the tags"
[ "$(grep -c '^commit ' "$r/release.txt")" = 6 ] || { echo "six repositories are expected" >&2; exit 1; }
while read -r _ repo id; do
    git -C "$root/$repo" verify-tag "v$v" 2>/dev/null || { echo "$repo: the tag v$v is missing, or not signed by a key that git trusts here" >&2; exit 1; }
    is=$(git -C "$root/$repo" rev-parse "refs/tags/v$v^{commit}"); [ "$is" = "$id" ] || { echo "$repo: built from $id, and the tag names $is" >&2; exit 1; }
    echo "$repo v$v $id"
done < <(grep '^commit ' "$r/release.txt")
echo "== GitHub built it in our workflow, from this tag"
if [ -n "${NO_ATTESTATIONS:-}" ]; then echo "left out: $NO_ATTESTATIONS"; else
    for n in release.txt $(sed -n 's/^file [^ ]* [^ ]* //p' "$r/release.txt"); do
        gh attestation verify "$r/$n" --repo kermanich/core --signer-workflow kermanich/core/.github/workflows/release.yml --source-ref "refs/tags/v$v" > /dev/null || { echo "$n has no attestation" >&2; exit 1; }
        echo "$n"
    done
fi
echo "== the docs"; "$HERE/check-docs.sh" "$v" ${4:+"$4"}
echo; cat "$r/release.txt"; echo
"$HERE/sign-file.sh" "$r/release.txt" release@kermanich "$3"
echo "Next: $HERE/publish.sh $r"
