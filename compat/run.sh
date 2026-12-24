#!/bin/bash
# See README.md. Usage: compat/run.sh <folder for the old sources and programs> [write]
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd) core=$(cd "$here/.." && pwd) sdk=$(cd "$here/../../sdk" && pwd)
mkdir -p "$1"; all=$(cd "$1" && pwd) todo=${2:-}
# The states that people have programs of: the newest format that each of them reads, and the commits of core and sdk.
# `release-<format>` holds their files.
states=("1 af18eb0 eab51b8" "2 67ed8e2 ef37e2e" "3 100f41d 9e313b0")

in_old() { (cd "$old/with-samples/$1" && shift && CARGO_TARGET_DIR="$old/target" "$@"); }
here_in() { (cd "$1" && shift && "$@"); }
proto() { cargo test -q -p kermanich-proto --features sample --test before "$1" -- --ignored --nocapture; }
rows() { cargo test -q -p kermanich-control --lib "before::$1" -- --ignored --nocapture; }
spec() { cargo test -q -p kermanich-types --lib words::tests::write_words -- --ignored; }

prepare() {
    [ -d "$old/core" ] || for r in "core $core_at" "sdk $sdk_at"; do
        read -r name at <<< "$r"
        mkdir -p "$old/$name.new"
        git -C "$here/../../$name" archive "$at" | tar -x -C "$old/$name.new"
        mv "$old/$name.new" "$old/$name"
    done
    CARGO_TARGET_DIR="$old/target" cargo build --release --locked --manifest-path "$old/core/Cargo.toml" --bin kermanich-core
    # What makes examples and lists comes from here. The types of the old programs stay their own.
    local new="$old/with-samples"
    rm -rf "$new"; mkdir -p "$new"; cp -R "$old/core" "$old/sdk" "$new/"
    mkdir -p "$new/sdk/crates/proto/tests"
    cp "$sdk/crates/proto/src/sample.rs" "$new/sdk/crates/proto/src/"
    cp "$sdk/crates/proto/tests/before.rs" "$new/sdk/crates/proto/tests/"
    cp "$sdk/crates/types/src/words.rs" "$new/sdk/crates/types/src/"
    cp "$core/crates/control/src/tests/before.rs" "$new/core/crates/control/src/tests/"
    python3 -I "$here/add-samples.py" "$new"
}
# list <file of the old program> <known.txt>: what is new in it gets the format of that program. What is there stays, so
# a list only grows. Everything until format 2 stands at 1, because its guards are older than the lists, and by hand.
list() {
    python3 -I - "$1" "$2" "$format" <<'P'
import pathlib, sys
new, known, format = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2]), int(sys.argv[3])
head = "# Made by compat/run.sh of the core repository from the types of published programs. Not by hand.\n"
head += f"# published {format}\n"
have = {}
for l in known.read_text().splitlines():
    if not l.startswith("#"):
        n, w = l.split(" ", 1)
        have[w] = int(n)
for w in new.read_text().splitlines():
    have.setdefault(w, 1 if format <= 2 else format)
known.write_text(head + "".join(f"{n} {w}\n" for w, n in sorted(have.items())))
P
}

# Without the line of the last push a new word would count as one that everybody knows.
last=${states[${#states[@]} - 1]%% *}
if out=$(git -C "$sdk" show origin/main:crates/proto/src/version.rs 2>/dev/null); then
    is=$(sed -n 's/^pub const FORMAT: u32 = \([0-9]*\);$/\1/p' <<< "$out")
    if [ "${is:-0}" -gt "$last" ]; then
        echo "Published programs read format $is, and the last line of \`states\` here says $last." >&2
        echo "Add the commits of that push to \`states\`, then: compat/run.sh $1 write" >&2
        exit 1
    fi
fi

for s in "${states[@]}"; do
    read -r format core_at sdk_at <<< "$s"; old="$all/$format"; mkdir -p "$old"
    echo "== programs that read format $format: core $core_at, sdk $sdk_at"
    prepare
    if [ "$todo" = write ]; then
        SAMPLES="$sdk/crates/proto/tests/release-$format" in_old sdk proto write_messages
        SAMPLES="$here/release-$format/rows" in_old core rows write_rows
        # As root of a namespace, because the files say who made them, and they become public.
        here_in "$core" env KERM_OLD="$old/target/release" KERM_FORMAT=$format unshare -r cargo test --release \
            -p kermanich-core --test upgrade write_files -- --ignored
        [ "$format" -ge 2 ] || continue
        rm -rf "$old/words"
        SAMPLES="$old/words" in_old sdk proto write_words
        SAMPLES="$old/words" in_old sdk spec
        SAMPLES="$old/words" in_old core rows write_words
        list "$old/words/messages.txt" "$sdk/crates/proto/src/known.txt"
        list "$old/words/spec.txt" "$sdk/crates/types/src/known.txt"
        list "$old/words/rows.txt" "$core/crates/control/src/known.txt"
        continue
    fi
    # What these programs make of the new messages and rows. Lines with NOT need a rule: sent or written only when the
    # other side is new enough.
    new="$old/new-samples"; rm -rf "$new"
    SAMPLES="$new/messages" here_in "$sdk" proto write_messages
    SAMPLES="$new/rows" here_in "$core" rows write_rows
    SAMPLES="$new/messages" in_old sdk proto read_messages
    SAMPLES="$new/rows" in_old core rows read_rows
    here_in "$core" env KERM_OLD="$old/target/release" KERM_FORMAT=$format cargo test --release -p kermanich-core \
        --test upgrade -- --ignored --nocapture --test-threads 1 --skip write_files
done
[ "$todo" != write ] || exit 0

# Everything that the core does in its tests, with a store that the newest published programs may still get back. What
# they would have to read is then given to them. Tests that order something new are refused there (`refused.txt`).
written="$old/written"; rm -rf "$written"
KERM_TEST_FORMAT=$format KERM_TEST_WRITTEN="$written" here_in "$core" \
    cargo test -p kermanich-control --lib -- --skip tests::words > "$old/written.log" 2>&1 || true
python3 -I "$here/refused.py" "$old/written.log" "$here/refused.txt"
SAMPLES="$written" in_old core rows read_written
