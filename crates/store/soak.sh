#!/bin/bash
# Runs the simulated store under all faults for hours, in one process with low priority, and stops at the first
# violation. Usage: crates/store/soak.sh <hours> [first seed]. Read it: every ten minutes it prints what it has
# seen, and at the end "done without a violation" or "VIOLATION at SEED=…". STUCK and "does not start" are counted, and it goes on. The same seed does the same again:
#   SEED=<n> SEEDS=1 cargo test --release -p kermanich-store --lib five_members -- --nocapture
set -euo pipefail
cd "$(dirname "$0")/../.."
export HOURS=$1 SEED=${2:-$(date +%s)} RUSTFLAGS="--cfg tokio_unstable" CARGO_TARGET_DIR=$PWD/target/sim
program=$(cargo test --release -p kermanich-store --lib --no-run --message-format json 2>/dev/null |
    python3 -Ic 'import json,sys; print([m["executable"] for m in map(json.loads, sys.stdin) if m.get("executable")][-1])')
# What single stores say about their faults is no news here.
exec nice -n 19 "$program" --exact sim::cluster::soak --ignored --nocapture 2> >(grep --line-buffered -v "^store: \|^$" >&2)
