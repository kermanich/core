#!/bin/bash
# Runs in the test VM as root: first, busy, second; or production, on a machine of its own; or hand, on one of its own.
# Every step prints PASS or FAIL. The exit code is the number of failed steps.
set -uo pipefail
BIN=/opt/e2e/bin REPO=/srv/repo.git WORK=/root/repo FAILED=0 AT=/test/shop
CA=/var/lib/kermanich-node/edge-ca.pem
export PATH=$PATH:/usr/local/bin
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
# What the rest is about. Without it the other steps would only wait. One that failed before does not hide the rest.
need() { local before=$FAILED; check "$@"; [ $FAILED = "$before" ] || { k status 2>&1 | tail -30; journalctl --no-pager -n 40 -u 'kermanich-*' | cut -c1-300; exit $FAILED; }; }
no() { ! "$@"; }
until_ok() {
    local end=$((SECONDS + $1)); shift
    until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 1; done
}
k() { kermanich "$@"; }
commit() { git -C $WORK add -A && git -C $WORK commit -qm "$1" && git -C $WORK push -q origin main; k sync >/dev/null; }
settled() { k status --json | grep -q '"settled": *true'; }
web() { curl -q -sS --fail --max-time 5 --cacert $CA --resolve shop.test:443:127.0.0.1 "https://shop.test$1" "${@:2}"; }
disks() { lvs --noheadings -o lv_name,lv_uuid disks | sort; }
# How many environments nobody has, all ready.
free() { k env list --json | python3 -c 'import json, sys
print(sum(e["stage"] == "Ready" and not e["holder"] for p in json.load(sys.stdin)["pools"] for e in p["environments"]))'; }
asks_nobody() { ! k status | grep "waits for a person"; }
free_are() { [ "$(free)" -ge "$1" ]; }

setup() { # more arguments for setup
    truncate -s "${DISK:-40G}" /var/lib/disk.img
    cat > /etc/systemd/system/disk.service <<'U'
[Unit]
DefaultDependencies=no
After=systemd-remount-fs.service
Before=kermanich-node.service
[Service]
Type=oneshot
RemainAfterExit=yes
# Early in a start the kernel may not have its loop devices yet.
ExecStart=/bin/sh -c 'for i in $(seq 100); do losetup --associated /var/lib/disk.img | grep -q . && exit 0; losetup --find /var/lib/disk.img; sleep 0.2; done; exit 1'
[Install]
WantedBy=multi-user.target
U
    printf '[Service]\nExecStart=%s registry %s\nRestart=always\n[Install]\nWantedBy=multi-user.target\n' \
        $BIN/kerm-e2e $BIN/shop > /etc/systemd/system/test-registry.service
    systemctl enable --now disk test-registry 2>/dev/null
    { apt-get -qq update; apt-get -qqy install git lvm2 curl; } >/dev/null 2>&1
    vgcreate -q disks "$(losetup --associated /var/lib/disk.img --noheadings --output NAME | tr -d ' ')" >/dev/null
    IMAGE=$($BIN/kerm-e2e image $BIN/shop)
    mkdir -p /etc/kermanich
    printf 'plainHttpRegistries: ["%s"]\nvolumeGroup: disks\n' "${IMAGE%%/*}" > /etc/kermanich/node.yaml
    git init -q --bare -b main $REPO
    "$BIN/kermanich" setup --from "$BIN" --installation e2e --source "file://$REPO" "$@" | tail -3
    need "setup" until_ok 60 k status
    git clone -q $REPO $WORK 2>/dev/null
    git -C $WORK config user.email e2e@example.invalid; git -C $WORK config user.name e2e
    git -C $WORK checkout -qb main 2>/dev/null
    mkdir -p $WORK/targets/t; cp -r /opt/e2e/repo/packages $WORK
    sed -i -e "s|IMAGE|$IMAGE|" -e 's/copies: 3/copies: 1/' $WORK/packages/shop/*.yaml
    printf 'target: %s\ninstallation: e2e\nnamespace: %s\npackages:\n  - {from: packages/shop}\n' "$(k id)" $AT \
        > $WORK/targets/t/target.yaml
    commit "A web shop"
    need "the shop runs" until_ok 300 web /ready
    need "the shop has its database" until_ok 180 web /orders -d seed-1
    web /orders -d seed-2 >/dev/null
    check "a file is stored" until_ok 60 web /uploads -d seeded
    need "all is settled" until_ok 180 settled
}
as_seeded() { [ "$(web /orders)" = "2 seed-2" ] && [ "$(web /uploads)" = seeded ]; }
tests() { # how many, name of the step
    python3 -I /opt/e2e/trial.py "$1" "$TAKERS" "$2"
}

# A shop, its capture, and a pool with two environments that nobody has.
with_pool() {
    setup --test
    k env capture $AT --name seeded --plan; check "the plan of a capture says that there is something to do" [ $? = 2 ]
    local t=$SECONDS
    need "a capture" k env capture $AT --name seeded
    say "      the capture took $((SECONDS - t)) s"
    check "the shop runs again" until_ok 120 web /ready
    check "with its data" until_ok 60 as_seeded
    disks > /root/disks-before
    printf 'kind: TestPool\nname: shop\nspec: {capture: seeded, ready: 2, most: 4, hosts: "{name}-{env}.test.example.com"}\n' \
        > $WORK/targets/t/pool.yaml
    t=$SECONDS; commit "A pool"
    need "two environments are ready" until_ok 600 free_are 2
    say "      after $((SECONDS - t)) s"
}
first() {
    with_pool
    check "$TESTS tests by $TAKERS takers, and none meets another" tests "$TESTS" many
    check "nobody was asked to sign anything" asks_nobody
    check "the shop has its own data" as_seeded
}
# Four tests that spoil and reset without an end. The power goes off after this.
busy() {
    for i in 1 2 3 4; do
        systemd-run -q --collect --unit "busy-$i" python3 -I /opt/e2e/trial.py busy
    done
    sleep 45
    check "(control) resets are going on" sh -c 'journalctl -u "busy-*" -o cat | grep -c "reset done" | grep -qv "^0"'
    sync
}
second() {
    need "the core is back" until_ok 180 k status
    need "the shop is back" until_ok 240 web /ready
    check "with its data" until_ok 60 as_seeded
    # Those who had one are gone with the power, and their time ends after 10 minutes.
    check "the environments come back by themselves" until_ok 1200 free_are 2
    check "20 more tests, and none meets one from before the power cut" tests 20 after
    rm $WORK/targets/t/pool.yaml; commit "No pool"
    only_before() { disks | diff -q - /root/disks-before; }
    check "without the pool its disks go, without a question, and no other" until_ok 600 only_before
    check "nobody was asked to sign anything" asks_nobody
    # The pool itself goes a moment after its disks, and until then it needs the capture.
    check "the capture is ordered away" until_ok 120 k env drop seeded -n $AT
    sleep 30
    check "(control) that asks for a signature" eval '! asks_nobody'
    check "the capture stays until somebody signs" only_before
    check "the shop has its own data" as_seeded
}
# What people type: `env run` with a change, `env take`, `reset`, `renew`, `give` and `keep`, and files of a patch.
holder() { k env list --json | python3 -Ic 'import json, sys
print("".join(e["holder"] for p in json.load(sys.stdin)["pools"] for e in p["environments"] if e["namespace"] == sys.argv[1]))' "$1"; }
# This very one is ready and nobody has it, or the pool has thrown it away. While it is reset, others can be free.
is_back() { k env list --json | python3 -Ic 'import json, sys
one = [e for p in json.load(sys.stdin)["pools"] for e in p["environments"] if e["namespace"] == sys.argv[1]]
sys.exit(bool(one) and not (one[0]["stage"] == "Ready" and not one[0]["holder"]))' "$1"; }
# Opens the two programs of an environment under a name, each on a socket.
open_() { # name, environment
    local o; for o in shop uploads; do
        rm -f "/run/$1-$o"; k connect "Service/$o" -n "$2" --socket "/run/$1-$o" >/dev/null 2>&1 &
        CONNECTS="$CONNECTS $!"
    done
    until_ok 60 at "$1" shop /ready && until_ok 60 at "$1" uploads /ready
}
CONNECTS=""
at() { curl -q -sS --fail --max-time 10 --unix-socket "/run/$1-$2" "http://shop$3" "${@:4}"; }
is_seeded() { [ "$(at "$1" shop /orders)" = "2 seed-2" ] && [ "$(at "$1" uploads /uploads)" = seeded ]; }
# The shop answers with the last word of the alphabet, so a trace has to come after `seed-2`.
leave_trace() { at "$1" shop /orders -d "$2" && at "$1" uploads /uploads -d "$2"; }
has_trace() { [ "$(at "$1" shop /orders)" = "3 $2" ] && [ "$(at "$1" uploads /uploads)" = "$2" ]; }
says() { [ "$(at "$1" shop /host)" = "$2" ]; }
# One that the pool has thrown away has nothing left either.
unpatched() {
    local is; k env list | grep -q "^ *$1 " || return 0
    is=$(k get Service/shop -n "$1" --json) && grep -q uses <<< "$is" && ! grep -q "$2" <<< "$is"
}
hand() {
    local mine kept lies before ids
    # One that somebody keeps counts in full, and the pool makes another one beside it.
    DISK=80G with_pool
    # In the shell of the test: the version that is laid over it answers there.
    # shellcheck disable=SC2016
    check "env run --patch: the command meets the change" \
        k env run shop --patch Service/shop:env.COPY=patched --connect Service/shop -- \
        sh -c 'echo "$KERMANICH_ENV" > /root/run-env; [ "$(curl -q -sS "http://$KERMANICH_SERVICE_SHOP/host")" = patched ]'
    k env run shop -- sh -c 'exit 7'; check "and its exit code is that of the command" [ $? = 7 ]
    check "a change that cannot be is refused, and the command does not run" \
        no k env run shop --patch Service/nobody:copies=2 -- touch /root/ran
    check "(control) it did not run" [ ! -e /root/ran ]
    check "it is reset, and free or gone" until_ok 600 is_back "$(cat /root/run-env)"
    check "all come back" until_ok 600 free_are 2
    check "nothing is left of the change" unpatched "$(cat /root/run-env)" patched

    mine=$(k env take shop --for 20m 2>/root/take.txt)
    need "env take prints the environment, and nothing else" grep -qE "^$AT/shop-[0-9]+$" <<< "$mine"
    check "and says how to give it back" grep -q "kermanich env give $mine" /root/take.txt
    check "the list says who has it" [ -n "$(holder "$mine")" ]
    need "its programs can be reached" open_ mine "$mine"
    check "it is as it was captured" is_seeded mine
    leave_trace mine trace-by-hand >/dev/null; check "(control) the test left a trace" has_trace mine trace-by-hand
    check "a patch by hand" k patch Service/shop env.COPY=changed -n "$mine"
    check "it serves when the command is back" says mine changed
    check "env renew" k env renew "$mine" --for 30m
    check "env reset" k env reset "$mine"
    check "the trace is gone" until_ok 30 is_seeded mine
    check "and the patch too" no says mine changed
    check "whoever had it still has it" [ -n "$(holder "$mine")" ]

    # A patch from files brings a volume of its own.
    before=$(disks)
    cp -r $WORK /root/more
    printf 'kind: Volume\nname: extra\nspec: {size: 1Gi}\n' > /root/more/targets/t/more.yaml
    added() { [ "$(k get "$1" -n "$mine" --json 2>/dev/null | grep -c '"name": *"'"${1#*/}"'"')" -gt 0 ]; }
    is_gone() { no added Volume/extra && [ "$(disks)" = "$before" ]; }
    for wrong in "$AT/shop-99" "/nowhere" ""; do
        check "a patch for \`$wrong\` is refused" no k patch --from /root/more/targets/t -n "$wrong"
    done
    names_it() {
        local out; out=$(KERMANICH_NAMESPACE=/nowhere k patch --from /root/more/targets/t 2>&1) && return 1
        echo "$out"; grep -q "variable KERMANICH_NAMESPACE" <<< "$out"
    }
    check "one from the variable is refused too, and the text says where it comes from" names_it
    check "and the shop itself is as it was" shop_untouched
    # Without a namespace, or with its own, the files are still those of the shop. Only the plan, so nothing changes.
    check "(control) without a namespace the plan is for the shop" [ "$(k patch --from /root/more/targets/t --plan >/dev/null 2>&1; echo $?)" = 2 ]
    check "a patch adds a volume" k patch --from /root/more/targets/t -n "$mine"
    check "(control) it is there, with a disk" eval 'added Volume/extra && [ "$(disks)" != "$before" ]'
    check "and the shop itself is as it was" shop_untouched
    check "patch drop" k patch drop -n "$mine"
    check "it goes with its disk, and no other" until_ok 300 is_gone
    check "the same once more" k patch --from /root/more/targets/t -n "$mine"
    check "(control) it is there again" added Volume/extra
    leave_trace mine trace-second >/dev/null
    check "env give" k env give "$mine"
    check "it is not theirs any more" no k env renew "$mine" --for 30m
    check "it is reset, and free or gone" until_ok 600 is_back "$mine"
    check "nothing of the patch is left" no added Volume/extra
    check "nobody was asked to sign anything" asks_nobody
    check "two are ready again" until_ok 600 free_are 2

    kept=$(k env take shop 2>/dev/null)
    need "its programs can be reached" open_ kept "$kept"
    check "whoever takes one finds nothing of the others" is_seeded kept
    leave_trace kept trace-812 >/dev/null
    check "env keep" k env keep "$kept" --why "bug 812"
    check "the pool makes another one" until_ok 900 free_are 2
    systemctl restart kermanich-core; until_ok 120 k status
    need "its programs can still be reached" open_ kept "$kept"
    check "what was kept is as the test left it" until_ok 120 has_trace kept trace-812
    check "the list names it" eval 'k env list | grep -q "$kept"'
    # The pool makes and throws away disks all the time, so this looks only at those of the kept one.
    ids=$(k get Volume -n "$kept" --json | python3 -Ic 'import json, sys
d = json.load(sys.stdin); d = d if isinstance(d, list) else d.get("objects", [d])
print("\n".join(o["id"] for o in d))')
    its_disks() { disks | grep -F "$ids"; }
    lies=$(its_disks)
    need "(control) it has at least two disks" [ "$(grep -c . <<< "$lies")" -ge 2 ]
    check "it is ordered away" k env drop "$kept"
    sleep 60
    check "(control) that asks for a signature" eval '! asks_nobody'
    check "and until somebody signs its disks stay" [ "$(its_disks)" = "$lies" ]
    diff <(echo "$lies") <(its_disks)
    check "the shop has its own data, and nothing lies over it" shop_untouched
    # shellcheck disable=SC2086
    kill $CONNECTS 2>/dev/null
}
# No patch lies over the shop that everybody uses, and it has none of the new objects.
shop_untouched() {
    local l; l=$(k patch list) && ! grep -qF "$AT (" <<< "$l" && l=$(k status --json) && as_seeded || return 1
    no k get Volume/extra -n $AT >/dev/null 2>&1
}
production() {
    setup
    sed -i 's/copies: 1/copies: 0/' $WORK/packages/shop/shop.yaml; commit "Nobody writes"
    check "all is settled" until_ok 180 settled
    # The disks that nobody has open. The one of the database stays in use.
    sums() { for v in $(lvs --noheadings -o lv_name disks | grep vol-); do
        cryptsetup status "kermanich-$v" 2>/dev/null | grep -q "in use" && continue
        lvchange -ay -K "disks/$v" && echo "$v $(dd if="/dev/disks/$v" bs=1M iflag=direct status=none | sha256sum)"; done; }
    local before list
    # A program that ends holds its disk for a moment longer.
    check "(control) there is a disk to compare" until_ok 120 eval '[ -n "$(sums)" ]'
    before=$(sums) list=$(disks)
    refused() { local out; out=$("$@" 2>&1 < /dev/null) && return 1; grep -q "$word" <<< "$out" || { echo "$out"; return 1; }; }
    local word="production installation"
    for c in "capture $AT --name seeded" "take shop --wait 0" "run shop --wait 0 -- true"; do
        check "production refuses: $c" refused k env $c
    done
    check "production refuses a patch" refused k patch Service/shop copies=1 -n $AT
    # The others need something that a production installation never has.
    word=error
    for c in "give $AT" "renew $AT" "reset $AT" \
        "keep $AT --why x" "drop seeded -n $AT" "drop $AT"; do
        check "production refuses: $c" refused k env $c
    done
    printf 'kind: TestPool\nname: shop\nspec: {capture: seeded, hosts: "{name}-{env}.test.example.com"}\n' > $WORK/targets/t/pool.yaml
    k plan $WORK/targets/t > /root/plan.txt 2>&1
    check "production refuses a pool" grep -q "production installation" /root/plan.txt
    commit "A pool"; sleep 20
    check "no disk is new or gone" [ "$(disks)" = "$list" ]
    check "not one byte is different" [ "$(sums)" = "$before" ]
}
"$1"
exit $FAILED
