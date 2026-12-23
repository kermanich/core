#!/bin/bash
# Builds every program for Linux, on the CPU type of this machine, into core/e2e/out. Needs Docker.
# Bookworm has an older glibc than the Debian 13 that the programs run on, so they start on both.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
OUT=$ROOT/core/e2e/out
mkdir -p "$OUT"
docker run --rm -v "$ROOT:/src:ro" -v "$OUT:/out" -v kerm-e2e-target:/target -v kerm-e2e-cargo:/usr/local/cargo/registry \
    -e CARGO_TARGET_DIR=/target rust:1.100-bookworm bash -euc '
    build() { # repository, packages
        cd "/src/$1"; shift
        args=(); for p in "$@"; do args+=(-p "$p"); done
        cargo build --release --locked "${args[@]}"
    }
    build core kermanich-core kermanich-courier kermanich-cli
    build node kermanich-node kermanich-hold
    build postgres kermanich-engine-postgres
    build ui kermanich-ui
    build aws kermanich-broker-aws kermanich-engine-aws kermanich-aws-sim
    cd /target/release
    for p in kermanich kermanich-core kermanich-courier kermanich-node kermanich-hold kermanich-engine-postgres kermanich-ui \
        kermanich-broker-aws kermanich-engine-aws kermanich-aws-sim; do
        install -m 755 "$p" "/out/$p.new" && mv "/out/$p.new" "/out/$p"
    done'
# Setup installs without it too, but only without the parts for AWS (../../aws/schemas/README.md).
[ ! -f "$ROOT/aws/schemas/aws.types" ] || install -m 644 "$ROOT/aws/schemas/aws.types" "$OUT/"
ls -l "$OUT"
