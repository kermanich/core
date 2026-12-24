#!/bin/bash
# An OpenBao without contact to the others says so. Runs on the host of the virtual machines, after a script that left
# three members m1, m2, m3 behind, and with the same NAME, such as `KEEP=1 stuck.sh` or `../protect/closed.sh`:
#   NAME=kerm-closed cut.sh
# Only port 8201 is closed, so the core goes on, and `kermanich member list` finds nothing wrong all the time.
set -uo pipefail
NAME=${NAME:?the beginning of the names of the machines} FAILED=0
on() { local i=$1; shift; limactl shell --workdir / "$NAME-$i" -- sudo bash -c "$*" 2> >(grep -v 'level=' >&2); }
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@"; do [ $SECONDS -lt $end ] || return 1; sleep 2; done; }
# bao I: state and text of the line about OpenBao
# doctor ends with 1 when it finds something, and that is what we want here.
bao() { on "$1" 'kermanich doctor --json || true' | python3 -Ic 'import json,sys; print(next(f["state"]+": "+f["text"]+" -> "+f["next"] for f in json.load(sys.stdin) if f["what"]=="OpenBao"))'; }
has() { bao "$1" | grep -q "$2"; }
shut() { on "$1" "nft -f - <<< 'table inet kermcut { chain i { type filter hook input priority -300; tcp dport 8201 drop; tcp sport 8201 drop; }; }'"; }
open() { on "$1" "nft delete table inet kermcut 2>/dev/null; true"; }
export -f on bao; export NAME
trap 'for i in 1 2 3; do open $i; done' EXIT

for i in 1 2 3; do check "m$i: all is well before" until_ok 60 has $i 'unlocked'; done
one=
for i in 1 2 3; do has $i 'another member leads' && one=$i; done
[ -n "$one" ] || { say "FAIL  no standby found"; exit 1; }
shut "$one"
check "m$one is cut off, and says so" until_ok 90 has "$one" 'sees no member that leads'
say "$(bao "$one")"
check "it names a member that it cannot reach" has "$one" 'No connection to port 8201 of'
for i in 1 2 3; do [ $i = "$one" ] || check "m$i finds nothing wrong" bash -c "! grep -q 'sees no member' <<< '$(bao $i)'"; done
for i in 1 2 3; do shut $i; done
for i in 1 2 3; do check "m$i: no majority, and it says so" until_ok 90 has $i 'sees no member that leads'; done
for i in 1 2 3; do open $i; done
for i in 1 2 3; do check "m$i: well again" until_ok 120 bash -c "! grep -q 'sees no member' <<< \"\$(bao $i)\""; done
say "failed steps: $FAILED"; exit $((FAILED > 0))
