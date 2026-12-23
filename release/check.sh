#!/bin/bash
# Usage: check.sh <repository>…
# What every pull request has to pass, the same here and on GitHub: format, clippy without a warning, tests, scripts.
# LONG=1: also the simulations that take many minutes.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); root=$(cd "$HERE/../.." && pwd); . "$HERE/toolchain"
is=$(rustc --version | cut -d' ' -f2); [ "$is" = "$RUST" ] || echo "note: this is Rust $is, and releases are built with $RUST" >&2
for r in "$@"; do
    cd "$root/$r"; echo "== $r"
    cargo fmt --all --check
    cargo clippy --locked --workspace --all-targets -- -D warnings
    if [ "$r" = core ] && [ -z "${LONG:-}" ]; then
        cargo test --locked --workspace --exclude kermanich-control
        # Optimized: the simulations of whole installations are far too slow otherwise.
        cargo test --locked --release -p kermanich-control -- --skip every_missing --skip hostile_worlds
    else
        cargo test --locked --workspace
    fi
    if command -v shellcheck > /dev/null; then
        git ls-files -z -co --exclude-standard '*.sh' | while IFS= read -r -d '' f; do [ ! -f "$f" ] || shellcheck -S error "$f"; done
    fi
    if [ "$r" = core ]; then
        # A new part without a licence text would stop a release only after an hour of building.
        w=$(mktemp -d); mkdir "$w/papers"
        for x in sdk core node postgres ui aws; do [ ! -d "$root/$x" ] || ln -s "$root/$x" "$w/$x"; echo "commit $x 0" >> "$w/commits"; done
        # The list needs the parts of all repositories, for all systems. The checks above fetch those of one, for this system.
        for x in core node postgres ui aws; do [ ! -d "$root/$x" ] || (cd "$root/$x" && cargo fetch --quiet --locked); done
        if [ "$(ls -d "$w"/*/ | wc -l)" -eq 7 ]; then python3 -I "$HERE/notices.py" "$w" 0.0.0 2000-01-01 "$w/papers"; else echo "note: licences are not looked at, because not all repositories are here" >&2; fi
        rm -rf "$w"
        "$HERE/test-installer.sh" sh; python3 -I "$HERE/test_scripts.py"
        # Does a run against a real account take everything away again, whatever happens to it? With stand-ins, no account.
        "$root/core/e2e/aws/real/test.sh"
        if command -v cargo-deny > /dev/null; then for x in core node postgres ui aws; do (cd "$root/$x" && cargo deny --offline --config "$HERE/deny.toml" check licenses sources bans); done; fi
    fi
done
echo "all good: $*"
