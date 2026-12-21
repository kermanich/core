#!/bin/bash
# Builds `kerm-e2e` (for its registry) and `kerm-flow` for Linux, into the folder given, in the VM `kerm-build`.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) OUT=$1
for what in "../build4/tool kerm-e2e" "tool kerm-flow"; do
    read -r folder program <<< "$what"
    limactl shell --workdir / kerm-build -- sudo flock /run/build bash -euc "
        export CARGO_HOME=/opt/cargo RUSTUP_HOME=/opt/rustup PATH=/opt/cargo/bin:\$PATH CARGO_TARGET_DIR=/opt/target/e2e-change
        export RUSTFLAGS='-C target-feature=+crt-static'
        cd $HERE/$folder; cargo build --release --locked --target aarch64-unknown-linux-gnu >&2
        cat /opt/target/e2e-change/aarch64-unknown-linux-gnu/release/$program" > "$OUT/$program.new"
    chmod 755 "$OUT/$program.new"; mv "$OUT/$program.new" "$OUT/$program"
done
