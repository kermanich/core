#!/bin/bash
# Usage: installer.sh [<file with keys>] > install.sh
# Puts the keys into the installer. Without a file: those that the programs know, from `keys`.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); keys=${1:-$HERE/keys}
k=$(grep -E '^(main|spare) ssh-ed25519 [A-Za-z0-9+/=]+' "$keys" | cut -d' ' -f1-3) || { echo "$keys has no key yet" >&2; exit 1; }
K=$k perl -pe 's/^\@KEYS\@$/$ENV{K}/' "$HERE/install.sh.in"
