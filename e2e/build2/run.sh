#!/bin/bash
# The end-to-end test of build 2: three installations `dev`, `eu` and `us`, each on its own VM, with
# repositories on a fourth role that `us` plays. Needs Lima and the programs for Linux in $OUT.
#   run.sh up          makes the machines and installs everything
#   run.sh test [t1 …] runs the tests
#   run.sh down        deletes the machines
set -uo pipefail
cd "$(dirname "$0")"
NAMES=(dev eu us) PREFIX=${PREFIX:-kerm-change} BASE=${BASE:-kerm-base} OUT=${OUT:?the folder with the programs}
FAILED=0
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
pass() { say "PASS  $*"; }
fail() { say "FAIL  $*"; FAILED=$((FAILED + 1)); }
check() { local what=$1; shift; if "$@"; then pass "$what"; else fail "$what"; fi; }
vm() { case $1 in dev) echo $PREFIX-1 ;; eu) echo $PREFIX-2 ;; us) echo $PREFIX-3 ;; esac; }
on() { local m; m=$(vm "$1"); shift; limactl shell --workdir / "$m" -- sudo bash /opt/e2e/inside.sh "$@"; }
root() { local m; m=$(vm "$1"); shift; limactl shell --workdir / "$m" -- sudo "$@"; }
address() { root "$1" ip -4 -o addr show lima0 | grep -o 'inet [0-9.]*' | cut -d' ' -f2; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 3; done; }
is() { [ "$1" = "$2" ]; }

copy() { # what the machines need, through standard input: the shared folder may be elsewhere
    tar -C "$PWD" --exclude target -cf - . | root "$1" bash -c 'mkdir -p /opt/e2e && tar -C /opt/e2e --no-same-owner -xf -'
    tar -C "$OUT" -cf - . | root "$1" bash -c 'mkdir -p /opt/e2e/bin && tar -C /opt/e2e/bin --no-same-owner -xf -'
}
up() {
    local n m
    for n in "${NAMES[@]}"; do
        m=$(vm "$n")
        limactl clone --tty=false --cpus=3 --memory=3 --network=lima:user-v2 "$BASE" "$m" && limactl start --tty=false "$m" || exit 1
        copy "$n"
    done
    local git; git=$(address us)
    for n in "${NAMES[@]}"; do on "$n" git_key "$n"; done | on us git_server
    for n in "${NAMES[@]}"; do check "setup of $n" on "$n" setup "$n" "$git"; done
    local keys; keys=$(for n in "${NAMES[@]}"; do echo "  $n: $(on "$n" public)"; done)
    for n in "${NAMES[@]}"; do on "$n" state "$git" <<<"$keys"; done
    on dev first_commit "$git"
    for n in "${NAMES[@]}"; do check "the first version runs in $n" until_ok 300 on "$n" serves 1; done
}
# Newest run as `id home phase open-step number-of-steps`.
newest() { on "$1" runs | python3 -c '
import json, sys
l = json.load(sys.stdin)
if l:
    r = l[-1]; o = [s["id"] for s in r["steps"] if s["phase"] == "Running"]
    print(r["id"], r["home"], r["phase"], (o or ["-"])[0].replace(" ", "-"), len(r["steps"]))'; }
run_for() { # waits for a run that is not $1 and has ended; prints it
    local end=$((SECONDS + $2)) r
    while [ $SECONDS -lt $end ]; do
        r=$(newest dev)
        case $r in "$1 "* | "") ;; *" Running "*) ;; *) echo "$r"; return ;; esac
        sleep 5
    done
    echo "none"
}
pins() { echo "$(on dev pin dev) $(on dev pin eu) $(on dev pin us)"; }

t1() { # A good version by steps through all three, without a failed request.
    local n before c r
    for n in "${NAMES[@]}"; do on "$n" load 100; done; sleep 5
    before=$(newest dev | cut -d' ' -f1); c=$(on dev version good 2)
    r=$(run_for "${before:-x}" 1500)
    check "1 the promotion is done: $r" grep -q ' Done ' <<<"$r"
    check "1 every pin is the new commit" is "$(pins)" "$c $c $c"
    for n in "${NAMES[@]}"; do
        check "1 $n serves version 2" on "$n" serves 2
        r=$(on "$n" count); check "1 no request failed in $n: $r" grep -q '^[1-9][0-9]* 0$' <<<"$r"
    done
}
t2() { # Five bad versions stop at dev.
    local how n=10 before r good bad old; old=$(on dev pin eu)
    for how in broken errors slow dies deaf; do
        n=$((n + 1)); on dev load 100; for m in eu us; do on $m count >/dev/null 2>&1; done
        before=$(newest dev | cut -d' ' -f1); on dev version $how $n >/dev/null
        r=$(run_for "${before:-x}" 1200)
        check "2 $how: the run stops: $r" grep -q ' Failed ' <<<"$r"
        check "2 $how: dev serves the old version" until_ok 60 on dev serves 2
        read -r good bad < <(on dev count 2>/dev/null)
        check "2 $how: fewer than 10% failed: $bad of $((good + bad))" [ $((bad * 10)) -lt $((good + bad)) ]
        check "2 $how: eu and us never had it" is "$(pins | cut -d' ' -f2-)" "$old $old"
        for m in eu us; do r=$(on $m count); check "2 $how: no request failed in $m: $r" grep -q '^[1-9][0-9]* 0$' <<<"$r"; done
    done
}
t4() { # The home goes away in the middle, and another one finishes.
    local before c r home step other i; before=$(newest dev | cut -d' ' -f1); c=$(on dev version good 30)
    for i in $(seq 200); do
        r=$(newest dev); read -r i home _ step _ <<<"$r"
        case "$i $home $step" in
            "$before "*) ;;
            *" dev watch-early" | *" dev watch-rest" | *" eu watch-canary" | *" eu watch-rest" | *" us watch-canary" | *" us watch-early") break ;;
        esac
        sleep 3
    done
    say "      $home decides run $i, which is at $step. It is stopped now"
    root "$home" systemctl stop kermanich-core
    other=dev; [ "$home" = dev ] && other=eu
    moved() { r=$(newest $other); [ "$(cut -d' ' -f2 <<<"$r")" != "$home" ]; }
    check "4 another one takes over" until_ok 1200 moved; say "      $(newest $other)"
    root "$home" systemctl start kermanich-core
    r=$(run_for "$before" 1500)
    check "4 the run is done: $r" grep -q ' Done ' <<<"$r"
    check "4 every pin is the new commit" is "$(pins)" "$c $c $c"
    check "4 each pin was raised once" is "$(on dev git_log | grep -c "${c:0:8}")" 3
}
t5() { # Losing data takes the right signature, once.
    on dev data on >/dev/null
    both() { [ "$(root dev kermanich get Postgres -n /data --json | grep -c '"Ready"')" -ge 2 ] && root dev kermanich status | grep -qv 'Postgres'; }
    check "5 two databases" until_ok 300 both
    on dev data off >/dev/null
    waiting() { root dev kermanich status | grep -o 'kermanich approve op-[a-z0-9]*' | awk '{print $3}' | sort -u; }
    two() { [ "$(waiting | wc -l)" -ge 2 ]; }
    check "5 both wait for a person" until_ok 180 two
    sleep 60; check "5 without a signature nothing goes" two
    check "5 one signature for one loss, once" on dev signatures
}
down() { local n; for n in "${NAMES[@]}"; do limactl delete -f "$(vm "$n")"; done; }
case ${1:-} in
    up) up ;;
    copy) for n in "${NAMES[@]}"; do copy "$n"; done ;;
    down) down ;;
    test) shift; [ $# -gt 0 ] || set -- t1 t2 t4 t5; for t in "$@"; do "$t"; done ;;
    on) shift; on "$@" ;;
    *) sed -n 2,8p "$0"; exit 2 ;;
esac
say "$FAILED failed"
exit $FAILED
