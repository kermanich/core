#!/bin/bash
# Called by build.sh, in the container or on this machine: compile.sh linux|macos <folder for the results>
# CPUS: for which processors.
# RELEASED: the version of a release. TEST_KEYS: other keys for releases, for tests.
# HELLO: digest of the image that `kermanich init` names, on a Mac, where it cannot be built. The build for Linux writes
# it into the file `hello` of its results.
set -euo pipefail
os=$1 out=$2; work=$(cd /var/tmp && pwd -P)/kermanich-build; src=$work/src
. "$src/core/release/toolchain"
export CARGO_HOME=$work/cargo CARGO_TARGET_DIR=$work/target CARGO_INCREMENTAL=0 CARGO_TERM_COLOR=never
# ANY_RUST: try the scripts out with the Rust that is there. Never for a release.
# Without this check rustup would fetch the other one without a question.
if [ -z "${ANY_RUST:-}" ]; then
    ! command -v rustup >/dev/null || rustup toolchain list | grep -q "^$RUST-" ||
        { echo "Rust $RUST is needed: rustup toolchain install $RUST" >&2; exit 1; }
    export RUSTUP_TOOLCHAIN=$RUST
fi
is=$(rustc --version | cut -d' ' -f2)
[ "$is" = "$RUST" ] || { [ -n "${ANY_RUST:-}" ] && [ -z "${RELEASED:-}" ]; } || { echo "Rust $RUST is needed, and this is $is" >&2; exit 1; }
# No time, no names of folders of this machine.
SOURCE_DATE_EPOCH=$(date -u -d "$(cat "$src/day")" +%s 2>/dev/null || date -u -j -f %Y-%m-%d "$(cat "$src/day")" +%s)
export SOURCE_DATE_EPOCH ZERO_AR_DATE=1 LC_ALL=C TZ=UTC
export RUSTFLAGS="--remap-path-prefix=$CARGO_HOME=/cargo --remap-path-prefix=$src=/src"
export CFLAGS="-ffile-prefix-map=$CARGO_HOME=/cargo -ffile-prefix-map=$src=/src"
export CARGO_PROFILE_RELEASE_STRIP=debuginfo MACOSX_DEPLOYMENT_TARGET=12.0
if [ -n "${RELEASED:-}" ]; then
    export KERMANICH_RELEASED=$RELEASED
    ! [ -n "${TEST_KEYS:-}" ] || { echo "a release has no keys for tests" >&2; exit 1; }
    grep -q '^main ' "$src/core/release/keys" && grep -q '^spare ' "$src/core/release/keys" ||
        { echo "core/release/keys has no main and no spare key yet, so this program could check no release" >&2; exit 1; }
elif [ -n "${TEST_KEYS:-}" ]; then
    export KERMANICH_TEST_KEYS=$TEST_KEYS
fi
rm -rf "$out"; mkdir -p "$out"
rustc --version > "$out/compiler-$os"
# Not in the release: to see why two builds differ.
{ cc --version | head -1; ld -v 2>&1 | head -1; } > "$out/tools-$os"
build() { # target, folder, repository, programs…
    local target=$1 to=$out/$2 r=$3 args=() p; shift 3
    for p in "$@"; do args+=(--bin "$p"); done
    (cd "$src/$r" && cargo fetch --locked && cargo build --offline --locked --release --target "$target" "${args[@]}")
    mkdir -p "$to"; for p in "$@"; do cp "$CARGO_TARGET_DIR/$target/release/$p" "$to/$p"; chmod 755 "$to/$p"; done
}
triple() { # os cpu libc
    case $2 in amd64) c=x86_64;; arm64) c=aarch64;; esac
    case $1 in linux) echo $c-unknown-linux-$3;; macos) echo $c-apple-darwin;; esac
}
has() { rustup target list --installed 2>/dev/null | grep -qx "$1" || [ -d "$(rustc --print sysroot)/lib/rustlib/$1/lib" ]; }
# FETCH: this place is thrown away afterwards, a container or a runner. On a person's machine that person decides.
need() {
    has "$1" && return
    [ -n "${FETCH:-}" ] || { echo "missing: rustup target add $1" >&2; exit 1; }
    rustup target add "$1"
}
# FETCH also means that the compiler for the other processor is fetched, from Debian as it was on one day.
me=$(uname -m); me=${me/arm64/aarch64}
cross() { # processor: how C is compiled and linked for it
    [ "$1" = "$me" ] && { echo gcc; return; }
    echo "$1-linux-gnu-gcc" | tr _ -
}
if [ -n "${FETCH:-}" ] && [ $os = linux ]; then
    for s in "debian bookworm" "debian bookworm-updates" "debian-security bookworm-security"; do
        echo "deb [check-valid-until=no signed-by=/usr/share/keyrings/debian-archive-keyring.gpg] https://snapshot.debian.org/archive/${s% *}/$DEBIAN_DAY ${s#* } main"
    done > "$work/debian.list"
    # The settings of the system stay as they are, and count for nothing here.
    mkdir -p "$work/lists/partial"
    apt=(apt-get -qq -o "Dir::Etc::sourcelist=$work/debian.list" -o Dir::Etc::sourceparts=- -o "Dir::State::lists=$work/lists" -o Acquire::Retries=5 -o APT::Sandbox::User=root)
    "${apt[@]}" update
    "${apt[@]}" install -y --no-install-recommends gcc-aarch64-linux-gnu libc6-dev-arm64-cross > /dev/null
    dpkg-query -W 'gcc-12*' 'binutils*' 'libc6*' >> "$out/tools-$os"
fi
case $me in x86_64) own=amd64;; *) own=arm64;; esac
# How each kind of program is compiled and linked. Nothing to do on a Mac.
for cpu in $CPUS; do
    [ $os = linux ] || break
    for libc in gnu musl; do
        t=$(triple linux "$cpu" $libc); need "$t"; cc=$(cross "${t%%-*}"); low=${t//-/_}
        command -v "$cc" > /dev/null || { echo "missing: $cc" >&2; exit 1; }
        export "CC_$low=$cc" "CARGO_TARGET_$(echo "$low" | tr a-z A-Z)_LINKER=$cc"
        # `ring` has the only C of all parts. It needs no C library, only what every compiler expects, so musl's own
        # headers are not needed. Checks that only glibc has would not link, so they are off.
        [ $libc = gnu ] || export "CFLAGS_$low=$CFLAGS -U_FORTIFY_SOURCE -fno-stack-protector"
    done
done
# First the image to begin with, for all processors at once: `kermanich` names it by its digest.
if [ $os = linux ]; then
    hello=()
    for cpu in $CPUS; do build "$(triple linux "$cpu" musl)" "own/$cpu" postgres kermanich-hello; hello+=("$cpu" "$out/own/$cpu/kermanich-hello"); done
    build "$(triple linux $own gnu)" own postgres kermanich-postgres-image
    # The image also goes to people who never see the archive, so the licences of its parts are in it.
    for r in core node postgres ui aws; do (cd "$src/$r" && cargo fetch --quiet --locked); done
    mkdir -p "$out/own/papers" "$out/own/licences"
    python3 -I "$src/core/release/notices.py" "$src" "$(cat "$src/version")" "$(cat "$src/day")" "$out/own/papers"
    cp "$src/core/LICENSE" "$out/own/licences/LICENSE"
    cp "$out/own/papers"/kermanich-*-licences.txt "$out/own/licences/LICENCES.txt"
    HELLO=$("$out/own/kermanich-postgres-image" hello "$(cat "$src/version")" "$out/own/licences" "$out/own" "${hello[@]}")
    # Ours for databases goes into the same file. Only for amd64, because nobody has looked at packages for the other one.
    if [ -d "$src/postgres-parts" ]; then
        build "$(triple linux amd64 musl)" own/amd64 postgres kermanich-postgres-agent
        p=$src/postgres-parts
        POSTGRES=$("$out/own/kermanich-postgres-image" postgres "$(cat "$src/version")" "$POSTGRES_BASE" "$out/own/licences" "$out/own" \
            amd64 "$p/manifest-amd64.json" "$p/config-amd64.json" "$out/own/amd64/kermanich-postgres-agent" "$p/packages-amd64")
        [[ "$POSTGRES" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo "no digest of the image for databases: $POSTGRES" >&2; exit 1; }
        export "KERMANICH_POSTGRES=docker.io/library/postgres@$POSTGRES"; echo "$POSTGRES" > "$out/postgres"
    fi
    for cpu in $CPUS; do install -D -m 644 "$out/own/images-$cpu.tar" "$out/server-linux-$cpu/images.tar"; done
    rm -r "$out/own"; echo "$HELLO" > "$out/hello"
fi
[[ "${HELLO:-}" =~ ^sha256:[0-9a-f]{64}$ ]] || { [ -z "${HELLO:-}" ] && [ -z "${RELEASED:-}" ]; } ||
    { echo "HELLO has to be the digest from the file \`hello\` of the build for Linux" >&2; exit 1; }
[ -z "${HELLO:-}" ] || export "KERMANICH_HELLO=ghcr.io/kermanich/hello@$HELLO"
for cpu in $CPUS; do
    if [ $os = macos ]; then t=$(triple macos "$cpu"); need "$t"; build "$t" "cli-macos-$cpu" core kermanich; continue; fi
    t=$(triple linux "$cpu" gnu)
    build "$t" "server-linux-$cpu" core kermanich kermanich-core kermanich-courier
    build "$t" "server-linux-$cpu" node kermanich-node kermanich-hold
    build "$t" "server-linux-$cpu" postgres kermanich-engine-postgres
    build "$t" "server-linux-$cpu" ui kermanich-ui
    # All parts for AWS or none: one without the others could not work.
    [ ! -f "$src/types.zip" ] || build "$t" "server-linux-$cpu" aws kermanich-engine-aws kermanich-broker-aws
    # Linked statically: runs on every Linux, also in small containers.
    build "$(triple linux "$cpu" musl)" "cli-linux-$cpu" core kermanich
done
if [ $os = linux ]; then
    if [ -f "$src/types.zip" ]; then
        t=$(triple linux $own gnu); build "$t" own aws kermanich-aws-types
        # The day of the release and not of today, or no second build would be the same.
        "$out/own/kermanich-aws-types" build --release --version "$(tr - . < "$src/day")" --schemas "$src/types.zip" --data "$src/aws/data-types.yaml" --to "$out/own/aws.types"
        for cpu in $CPUS; do install -m 644 "$out/own/aws.types" "$out/server-linux-$cpu/"; done
        rm -r "$out/own"
    fi
    # It only reads the heads of the programs, so one can do it for all processors.
    for cpu in $CPUS; do "$out/server-linux-$own/kermanich" upgrade pack "$out/server-linux-$cpu"; done
fi
