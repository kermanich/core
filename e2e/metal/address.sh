#!/bin/bash
# Addresses move between machines, and a caller calls one of them ten times a second all the while. For each
# thing that goes wrong this prints the longest time in which the caller got no answer.
# Runs on the host of the virtual machines, after `e2e/protect/closed.sh` and with the same NAME:
#   address.sh
# m1 is the caller. m3, m4 and m5 share the addresses. The machines are on one network, on eth0.
set -uo pipefail
NAME=${NAME:-kerm-closed} FAILED=0
A=10.77.0.80 B=10.77.0.81 SIX=fd77::80
vm() { echo "$NAME-$1"; }
on() { local i=$1; shift; limactl shell --workdir / "$(vm "$i")" -- sudo bash -c "$*" 2> >(grep --line-buffered -v 'level=' >&2); }
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 1; done; }
state() { [ "$(on 1 'kermanich node list --json' | python3 -Ic "import json,sys; print(next((n['state'] for n in json.load(sys.stdin) if n['name']=='$1'), ''))")" = "$2" ]; }
# The machines whose kernel has this address.
who() { local i; for i in ${EDGES:-3 4 5}; do on $i "ip -o address show to $1" 2>/dev/null | grep -q . && printf %s $i; done; }
one() { [[ $(who "$1") =~ ^[345]$ ]]; }
is_on() { [ "$(who "$1")" = "$2" ]; }
moved() { local n; n=$(who "$1"); [[ $n =~ ^[345]$ ]] && [ "$n" != "$2" ]; }
# On how many machines the shop's copies are, by their addresses (100.64.<machine>.x). After a machine was lost all
# of them are on one, and they part a minute after another is there. Until then a power cut takes the whole shop,
# and that is not what is measured here.
copies() { on 1 'kermanich get Service/shop -n /shop' | grep -oE '^100\.64\.[0-9]+' | grep -oE '[0-9]+$' | sort -n | uniq -c | tr -s ' \n' ' '; }
apart() { [ "$(copies | wc -w)" -ge 4 ]; }
start() { ${KERM_VM_START:-limactl --tty=false start} "$(vm "$1")" >/dev/null; }

trap 'on 1 "systemctl stop caller" 2>/dev/null' EXIT

# ---- the caller ----
on 1 'cat > /root/caller.py' <<'P'
# Calls ten times a second and notes when an answer came. A call that waits does not hold up the next one.
import http.client, sys, threading, time
def call(to):
    try:
        c = http.client.HTTPConnection(to, 80, timeout=1)
        c.request("GET", "/ready", headers={"Host": "shop.test"})
        if c.getresponse().status == 200:
            with lock: out.write(f"{time.time():.3f}\n"); out.flush()
        c.close()
    except Exception: pass
lock, out = threading.Lock(), open("/run/answers", "w")
while True:
    threading.Thread(target=call, args=(sys.argv[1],), daemon=True).start()
    time.sleep(0.1)
P
# silence <since>: the longest time without an answer, in ms, from then until now.
on 1 'cat > /root/silence.py' <<'P'
import sys, time
since, last, most = float(sys.argv[1]), float(sys.argv[1]), 0
for t in sorted(float(l) for l in open("/run/answers") if l.strip()) + [time.time()]:
    if t >= since: most, last = max(most, t - last), t
print(round(most * 1000))
P
clock() { on 1 'date +%s.%N'; }
silence() { on 1 "python3 -I /root/silence.py $1"; }
# measure <what> <most ms> <seconds to wait> <command>
RESULTS=''
measure() {
    local what=$1 most=$2 wait=$3 t ms; shift 3
    t=$(clock); "$@"; sleep "$wait"; ms=$(silence "$t")
    RESULTS+=$(printf '%7s ms  %s (at most %s)' "$ms" "$what" "$most")$'\n'
    check "$what: longest silence $ms ms" [ "${ms:-99999}" -le "$most" ]
}

# ---- what runs ----
for i in 1 3 4 5; do
    on $i "printf '[Network]\nAddress=fd77::$i/64\n' > /etc/systemd/network/10-netplan-eth0.network.d/six.conf; networkctl reload; networkctl reconfigure eth0"
done
on 1 'kermanich node label m3 edge=yes; kermanich node label m4 edge=yes; kermanich node label m5 edge=yes' >/dev/null
for i in 1 2 3; do
    on $i "set -e; cd /root/shop
export GIT_AUTHOR_DATE=2026-12-22T01:00:00Z GIT_COMMITTER_DATE=2026-12-22T01:00:00Z GIT_AUTHOR_NAME=e2e GIT_COMMITTER_NAME=e2e GIT_AUTHOR_EMAIL=e2e@example.invalid GIT_COMMITTER_EMAIL=e2e@example.invalid
cat > targets/dev/entry.yaml <<Y
kind: Entry
name: public
spec:
  addresses: [$A, $B, \"$SIX\"]
  nodes: {labels: {edge: \"yes\"}}
  announce: {l2: {}}
Y
git add -A; git diff --cached --quiet || git commit -qm entry; git push -q origin main" || exit 1
done
on 1 'kermanich sync' >/dev/null
for a in $A $B $SIX; do check "$a is on one machine" until_ok 120 one $a; done
[ "$(who $A)" != "$(who $B)" ] && say "$A and $B are on different machines" || say "NOTE  $A and $B are on one machine"
check "a call over IPv6" until_ok 20 on 1 "curl -q -fsS --max-time 2 -o /dev/null -H 'Host: shop.test' 'http://[$SIX]/ready'"
check "status says where they are" until_ok 60 eval 'on 1 "kermanich get Entry/public -n /shop --output json" | grep -q "\"$A\": \"m[345]\""'
on 1 "systemctl reset-failed caller 2>/dev/null; systemd-run -q --unit caller python3 -I /root/caller.py $A"
sleep 3
measure "nothing happens" 500 20 true
say "copies and the machine's part of their address:$(copies)"
check "the shop runs on two machines" until_ok 240 apart; say "now:$(copies)"

# ---- a machine loses its power ----
# m3 runs no copy of the shop. The hard case is a machine that has the address and copies too.
[ "$(who $A)" != 3 ] || { on 3 'systemctl restart kermanich-node'; sleep 15; }
h=$(who $A); say "$A is on m$h"; check "and copies of the shop too" eval '[ "$h" = 4 ] || [ "$h" = 5 ]'
measure "power cut of the machine with the address" 5000 12 limactl stop -f "$(vm "$h")"
EDGES=$(tr -d "$h" <<< 345 | sed 's/./& /g')
check "another machine has it" one $A
unset EDGES; n=$(who $A)
measure "the machine comes back" 500 5 start "$h"
# m3 is a member that runs no programs, so it is closed when all is well.
well=ready; [ "$h" = 3 ] && well=closed
check "m$h is $well" until_ok 300 state "m$h" $well
sleep 20; check "the address stays where it is" is_on $A "$n"

# ---- the agent hangs ----
h=$(who $A)
measure "the agent hangs" 6000 12 on "$h" 'systemctl kill -s STOP kermanich-node'
check "the kernel took the address off, and another machine has it" moved $A "$h"
n=$(who $A)
measure "the agent goes on" 1500 10 on "$h" 'systemctl kill -s CONT kermanich-node'
check "the address stays where it is" is_on $A "$n"

# ---- the agent is replaced ----
h=$(who $A)
measure "the agent ends and starts again" 2000 12 on "$h" 'systemctl restart kermanich-node'
check "another machine has the address" moved $A "$h"

# ---- the proxy dies ----
h=$(who $A)
measure "the proxy dies" 3000 15 on "$h" 'pkill -9 -x envoy'
check "one machine has the address" one $A

# ---- a drain ----
h=$(who $A)
measure "drain" 2000 30 on 1 "kermanich node drain m$h --why 'the test' --for 1h"
check "another machine has the address" moved $A "$h"
on 1 "kermanich node undrain m$h" >/dev/null
sleep 20

# ---- the machines do not hear each other, but the caller hears them ----
h=$(who $A)
deaf() { on "$h" "nft 'add table inet deaf; add chain inet deaf o { type filter hook output priority -300; }; add rule inet deaf o meta l4proto 112 drop; add chain inet deaf i { type filter hook input priority -300; }; add rule inet deaf i meta l4proto 112 drop'"; }
measure "nobody hears the machine with the address" 2000 15 deaf
check "two machines have it" eval '[ "$(who $A | wc -c)" -ge 2 ]'
check "somebody is told" until_ok 150 eval 'on 1 "kermanich alert" | grep -q "do not hear each other"'
measure "they hear each other again" 2000 10 on "$h" 'nft delete table inet deaf'
check "one machine has it" one $A

# ---- no core ----
check "the shop runs on two machines again" until_ok 240 apart; say "copies:$(copies)"
off() { local i; for i in 1 2 3; do on $i 'systemctl stop kermanich-core'; done; }
measure "every core stops" 500 15 off
h=$(who $A); [ "$h" = 3 ] && say "NOTE  the holder is a member of the core too"
measure "power cut of the machine with the address, without a core" 5000 12 limactl stop -f "$(vm "$h")"
EDGES=$(tr -d "$h" <<< 345 | sed 's/./& /g')
check "another machine has it" one $A
n=$(who $A)
measure "the agent there starts again, without a core" 5000 15 on "$n" 'systemctl restart kermanich-node'
check "one machine has it" one $A
unset EDGES
start "$h"
for i in 1 2 3; do on $i 'systemctl start kermanich-core'; done
check "all as before" until_ok 300 eval 'state m3 closed && state m4 ready && state m5 ready'
sleep 15
for a in $A $B $SIX; do check "$a is on one machine" one $a; done

# told <words for python>: whether an alert about an address is like that.
told() { on 1 'kermanich alert --json' | python3 -Ic "import json,sys; sys.exit(not any($1 for a in json.load(sys.stdin)['alerts'] if a['name'].startswith('address:') and not a['ended']))"; }
no() { ! "$@"; }
check "no machine of ours was called a stranger" no told "a['name'].endswith('/stranger')"
check "nobody is told that an address is nowhere, because no gap was long" no told "a['name'].count('/') == 0"
check "no alert about an address goes on" until_ok 60 no told "not a.get('away')"
on 1 'kermanich why Entry/public -n /shop; kermanich alert' || true
printf 'Longest time without an answer:\n%s' "$RESULTS"
say "failed steps: $FAILED"; exit $FAILED
