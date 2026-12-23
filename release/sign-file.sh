#!/bin/bash
# Usage: sign-file.sh <file> release@kermanich|index@kermanich <public key file>
# The private key is with the SSH agent, which asks the owner. The signature is checked with the keys that the programs
# know, so that a wrong key is noticed here and not by those who install. KEYS: another file with keys, for tests.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); file=$1 purpose=$2 key=$3
case $purpose in release@kermanich | index@kermanich) ;; *) echo "unknown purpose $purpose" >&2; exit 1;; esac
w=$(mktemp -d); trap 'rm -rf "$w"' EXIT
grep -E '^(main|spare) ' "${KEYS:-$HERE/keys}" > "$w/allowed" || { echo "core/release/keys has no key yet" >&2; exit 1; }
rm -f "$file.sig"; echo "Signing $(basename "$file"). The key may ask you now." >&2
ssh-keygen -q -Y sign -f "$key" -n "$purpose" "$file"
for who in main spare; do
    if ssh-keygen -Y verify -f "$w/allowed" -I $who -n "$purpose" -s "$file.sig" < "$file" >/dev/null 2>&1; then echo "signed by the $who key"; exit; fi
done
rm -f "$file.sig"; echo "this key is not in core/release/keys, so no program would take the signature" >&2; exit 1
