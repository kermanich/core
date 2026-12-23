#!/bin/bash
# Usage: schemas.sh <new file.zip>
# Gets the descriptions of all types of AWS, from which a release makes `aws.types`, as the repository of the AWS CDK
# (Apache-2.0) had them at the commit in `toolchain`. AWS itself only offers those of today, which nobody could get again.
# Every byte is checked: git checks the commit and what it holds, and that names the SHA-256 of each file.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); . "$HERE/toolchain"
[ $# = 1 ] || { sed -n '2,5s/^# //p' "$0" >&2; exit 1; }
[ ! -e "$1" ] || { echo "$1 exists already" >&2; exit 1; }
w=$(mktemp -d); trap 'rm -rf "$w"' EXIT
from=${SCHEMAS_GIT:-https://github.com/cdklabs/awscdk-service-spec} files=${SCHEMAS_FILES:-https://media.githubusercontent.com/media/cdklabs/awscdk-service-spec}
folder=sources/CloudFormationSchema/us-east-1
# No settings of this machine, and no program that would fetch the files unasked.
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 GIT_TERMINAL_PROMPT=0
git init -q --bare "$w/git"
git -C "$w/git" fetch -q --depth 1 "$from" "${SCHEMAS_COMMIT:-$SCHEMAS}"
mkdir "$w/named"; git -C "$w/git" archive "${SCHEMAS_COMMIT:-$SCHEMAS}" "$folder" | tar -xf - -C "$w/named"
python3 -I "$HERE/schemas.py" "$w/named/$folder" "$files/${SCHEMAS_COMMIT:-$SCHEMAS}/$folder" "$w/all.zip"
mv "$w/all.zip" "$1"
