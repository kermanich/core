#!/bin/bash
# Usage: repositories.sh <new folder>
# Writes what goes into the repositories beside the six of the sources, one folder for each: `get` (the installer and the
# list of releases), `action` (for GitHub Actions) and `example`. `homebrew-tap` gets its one file from brew.sh.
# It only writes files. Copy them over what is there, look at the difference, commit. The lists that were signed
# (`index.txt`, `apt/`) are not among them, and stay as they are.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); mkdir "$1"; to=$(cd "$1" && pwd)
for r in get action example; do
    cp -R "$HERE/$r" "$to/$r"
    cp "$HERE/../LICENSE" "$to/$r/LICENSE"
done
# The keys that may sign a release stand in the installer. KEYS: other ones, for tests.
"$HERE/installer.sh" ${KEYS:+"$KEYS"} > "$to/get/install.sh"; cp "$to/get/install.sh" "$to/action/install.sh"
chmod 755 "$to"/*/install.sh
echo "$to: get, action, example"
