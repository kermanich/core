#!/bin/bash
# Runs in the test VM as root. Arguments: folder with binaries, image with digest.
# Every step prints PASS or FAIL. The exit code is the number of failed steps.
set -uo pipefail
BIN=$1 IMAGE=$2
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=/srv/shop.git WORK=/root/shop LOG=/var/log/kerm-e2e
CA=/var/lib/kermanich-node/edge-ca.pem
MARKER="marker-$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')"
FAILED=0
mkdir -p $LOG
export PATH=$PATH:/usr/local/bin

say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
pass() { say "PASS  $*"; }
fail() { say "FAIL  $*"; FAILED=$((FAILED + 1)); }
check() { local what=$1; shift; if "$@"; then pass "$what"; else fail "$what"; fi; }
k() { kermanich "$@"; }
web() { curl -q -sS --fail --max-time 5 --cacert $CA --resolve shop.test:443:127.0.0.1 "https://shop.test$1" "${@:2}"; }
# until_ok SECONDS COMMAND…
until_ok() {
    local end=$((SECONDS + $1)); shift
    until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 1; done
}
commit() { git -C $WORK add -A && git -C $WORK commit -qm "$1" && git -C $WORK push -q origin main && k sync >/dev/null; }
console() { curl -q -sS --fail --max-time 5 -o /dev/null http://127.0.0.1:7600/; }
is() { [ "$($1)" = "$2" ]; }
orders() { web /orders | cut -d' ' -f1; }
settled() { k status --json | grep -q '"settled": *true'; }
all_settled() { until_ok "${1:-180}" settled; }
revision() { k status --json | grep -o '"revision": *[0-9]*' | grep -o '[0-9]*'; }

# 20 requests a second. Every failed one is written down.
load_start() {
    : > $LOG/load.failed; : > $LOG/load.good; rm -f $LOG/load.stop
    for w in 1 2 3 4; do (
        while [ ! -e $LOG/load.stop ]; do
            web /ready >/dev/null 2>$LOG/load.err.$w && echo >> $LOG/load.good || echo "$(date +%T.%N) $(cat $LOG/load.err.$w)" >> $LOG/load.failed
            sleep 0.2
        done ) & done
}
load_stop() { touch $LOG/load.stop; sleep 1; }
# A check without requests proves nothing, so it fails.
load_check() {
    local good bad; good=$(wc -l < $LOG/load.good) bad=$(wc -l < $LOG/load.failed)
    if [ "$bad" -gt 0 ]; then fail "$1: $bad of $((good + bad)) requests failed, first: $(head -1 $LOG/load.failed)"
    elif [ "$good" -lt 10 ]; then fail "$1: only $good requests were sent"
    else pass "$1: none of $good requests failed"; fi
    : > $LOG/load.failed; : > $LOG/load.good
}

step1() {
    local t=$SECONDS
    mkdir -p /etc/kermanich
    echo "plainHttpRegistries: [\"${IMAGE%%/*}\"]" > /etc/kermanich/node.yaml
    # Only for this test: setup brings everything that it needs itself.
    command -v git >/dev/null || { apt-get -qq update; apt-get -qqy install git; } >/dev/null 2>&1
    git init -q --bare -b main $REPO
    "$BIN/kermanich" setup --from "$BIN" --installation e2e --source "file://$REPO" || { fail "1 setup"; exit 1; }
    "$BIN/kermanich" setup --from "$BIN" --installation e2e --source "file://$REPO" || fail "1 setup a second time"
    check "1 everything answers" until_ok 60 k status
    check "1 setup in under 5 minutes ($((SECONDS - t)) s)" [ $((SECONDS - t)) -lt 300 ]
}
step2() {
    git clone -q $REPO $WORK 2>/dev/null
    git -C $WORK config user.email e2e@example.invalid; git -C $WORK config user.name e2e
    git -C $WORK checkout -qb main 2>/dev/null
    cp -r "$HERE/repo/." $WORK
    sed -i "s|IMAGE|$IMAGE|" $WORK/packages/shop/*.yaml
    local t=$SECONDS
    commit "A web shop"
    check "2 the shop answers over HTTPS" until_ok 300 web /ready
    check "2 an order is stored" until_ok 120 web /orders -d first-order
    check "2 a file is stored" until_ok 120 web /uploads -d kept
    say "      a commit became a working shop in $((SECONDS - t)) s"
    check "2 the secret arrived" is "web /secret" true
    check "2 everything settles" all_settled
}
# A real connection out of the network of a running copy of `uploads`, which names nothing that it calls.
from_uploads() {
    local p; for p in $(pgrep -x shop); do grep -q ' /data ' "/proc/$p/mountinfo" && break; done
    [ -n "$p" ] && nsenter -t "$p" -n curl -q -sSk --max-time 5 -o /dev/null "$@"
}
step3() {
    local shop far; shop=$(k get Service/shop -n /shop --json | grep -o '"address": *"[0-9.]*"' | head -1 | grep -o '[0-9.]*[0-9]')
    far=$(getent ahostsv4 deb.debian.org | awk 'NR==1{print $1}')
    inside() { from_uploads "http://$shop/ready"; }
    outside() { from_uploads --resolve "deb.debian.org:443:$far" https://deb.debian.org/; }
    refused() { ! "$@" 2>/dev/null; }
    check "3 closed: no way to a program that is not named ($shop)" refused inside
    check "3 closed: no way to the internet ($far)" refused outside
    k why Service/uploads -n /shop --to Service/shop | tee $LOG/why-closed.txt
    check "3 why names what is missing" grep -q uses $LOG/why-closed.txt
    printf 'kind: NetworkPolicy\nname: open\nspec: {mode: report}\n' > $WORK/packages/shop/open.yaml
    commit "Open the network"
    # Without this the two refusals above could have any reason.
    check "3 opened: the program answers" until_ok 60 inside
    check "3 opened: the internet answers" until_ok 60 outside
    rm $WORK/packages/shop/open.yaml; commit "Close it again"
    check "3 closed again" until_ok 60 refused inside
    all_settled
}
step4() {
    sed -i 's/payByInvoice: false/payByInvoice: true/' $WORK/packages/shop/shop.yaml
    commit "Switch on payment by invoice"
    new() { for _ in 1 2 3 4 5 6; do web /config | grep -q 'payByInvoice: true' || return 1; done; }
    check "4 new settings reach every copy" until_ok 180 new
    all_settled; load_check "4 changing settings"
}
step5() {
    cp $WORK/packages/shop/shop.yaml /root/good.yaml
    sed -i '0,/args: \[serve\]/s//args: [broken]/' $WORK/packages/shop/shop.yaml
    commit "A version that does not start"
    stuck() { k why Service/shop -n /shop | grep -Eiq 'rollout|stopped|rejected'; }
    check "5 the rollout stops and says why" until_ok 180 stuck
    k why Service/shop -n /shop | tee $LOG/why.txt
    check "5 old copies keep serving" web /ready -o /dev/null
    cp /root/good.yaml $WORK/packages/shop/shop.yaml; commit "Back to the good version"
    check "5 settles again" all_settled; load_check "5 a broken version"
}
step6() {
    for i in $(seq 1 50); do
        [ $((i % 5)) = 1 ] && { sed -i "s/firstCopyFor: .*, d/firstCopyFor: $((i % 4 + 1))s, d/; s/payByInvoice: .*/payByInvoice: $i}/" $WORK/packages/shop/shop.yaml
            git -C $WORK commit -qam "Change $i"; git -C $WORK push -q origin main; timeout 5 kermanich sync >/dev/null 2>&1; }
        sleep "0.$((RANDOM % 10))"; systemctl kill -s KILL kermanich-core; until_ok 30 k status
    done
    check "6 settles after 50 kills" all_settled 300
    check "6 the last change is in force" until_ok 60 bash -c "curl -q -sS --cacert $CA --resolve shop.test:443:127.0.0.1 https://shop.test/config | grep -q 46"
    check "6 exactly one server and volume" [ "$(k get Volume -n /shop --json | grep -c '"kind": *"Volume"')" = 2 ]
    check "6 the order is still there" is orders 1
    load_check "6 killing the core 50 times"
}
step7() {
    systemctl stop kermanich-core kermanich-courier openbao kermanich-engine-postgres
    sleep 2
    local pid; pid=$(pgrep -f '^/shop serve' | head -1); kill -9 "$pid"
    back() { [ "$(pgrep -fc '^/shop serve')" = 4 ]; }
    check "7 a killed copy comes back without the core" until_ok 60 back
    sleep "${E2E_PAUSE:-600}"
    check "7 the web console answers without the core" console
    check "7 the shop works with everything else off" web /orders -d second-order -o /dev/null
    systemctl start openbao kermanich-courier kermanich-engine-postgres kermanich-core
    check "7 settles again" all_settled 300
    # The client may notice the kill itself, but not the ten minutes after it.
    local bad; bad=$(wc -l < $LOG/load.failed)
    check "7 at most 4 of $((bad + $(wc -l < $LOG/load.good))) requests failed ($bad)" [ "$bad" -le 4 ]
}
step8_before() { systemctl disable kermanich-core kermanich-courier openbao kermanich-engine-postgres 2>/dev/null; sync; }
step8_after() {
    check "8 the web console answers" until_ok 60 console
    systemctl is-active --quiet kermanich-core && fail "8 the core should be off"
    check "8 after a power cut the shop starts without the core" until_ok 180 web /ready
    check "8 the orders are still there" until_ok 60 is orders 2
    check "8 the file is still there" until_ok 60 is "web /uploads" kept
    systemctl enable --now openbao kermanich-courier kermanich-engine-postgres kermanich-core 2>/dev/null
    check "8 settles again" all_settled 300
}
step9() {
    load_start
    local id; id=$(k get Postgres/orders -n /shop --json | grep -m1 '"id"')
    rm -rf /root/dev.good; cp -r $WORK/targets/dev /root/dev.good
    echo 'kind: [' > $WORK/targets/dev/bad.yaml; commit "Break a file"; sleep 5
    check "9 a broken file is reported with its line" bash -c "kermanich status | grep -q 'bad.yaml:'"
    rm -rf $WORK/targets/dev/*; touch $WORK/targets/dev/.keep; commit "Empty the folder"; sleep 5
    check "9 still serving" is orders 2
    rm -rf $WORK/targets/dev; commit "Remove the folder"; sleep 5
    check "9 objects are detached" bash -c "kermanich get Postgres/orders -n /shop | grep -qi detached"
    check "9 still serving" is orders 2
    mkdir -p $WORK/targets; cp -r /root/dev.good $WORK/targets/dev; commit "Bring it back"
    check "9 settles" all_settled
    check "9 the same database" [ "$(k get Postgres/orders -n /shop --json | grep -m1 '"id"')" = "$id" ]
    load_stop; load_check "9 broken, empty, removed, returned"
}
step10() {
    # Before the database goes: without it the newest version fails, and may go back to one without this secret.
    check "11 the program has the planted secret" grep -rqsF "$(cat /root/marker)" /run/kermanich-node
    sed -i '/ref: Postgres/d' $WORK/packages/shop/shop.yaml
    rm $WORK/packages/shop/database.yaml
    # `migrate` had only this one in `uses`.
    python3 - $WORK/packages/shop/shop.yaml <<'P'
import sys
p = sys.argv[1]; docs = open(p).read().split("---\n")
open(p, "w").write("---\n".join(d for d in docs if "name: migrate" not in d))
P
    commit "Remove the database"
    asks() { k status | grep -q 'kermanich approve'; }
    check "10 removing a database waits for a person" until_ok 120 asks
    sleep 20
    check "10 it is still there" bash -c "kermanich get Postgres/orders -n /shop >/dev/null"
    local op; op=$(k status | grep -o 'kermanich approve [a-z0-9-]*' | head -1 | cut -d' ' -f3)
    # Root adds the first approver. This key is only a file, so it has to be said.
    [ -e /root/approver ] || ssh-keygen -q -t ed25519 -N '' -f /root/approver
    k approver add root /root/approver.pub --software
    k approve "$op" --yes --key /root/approver
    gone() { ! k get Postgres/orders -n /shop >/dev/null 2>&1; }
    check "10 after the permission it goes" until_ok 180 gone
}
step11() {
    local n control; n=$(cat /root/marker) control="control-$RANDOM$RANDOM$RANDOM"
    # Core dumps are in /var/lib/systemd.
    found() {
        grep -rqsF "$1" /var/lib/kermanich /var/lib/kermanich-node /var/lib/kermanich-courier /var/lib/openbao \
            /var/lib/systemd /var/log /tmp /etc/kermanich || journalctl --no-pager | grep -F "$1" >/dev/null
    }
    # A search that finds nothing proves something only if it can find something.
    logger "$control"; sleep 1
    check "11 the search works in the journal" found "$control"
    echo "$control-file" > /var/lib/kermanich/control
    check "11 the search works in files" found "$control-file"
    rm /var/lib/kermanich/control; sync
    nowhere() { ! found "$n"; }
    check "11 the planted secret is nowhere" nowhere
}
plant() {
    cat > $WORK/targets/dev/planted.yaml <<'Y'
kind: Secret
name: planted
spec:
  source: {import: {keys: [value]}}
  access:
    - {to: Service/shop}
Y
    commit "A secret that a person supplies"
    echo "$MARKER" > /root/marker
    sleep 3
    printf %s "$MARKER" | k secret set Secret/planted -n /shop --key value
    sed -i 's|    - {ref: Secret/session-key, as: SESSION}|&\n    - {ref: Secret/planted, at: /secrets/planted}|' $WORK/packages/shop/shop.yaml
    commit "The shop uses it"
    check "11 the planted secret is delivered" all_settled
}
step12() {
    all_settled; sleep 15
    local a b; a=$(revision); k sync >/dev/null; sleep 60; b=$(revision)
    check "12 a minute without changes writes nothing ($a, $b)" [ "$a" = "$b" ]
    k plan $WORK/targets/dev; check "12 the plan shows no changes" [ $? = 0 ]
}
# The files with the public keys lie on a web server with a certificate that this machine trusts. Another
# library checks the tokens, if /opt/pyjwt has PyJWT and `check_token.py` of the courier's tests.
step13() {
    local at=https://id.test:8443/e2e d=/srv/id t=$LOG/tokens; mkdir -p $d/e2e $t
    # An authority and a certificate from it: one that is both is refused, as by browsers.
    local ec="-newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes"
    openssl req -x509 $ec -days 2 -subj /CN=e2e-authority -keyout $d/ca.key -out /usr/local/share/ca-certificates/id-test.crt 2>/dev/null
    openssl req $ec -subj /CN=id.test -keyout $d/key.pem -out $d/id.csr 2>/dev/null
    printf 'subjectAltName=DNS:id.test\nbasicConstraints=CA:FALSE\n' > $d/ext
    openssl x509 -req -days 2 -in $d/id.csr -CA /usr/local/share/ca-certificates/id-test.crt -CAkey $d/ca.key -extfile $d/ext -out $d/id.crt 2>/dev/null
    update-ca-certificates >/dev/null 2>&1; grep -q id.test /etc/hosts || echo "127.0.0.1 id.test" >> /etc/hosts
    cat > $d/serve.py <<'P'
import functools, http.server, ssl
c = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
c.load_cert_chain("/srv/id/id.crt", "/srv/id/key.pem")
s = http.server.ThreadingHTTPServer(("127.0.0.1", 8443), functools.partial(http.server.SimpleHTTPRequestHandler, directory="/srv/id"))
s.socket = c.wrap_socket(s.socket, server_side=True)
s.serve_forever()
P
    systemctl reset-failed test-id 2>/dev/null; systemd-run -q --unit test-id python3 $d/serve.py
    until_ok 20 curl -q -s -o /dev/null https://id.test:8443/
    # What the newest copy that has this file sees in it.
    token_of() { local f; f=$(ls -t /run/kermanich-node/copies/*/c/main/identity/"$1" 2>/dev/null | head -1); [ -n "$f" ] && cat "$f"; }
    good() {
        k identity files $t/now >/dev/null; token_of "$1" > $t/token
        [ -d /opt/pyjwt ] || { say "      not checked: there is no PyJWT in /opt/pyjwt"; return 0; }
        PYTHONPATH=/opt/pyjwt python3 /opt/pyjwt/check_token.py $t/now/keys.json $t/token "$at" "$2"
    }
    ask_for() {
        sed -i '/identity: {tokens/d' $WORK/packages/shop/shop.yaml
        sed -i "0,/^  pod:/s|^  pod:|  pod:\n    identity: {tokens: [{audience: $2, file: $1}]}|" $WORK/packages/shop/shop.yaml
        commit "The shop shows who it is to $2"
    }
    there() { [ -n "$(token_of "$1")" ]; }
    sees() { k identity | grep -q "Outsiders find the right files"; }
    ask_for aws sts.amazonaws.com; k status | grep -q "identity issuer" && pass "13 the plan says what is missing" || fail "13 the plan says what is missing"
    k identity issuer $at >/dev/null; check "13 it says that nothing is published" eval '! sees'
    k identity files $d/e2e; check "13 outsiders find the files" sees
    k sync >/dev/null; check "13 a copy has its token" until_ok 180 there aws
    all_settled; check "13 another library accepts it" good aws sts.amazonaws.com
    k identity new-key; check "13 a new key signs nothing yet" eval '! k identity use-key 2 2>/dev/null'
    check "13 the old files are not enough now" eval '! sees'
    k identity files $d/e2e >/dev/null; check "13 both keys are published" sees
    check "13 after a theft it signs at once" k identity use-key 2 --now
    ask_for other https://vault.example.com; check "13 the next version has a new token" until_ok 180 there other
    all_settled; check "13 another library accepts the new key" good other https://vault.example.com
    check "13 the old key stays while its tokens live" eval '! k identity drop-keys 2>/dev/null'
    check "13 the old key goes" k identity drop-keys --now
    check "13 a token of the new key still counts" good other https://vault.example.com
    systemctl stop test-id; k identity | tail -2
}
memory() { systemctl show -p Id -p MemoryCurrent kermanich-core kermanich-courier openbao kermanich-engine-postgres kermanich-node | paste - - -; pgrep -fc kermanich-hold; }

case ${3:-first} in
    first) step1; step2; step3; load_start; step4; step5; step6; step7; load_stop; plant; memory; step8_before ;;
    second) step8_after; step9; step12; step10; step11; step13; memory ;;
    *) "$3" ;;
esac
say "$FAILED failed"
exit $FAILED
