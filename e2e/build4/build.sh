#!/bin/bash
# Builds the programs of the tests for Linux, without any library, into the folder given: `kerm-e2e` and
# the shop of build 1. They are built in the VM `kerm-build`, like everything else.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) OUT=$1
for what in "tool kerm-e2e" "../build1/shop shop"; do
    read -r folder program <<< "$what"
    limactl shell --workdir / kerm-build -- sudo flock /run/build bash -euc "
        export CARGO_HOME=/opt/cargo RUSTUP_HOME=/opt/rustup PATH=/opt/cargo/bin:\$PATH CARGO_TARGET_DIR=/opt/target/e2e4
        export RUSTFLAGS='-C target-feature=+crt-static'
        cd $HERE/$folder; cargo build --release --locked --target aarch64-unknown-linux-gnu >&2
        cat /opt/target/e2e4/aarch64-unknown-linux-gnu/release/$program" > "$OUT/$program.new"
    chmod 755 "$OUT/$program.new"; mv "$OUT/$program.new" "$OUT/$program"
done
