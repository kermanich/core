#!/bin/bash
# Usage: hello.sh <folder with programs> [<folder with the repositories>]
# For tests on Linux: puts the image of `kermanich-hello` beside programs that somebody built by hand, as `images.tar`,
# for the processor of this machine. Prints its name. A `kermanich` in that folder finds it by itself, and so does the one
# that `kermanich setup --from` puts on a machine. One that shall name it everywhere is built with KERMANICH_HELLO=<name>.
# A release has another image, for all processors: compile.sh makes it.
set -euo pipefail
to=$(cd "${1:?folder with the programs}" && pwd) src=$(cd "${2:-$(dirname "$0")/../..}" && pwd)
[ "$(uname -s)" = Linux ] || { echo "hello.sh: only on Linux, because nothing here links for it elsewhere" >&2; exit 1; }
case $(uname -m) in x86_64) cpu=amd64;; *) cpu=arm64;; esac
w=$(mktemp -d); trap 'rm -rf "$w"' EXIT; mkdir "$w/licences"
built=${CARGO_TARGET_DIR:-$src/postgres/target}; t=$(rustc -vV | sed -n 's/^host: //p')
# Linked statically with the C library of this system, so no other target of Rust is needed. The image has no libraries.
(cd "$src/postgres" && RUSTFLAGS="-C target-feature=+crt-static" cargo build --locked --release --target "$t" --bin kermanich-hello --bin kermanich-postgres-image) >&2
cp "$src/core/LICENSE" "$w/licences/"
d=$("$built/$t/release/kermanich-postgres-image" hello test "$w/licences" "$w" "$cpu" "$built/$t/release/kermanich-hello")
install -m 644 "$w/images-$cpu.tar" "$to/images.tar"
# A list of the programs from before does not know it.
[ ! -e "$to/manifest.json" ] || "$to/kermanich" upgrade pack "$to" >&2
echo "ghcr.io/kermanich/hello@$d"
