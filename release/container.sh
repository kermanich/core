#!/bin/bash
# Usage: container.sh <image> <folder> <command…>
# Runs a command as root of a container that is thrown away afterwards. It sees only this folder, under its own path, and
# what it leaves there belongs to this user.
# VARIABLES: names of variables to pass on.
set -euo pipefail
image=$1 folder=$2; shift 2
run=$(command -v docker || command -v podman) || { echo "docker or podman is needed, or --here" >&2; exit 1; }
# With podman without root, root in there is this user already.
owner=$(id -u):$(id -g); if "$run" --version | grep -qi podman && [ "$(id -u)" != 0 ]; then owner=0:0; fi
as=()
for v in ${VARIABLES:-}; do as+=(-e "$v"); done
# It has a name, because a build that was killed from outside may leave it at work, and two must not share the folder.
name=kermanich-build
if [ "$("$run" container inspect -f '{{.State.Running}}' $name 2>/dev/null || true)" = true ]; then
    echo "a build still runs in the container $name. This ends it: $(basename "$run") kill $name" >&2; exit 1
fi
code=0
"$run" run --rm --name $name --pull=missing ${as[@]+"${as[@]}"} -e HOME="$folder/home" -v "$folder:$folder" -w "$folder" "$image" "$@" & is=$!
# The first program of a container does not end at a signal by itself.
trap '"$run" kill $name >/dev/null 2>&1; wait $is; exit 143' INT TERM HUP
wait $is || code=$?; trap - INT TERM HUP
"$run" run --rm -v "$folder:$folder" "$image" chown -R "$owner" "$folder"
exit $code
