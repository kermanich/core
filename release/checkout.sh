#!/bin/bash
# Usage: checkout.sh <branch or tag> [<repository to leave alone>]
# The other repositories next to this one, which every build needs. They are public, so no login is used.
set -euo pipefail
to=$(cd "$(dirname "$0")/../.." && pwd)
for r in sdk core node postgres ui aws; do
    if [ -e "$to/$r" ] || [ "$r" = "${2:-}" ]; then continue; fi
    git clone --quiet --depth 1 --branch "$1" "https://github.com/kermanich/$r" "$to/$r"
done
