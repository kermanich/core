#!/bin/bash
# The way of somebody who builds kermanich from the published sources, on Linux or on a Mac:
#   run.sh <new work folder>     here
#   run.sh --container           on Linux, in the container of the releases, with an empty folder of cargo and the Rust that
#                                the README installs. Nothing of it stays.
# It runs the commands of "Build it from source" in core/README.md as they stand there. Git takes the repositories from
# copies of this tree instead of GitHub. Afterwards `kermanich init` has to write files that name an image which is there.
# ANY_RUST=1: with the Rust that is there, so no other one is downloaded.
# HELLO: on a Mac, the file `hello` of the build on Linux. Without it, `init` has to say what is missing.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); ROOT=$(cd "$HERE/../../.." && pwd)
if [ "$1" = --container ]; then
    . "$ROOT/core/release/toolchain"; run=$(command -v docker || command -v podman) || { echo "docker or podman is needed" >&2; exit 1; }
    exec "$run" run --rm --pull=missing -v "$ROOT:/tree:ro" "$IMAGE" bash -c 'r=0; time bash /tree/core/e2e/source/run.sh /var/tmp/source || r=$?; df -h /var/tmp | tail -1; du -sh /var/tmp/kermanich-build; exit $r'
fi
[ ! -e "$1" ] || { echo "$1 exists already" >&2; exit 1; }
mkdir -p "$1"; W=$(cd "$1" && pwd)
export GIT_CONFIG_GLOBAL=$W/gitconfig GIT_CONFIG_NOSYSTEM=1
git config --file "$W/gitconfig" user.name test; git config --file "$W/gitconfig" user.email test@example.com
git config --file "$W/gitconfig" safe.directory '*'
git config --file "$W/gitconfig" "url.file://$W/github/.insteadOf" https://github.com/kermanich/
for r in sdk core node postgres ui aws; do
    mkdir -p "$W/github/$r"
    # What Git would not take does not reach GitHub either.
    (cd "$ROOT/$r" && git -c core.excludesFile=/dev/null init -q "$W/ls" && GIT_DIR=$W/ls/.git GIT_WORK_TREE=$ROOT/$r git ls-files -z --others --exclude-standard | tar -cf - --null -T -) | tar -xf - -C "$W/github/$r"
    rm -rf "$W/ls"; (cd "$W/github/$r" && git init -q -b main && git add -A && git commit -qm "$r")
done
os=$(uname -s); [ "$os" = Darwin ] && which=mac || which=linux
# The commands between the two marks, without those that fetch a compiler.
sed -n "/^<!-- source $which -->/,/^<!-- end -->/p" "$ROOT/core/README.md" | sed -n '/^```sh/,/^```/p' | grep -v '^```' > "$W/commands"
[ -s "$W/commands" ] || { echo "core/README.md has no commands for $which" >&2; exit 1; }
[ -z "${ANY_RUST:-}" ] || { grep -v '^rustup ' "$W/commands" > "$W/c"; mv "$W/c" "$W/commands"; }
sed 's/^/    /' "$W/commands"
mkdir "$W/home"; [ -z "${HELLO:-}" ] || cp "$HELLO" "$W/home/hello"
(cd "$W/home" && bash -euo pipefail "$W/commands")

p=$(find "$W/home/built" -type f -name kermanich | sort | tail -1); echo "$p: $("$p" --version)"
"$p" init "$W/shop" --starter service --name shop > "$W/said"
if [ $which = linux ] || [ -n "${HELLO:-}" ]; then
    "$p" check "$W/shop/targets/dev"
    name=$(sed -n 's/^ *image: //p' "$W/shop/targets/dev/shop.yaml")
    [ "$name" = "ghcr.io/kermanich/hello@$(cat "$W/home/hello" "$W/home/built/hello" 2>/dev/null | head -1)" ] || { echo "init names $name" >&2; exit 1; }
else
    grep -q 'core/release/hello.sh' "$W/said" || { cat "$W/said"; exit 1; }
fi
if [ $which = linux ]; then
    f=$(echo "$W"/home/built/server-linux-*); tar -tf "$f/images.tar" | grep -q "${name#*@sha256:}" || { echo "the image that init names is not in $f/images.tar" >&2; exit 1; }
    # Somebody who built by hand gets there too.
    mkdir "$W/hand"; cp "$f/kermanich" "$W/hand/"
    CARGO_TARGET_DIR=$W/target bash "$W/home/core/release/hello.sh" "$W/hand" > "$W/name"
    tar -tf "$W/hand/images.tar" | grep -q "$(sed 's/.*@sha256://' "$W/name")" || { echo "hello.sh prints a name that is not in its file" >&2; exit 1; }
fi
echo "PASS: from the sources to files that can run"
