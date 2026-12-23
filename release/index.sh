#!/bin/bash
# Usage: index.sh <folder of kermanich/get> <public key file> <options of index.py>
# Changes the list of releases and signs it. Examples:
#   index.sh ../../get release-key.pub --add 0.3.1
#   index.sh ../../get release-key.pub --withdraw 0.3.1 --use 0.3.2 --why "it loses logs"
#   index.sh ../../get release-key.pub                    a new date, at least every 120 days
#   index.sh ../../get spare-key.pub --end SHA256:…       the spare key ends the main one
# Afterwards commit and push the folder: the page then shows the new list. Files of a release are never touched.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); get=$(cd "$1" && pwd); key=$2; shift 2
w=$(mktemp -d); trap 'rm -rf "$w"' EXIT
[ ! -f "$get/index.txt" ] || cp "$get/index.txt" "$w/"
python3 -I "$HERE/index.py" "$w/index.txt" "$@"
"$HERE/sign-file.sh" "$w/index.txt" index@kermanich "$key"
mv "$w/index.txt" "$w/index.txt.sig" "$get/"
echo "Signed. Next: commit and push $get"
