#!/bin/bash
# See README.md. Usage: compat/run.sh <folder for the old sources and programs> [write]
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd) core=$(cd "$here/.." && pwd) sdk=$(cd "$here/../../sdk" && pwd)
mkdir -p "$1"; old=$(cd "$1" && pwd)
release=1 core_at=af18eb0 sdk_at=eab51b8

[ -d "$old/core" ] || for r in "core $core_at" "sdk $sdk_at"; do
    read -r name at <<< "$r"
    mkdir -p "$old/$name.new"
    git -C "$here/../../$name" archive "$at" | tar -x -C "$old/$name.new"
    mv "$old/$name.new" "$old/$name"
done
export CARGO_TARGET_DIR="$old/target"
cargo build --release --locked --manifest-path "$old/core/Cargo.toml" --bin kermanich-core

# The release before does not have what makes examples, and gets it from here. Its types stay its own.
samples="$old/with-samples"
if [ ! -d "$samples" ]; then
    mkdir -p "$samples.new"
    cp -R "$old/core" "$old/sdk" "$samples.new/"
    cp "$sdk/crates/proto/src/sample.rs" "$samples.new/sdk/crates/proto/src/"
    mkdir -p "$samples.new/sdk/crates/proto/tests"
    cp "$sdk/crates/proto/tests/before.rs" "$samples.new/sdk/crates/proto/tests/"
    cp "$core/crates/control/src/tests/before.rs" "$samples.new/core/crates/control/src/tests/"
    python3 -I "$here/add-samples.py" "$samples.new"
    mv "$samples.new" "$samples"
fi
proto() { (cd "$1/sdk" && SAMPLES=$2 cargo test -q -p kermanich-proto --features sample --test before "$3" -- --ignored --nocapture); }
rows() { (cd "$1/core" && SAMPLES=$2 cargo test -q -p kermanich-control --lib "$3" -- --ignored --nocapture); }

if [ "${2:-}" = write ]; then
    proto "$samples" "$sdk/crates/proto/tests/release-$release" write_messages
    rows "$samples" "$here/release-$release/rows" write_rows
    cd "$core"; unset CARGO_TARGET_DIR
    KERM_OLD="$old/target/release" cargo test --release -p kermanich-core --test upgrade write_files -- --ignored
    exit
fi

# What the old release makes of the new messages and rows. Lines with NOT need a rule: sent or written only
# when the other side is new enough.
new="$old/new-samples"; rm -rf "$new"
(unset CARGO_TARGET_DIR; proto "$sdk/.." "$new/messages" write_messages; rows "$core/.." "$new/rows" write_rows)
proto "$samples" "$new/messages" read_messages
rows "$samples" "$new/rows" read_rows

cd "$core"; unset CARGO_TARGET_DIR
KERM_OLD="$old/target/release" cargo test --release -p kermanich-core --test upgrade -- --ignored --nocapture \
    --test-threads 1 --skip write_files
