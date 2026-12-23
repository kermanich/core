#!/bin/bash
# Usage: assemble.sh [--here] <version or `tree`> <folder with the results of build.sh for all kinds> <folder of others.sh> <new folder>
# Makes the archives, the list of parts with their licences, and release.txt. On Linux in the container of the build,
# for the same bytes everywhere. `--here`: with the Python and the compression of this machine, for trying it out.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); . "$HERE/toolchain"
here=; [ "${1:-}" != --here ] || { here=1; shift; }
[ $# = 4 ] || { sed -n '2,4s/^# //p' "$0" >&2; exit 1; }
what=$1 built=$(cd "$2" && pwd) others=$(cd "$3" && pwd); mkdir -p "$(dirname "$4")"; out=$(cd "$(dirname "$4")" && pwd)/$(basename "$4")
[ ! -e "$out" ] || { echo "$out exists already" >&2; exit 1; }
[ ! -e "$built/try" ] || [ -n "${TRY:-}" ] || { echo "$built was built with TRY=1, so it is no release" >&2; exit 1; }
w=$(cd /var/tmp && pwd -P)/kermanich-assemble; rm -rf "$w"; mkdir -m 700 "$w"; trap 'rm -rf "$w"' EXIT
"$HERE/sources.sh" "$what" "$w/src"
# Everybody who built has to have had these sources.
cmp "$w/src/commits" "$built/commits"; cmp "$w/src/version" "$built/version"
mkdir "$w/papers"; cp -R "$built" "$w/built"; cp -R "$others" "$w/others"
cat > "$w/run.sh" <<EOF
set -euo pipefail
export HOME=$w CARGO_HOME=\${CARGO_HOME_:-$w/cargo}
for r in core node postgres ui aws; do (cd $w/src/\$r && cargo fetch --quiet --locked); done
python3 -I $w/src/core/release/notices.py $w/src "\$(cat $w/built/version)" "\$(cat $w/built/day)" $w/papers
python3 -I $w/src/core/release/assemble.py $w/built $w/others $w/papers $w/out
EOF
if [ -n "$here" ]; then CARGO_HOME_=${CARGO_HOME:-$HOME/.cargo} RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup} bash "$w/run.sh"
else
    [ "$(uname -m)" = x86_64 ] || { echo "releases are put together on amd64. Elsewhere only with --here" >&2; exit 1; }
    "$HERE/container.sh" "$IMAGE" "$w" bash "$w/run.sh"
fi
cp -R "$w/out" "$out"
