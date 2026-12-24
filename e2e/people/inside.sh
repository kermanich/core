#!/bin/bash
# Runs in the test VM as root: alerts and sign-in with everything real except the outside: a receiver of
# webhooks, a mail server and a sign-in provider on this machine. The exit code is the number of failed steps.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) BIN=$HERE/bin WORK=/root/ops GOT=/root/got
export PATH=$PATH:/usr/local/bin
FAILED=0
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
refused() { ! "$@" >/dev/null 2>&1; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 1; done; }
k() { kermanich "$@"; }
commit() { git -C $WORK add -A && git -C $WORK commit -qm "$1" && git -C $WORK push -q origin main && k sync >/dev/null; }
said() { grep " $1 " $GOT | tail -1 | grep -q -- "$2"; }
b() { python3 "$HERE/browser.py" "$@"; }
# A token has no blanks, and every refusal has some.
token() { [[ $T =~ ^[^[:space:]]{30,}$ ]]; }
# As another computer: this mount namespace has no core.
far() { unshare -m bash -c 'mount -t tmpfs none /run && exec "$@"' - env -u KERMANICH_RUN HOME=/root/far kermanich "$@"; }

{ apt-get -qq update && apt-get -qqy install git python3 curl; } >/dev/null 2>&1
git init -q --bare -b main /srv/ops.git
IP=$(ip -4 -o addr show scope global | awk '{print $4}' | cut -d/ -f1 | head -1)
"$BIN/kermanich" setup --from "$BIN" --installation e2e --source file:///srv/ops.git --address "$IP" >/root/setup.log 2>&1
check "setup" until_ok 60 k status
git clone -q /srv/ops.git $WORK 2>/dev/null; git -C $WORK config user.email e@example.invalid; git -C $WORK config user.name e
git -C $WORK checkout -qb main 2>/dev/null; cp -r "$HERE/repo/targets" "$HERE/repo/packages" $WORK
commit "Who is told"
check "the files are applied" until_ok 60 k get Telemetry/t -n /ops
touch $GOT; python3 "$HERE/outside.py" $GOT & OUTSIDE=$!
MARK=$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')

# Alerts
echo "http://127.0.0.1:2580/hook-$MARK" | k secret set Secret/hook -n /ops --key url >/dev/null
echo "http://127.0.0.1:2580/alive-$MARK" | k secret set Secret/alive -n /ops --key url >/dev/null
until_ok 60 k alert test; check "a test message arrives by webhook" until_ok 30 said hook test
check "a test message arrives by mail" until_ok 30 said mail Subject
check "the address outside is called" until_ok 90 said alive "alive-$MARK"
cp "$HERE/repo/broken.yaml" $WORK/packages/ops/; commit "A program that never starts"
BEGAN=$(date +%s)

# Sign-in
head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n' > /root/client; chmod 600 /root/client
provider() { # claims
    pkill -x provider; sleep 0.5
    "$BIN/provider" 7790 us http://localhost:7600/signin "$1" < /root/client >/dev/null 2>&1 & sleep 0.5
}
provider '{"sub":"42","email":"ann@example.com","email_verified":true}'
k secret set Secret/signin -n /ops --key client-secret < /root/client >/dev/null
SET="person provider --issuer http://127.0.0.1:7790 --client us --secret Secret/signin -n /ops --console http://localhost:7600"
check "a provider is set" k $SET --groups groups
sleep 3; W=$(b in)
check "somebody unknown waits: $W" grep -q '^waits ' <<< "$W"
check "an owner accepts them" k person accept "${W#waits }" --as ann
check "without a role they stay outside" grep -q '^no NoRole' <<< "$(b in)"
k role grant root owner >/dev/null; k role grant ann operator >/dev/null
T=$(b in); check "with a role they are in" token
check "the console says who it is" grep -q '"sso": true' <<< "$(b ask "$T" session '{}')"
check "a change carries their name" grep -q '^200' <<< "$(b ask "$T" alert-test '{}')"
k role grant ann owner >/dev/null
check "an owner by sign-in makes no key and no machine" grep -q '^403' <<< "$(b ask "$T" node-add '{"name":"n9"}')"
b ask "$T" session '{}' | grep -o 'kj1[^"]*' > /root/where
mkdir -p /root/far; far signin "$(cat /root/where)" > /root/far.out 2>&1 & FAR=$!
until_ok 20 grep -qE '^  [A-Z]{4}-[A-Z]{4}$' /root/far.out; CODE=$(grep -oE '[A-Z]{4}-[A-Z]{4}$' /root/far.out | head -1)
FINGER=$(sed -n 's/.*which is \(.*\)\.$/\1/p' /root/far.out)
check "the console shows the same key as the computer: $FINGER" grep -qF "$FINGER" <<< "$(b ask "$T" computer "{\"code\":\"$CODE\"}")"
check "before that the computer is nobody" refused far status
b ask "$T" computer-allow "{\"code\":\"$CODE\"}" >/dev/null; wait $FAR; cat /root/far.out | tail -1
check "the other computer is signed in" far status
EVE=$(HOME=/root/eve kermanich key new | grep -oE '[0-9a-f]{64}')
check "it cannot let anybody else in" refused far key add eve "$EVE"
b live "$T" > /root/live.out & sleep 3
mkdir -p /root/own; KEY=$(HOME=/root/own kermanich key new | grep -oE '[0-9a-f]{64}')
OWN=$(k key add ann "$KEY" | grep -oE 'kj1[^ ]*'); own() { unshare -m bash -c 'mount -t tmpfs none /run && exec "$@"' - env -u KERMANICH_RUN HOME=/root/own kermanich "$@"; }
own key use "$OWN" >/dev/null; check "a key of their own lets them in" own status
far logs nothing >/dev/null 2>&1; AT=$(date +%s); SAID=$(k person block ann)
check "blocked: the answer names the key" grep -q 'opens nothing now' <<< "$SAID"
check "blocked: their own key is out" refused own status
check "blocked: the next change is refused" grep -q '"SignedOut"' <<< "$(b ask "$T" alert-test '{}')"
check "blocked: the other computer is out" refused far status
until_ok 20 grep -qE '^[0-9]+$' /root/live.out
check "blocked: the open page ends after $(($(tail -1 /root/live.out) - AT)) s" [ $(($(tail -1 /root/live.out) - AT)) -le 7 ]
check "blocked: no new sign-in" grep -q '^no Blocked' <<< "$(b in)"
provider '{"sub":"7","preferred_username":"bob","groups":["ops"]}'; k role grant group:ops viewer >/dev/null
# This provider has other keys, and the core reads them again 10 s after it last did, not earlier.
for _ in $(seq 15); do T=$(b in); token && break; sleep 1; done
check "a group with a role comes in by itself" token
pkill -x provider
check "the provider is down: whoever is in stays" grep -q '^200' <<< "$(b ask "$T" session '{}')"
check "the provider is down: nobody new comes in" grep -q '^no ' <<< "$(b in)"
check "the provider is down: root comes in" k ui
k person list

# Alerts again. A program that is not ready is told after 15 minutes, also when the core restarts meanwhile.
systemctl restart kermanich-core; until_ok 60 k status
until_ok $((BEGAN + 1140 - $(date +%s))) said hook ready:/ops/Service/broken
check "a program that never starts is told after $(($(date +%s) - BEGAN)) s" said hook ready:/ops/Service/broken
systemctl restart kermanich-core; until_ok 60 k status; sleep 90
check "once, also after a restart" [ "$(grep ' hook ' $GOT | grep -c '"alerts":\[{[^]]*broken')" = 1 ]
k alert
rm $WORK/packages/ops/broken.yaml; commit "Without it"
ended() { grep ' hook ' $GOT | grep -q '"ended":\[{[^]]*broken'; }
check "its end is told" until_ok 480 ended
systemctl stop kermanich-core; sleep 5; N=$(grep -c ' alive ' $GOT); sleep 130
check "without a core nobody calls the address outside" [ "$(grep -c ' alive ' $GOT)" = "$N" ]
systemctl start kermanich-core; until_ok 60 k status
again() { [ "$(grep -c ' alive ' $GOT)" -gt "$N" ]; }
check "with it somebody does" until_ok 100 again

# No value anywhere: not in messages, logs or the store.
for w in "$MARK" "$(cat /root/client)"; do
    grep -v ' alive ' $GOT | grep -qF "$w"; check "no value in messages" [ $? = 1 ]
    journalctl --no-pager | grep -v COMMAND | grep -qF "$w"; check "no value in the logs of the machine" [ $? = 1 ]
    grep -rqF "$w" /var/lib/kermanich /var/lib/kermanich-ui 2>/dev/null; check "no value in the data of the core" [ $? = 1 ]
done
kill $OUTSIDE
echo "failed steps: $FAILED"; exit $FAILED
