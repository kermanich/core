#!/bin/bash
# Three machines announce an address to a router with BGP, and a caller calls it twenty times a second through that
# router. For each thing that goes wrong this prints how many calls failed, and for how long some did.
# Runs on the host of the virtual machines, after `e2e/protect/closed.sh` and with the same NAME:
#   bgp.sh <folder with gobgp_4.12.0_linux_<amd64 or arm64>.tar.gz>
# m1 is the caller, m3, m4 and m5 have the address, and the router is a network of its own on m2 (`router.sh`). m3
# gets GoBGP from the folder, as a machine without a way out. m4 and m5 download it themselves.
#   CUTS=10 bgp.sh <folder>    only cuts the power of m5 so often, every second time without a core, and prints for
#                              each where the time went (`line.py`). The raw files stay in $KEPT.
set -uo pipefail
FROM=${1:?} NAME=${NAME:-kerm-closed} FAILED=0
HERE=$(cd "$(dirname "$0")" && pwd)
A=10.78.0.80 SIX=fd78::80 ROUTER=${ROUTER:-10.77.0.250} ROUTER6=${ROUTER6:-fd77::250}
vm() { echo "$NAME-$1"; }
on() { local i=$1; shift; limactl shell --workdir / "$(vm "$i")" -- sudo bash -c "$*" 2> >(grep --line-buffered -v 'level=' >&2); }
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 1; done; }
state() { [ "$(on 1 'kermanich node list --json' | python3 -Ic "import json,sys; print(next((n['state'] for n in json.load(sys.stdin) if n['name']=='$1'), ''))")" = "$2" ]; }
start() { ${KERM_VM_START:-limactl --tty=false start} "$(vm "$1")" >/dev/null; }
# ways <address> <n>: the router sends its callers to so many machines.
ways() { [ "$(on 2 "/root/router.sh ways $1")" = "$2" ]; }
told() { on 1 'kermanich alert --json' | python3 -Ic "import json,sys; sys.exit(not any($1 for a in json.load(sys.stdin)['alerts'] if a['name'].startswith('address:') and not a['ended']))"; }
no() { ! "$@"; }
trap 'on 1 "systemctl stop caller; ip route del $A/32; ip -6 route del $SIX/128" 2>/dev/null; on 2 "/root/router.sh down" 2>/dev/null' EXIT

# ---- GoBGP, checked ----
case $(on 2 uname -m | tr -d '\r\n') in
x86_64) arch=amd64 sum=d8c13378acab82f2c962b1dc865b431f0c3f111cd027099f3b8da3f0a5ec6e8c ;;
aarch64) arch=arm64 sum=f9709506edff175f91afada711b680fafb24cb44717b5fd384ff905c5eddaa81 ;;
*) say "no GoBGP for the processor of m2"; exit 1 ;;
esac
file=gobgp_4.12.0_linux_$arch.tar.gz
[ -f "$FROM/$file" ] || { say "$FROM/$file is missing"; exit 1; }
on 2 "set -e; rm -rf /root/gobgp; mkdir -p /root/gobgp; cd /root/gobgp; cat > a.tar.gz; echo '$sum  a.tar.gz' | sha256sum -c --quiet; tar -xzf a.tar.gz --no-same-owner gobgp gobgpd" < "$FROM/$file" || { say "$file is not the right one"; exit 1; }
on 3 "mkdir -p /var/lib/kermanich-node/gobgp-4.12.0; cat > /var/lib/kermanich-node/gobgp-4.12.0/$file" < "$FROM/$file"

# ---- the caller ----
on 1 'cat > /root/calls.py' <<'P'
# Calls twenty times a second and notes when each call began, whether it was answered, its port, how many ms it
# took, and what went wrong.
import http.client, socket, sys, threading, time
def call(to, at):
    ok = port = 0; why = "-"
    try:
        c = http.client.HTTPConnection(to, 80, timeout=1)
        c.sock = socket.socket(); c.sock.settimeout(1); c.sock.bind(("", 0)); port = c.sock.getsockname()[1]
        c.sock.connect((to, 80))
        c.request("GET", "/ready", headers={"Host": "shop.test", "X-Call": str(port)})
        code = c.getresponse().status; ok = int(code == 200); why = "-" if ok else str(code)
        c.close()
    except Exception as e: why = type(e).__name__
    with lock: out.write(f"{at:.4f} {ok} {port} {(time.time() - at) * 1000:.0f} {why}\n"); out.flush()
lock, out = threading.Lock(), open("/run/calls", "a")
while True:
    threading.Thread(target=call, args=(sys.argv[1], time.time()), daemon=True).start()
    time.sleep(0.05)
P
# failed <since>: calls, how many of them failed, and ms between the first and the last that did.
on 1 'cat > /root/failed.py' <<'P'
import sys
l = [x.split() for x in open("/run/calls") if x.count(" ") == 4 and x.endswith("\n")]
l = sorted((float(x[0]), x[1]) for x in l if float(x[0]) >= float(sys.argv[1]))
bad = [t for t, ok in l if ok == "0"]
print(len(l), len(bad), round((bad[-1] - bad[0]) * 1000) + 50 if bad else 0)
P
RESULTS=''
# measure <what> <most ms> <seconds to wait> <command>
measure() {
    local what=$1 most=$2 wait=$3 t all bad ms; shift 3
    t=$(on 1 'date +%s.%N'); "$@"; sleep "$wait"
    read -r all bad ms <<< "$(on 1 "python3 -I /root/failed.py $t")"
    RESULTS+=$(printf '%6s ms  %4s of %5s calls failed  %s (at most %s ms)' "$ms" "$bad" "$all" "$what" "$most")$'\n'
    check "$what: $bad of $all calls failed, over $ms ms" [ "${all:-0}" -gt $((wait * 10)) -a "${ms:-99999}" -le "$most" ]
}

# ---- what runs ----
for i in 1 3 4 5; do
    on $i "printf '[Network]\nAddress=fd77::$i/64\n' > /etc/systemd/network/10-netplan-eth0.network.d/six.conf; networkctl reload; networkctl reconfigure eth0"
done
on 1 'kermanich node label m3 edge=yes; kermanich node label m4 edge=yes; kermanich node label m5 edge=yes' >/dev/null
on 2 'cat > /root/router.sh; chmod 755 /root/router.sh' < "$HERE/router.sh"
sleep 3
on 2 "/root/router.sh up /root/gobgp $ROUTER $ROUTER6 10.77.0.3 10.77.0.4 10.77.0.5 fd77::3 fd77::4 fd77::5" || { say "no router"; exit 1; }
on 1 "sysctl -qw net.ipv4.conf.eth0.accept_redirects=0 net.ipv4.conf.all.accept_redirects=0 net.ipv6.conf.eth0.accept_redirects=0
ip route replace $A/32 via $ROUTER; ip -6 route replace $SIX/128 via $ROUTER6 dev eth0"
check "the caller reaches the router" until_ok 20 on 1 "ping -c1 -W1 $ROUTER"
for i in 1 2 3; do
    on $i "set -e; cd /root/shop
export GIT_AUTHOR_DATE=2026-12-22T02:00:00Z GIT_COMMITTER_DATE=2026-12-22T02:00:00Z GIT_AUTHOR_NAME=e2e GIT_COMMITTER_NAME=e2e GIT_AUTHOR_EMAIL=e2e@example.invalid GIT_COMMITTER_EMAIL=e2e@example.invalid
cat > targets/dev/entry.yaml <<Y
kind: Entry
name: public
spec:
  addresses: [$A, \"$SIX\"]
  nodes: {labels: {edge: \"yes\"}}
  announce:
    bgp:
      asn: 64512
      peers: [{address: $ROUTER, asn: 64601}, {address: \"$ROUTER6\", asn: 64601}]
Y
git add -A; git diff --cached --quiet || git commit -qm bgp; git push -q origin main" || exit 1
done
on 1 'kermanich sync' >/dev/null
for a in $A $SIX; do check "the router has $a from three machines" until_ok 240 ways $a 3; done
for i in 3 4 5; do check "m$i runs GoBGP as nobody else" on $i 'p=$(pgrep -x gobgpd) && grep -q "^Uid:.61179" /proc/$p/status'; done
check "a call over IPv6" until_ok 20 on 1 "curl -q -fsS --max-time 2 -o /dev/null -H 'Host: shop.test' 'http://[$SIX]/ready'"
check "status names all three" until_ok 60 eval 'on 1 "kermanich get Entry/public -n /shop --output json" | grep -q "\"$A\": \"m3, m4, m5\""'
on 1 "systemctl reset-failed caller 2>/dev/null; systemd-run -q --unit caller python3 -I /root/calls.py $A"
sleep 3
measure "nothing happens" 0 20 true

off() { local i; for i in 1 2 3; do on $i 'systemctl stop kermanich-core'; done; }
cores() { local i; for i in 1 2 3; do on $i 'systemctl start kermanich-core'; done; }
# ---- only power cuts, looked at closely ----
if [ -n "${CUTS:-}" ]; then
    KEPT=${KEPT:-$(mktemp -d)}; on 2 'cat > /root/trace.py' < "$HERE/trace.py"
    for i in 3 4; do on $i 'cat > /root/hops.py' < "$HERE/hops.py"; done
    on 5 'ip -4 -o addr' > "$KEPT/m5"
    for n in $(seq "$CUTS"); do
        what="cut $n, with a core"; [ $((n % 2)) = 1 ] || { what="cut $n, without a core"; off; sleep 3; }
        t=$(on 2 'date +%s'); on 2 '/root/router.sh trace /root/trace.py'; on 1 ': > /run/calls'
        for i in 3 4; do on $i "systemd-run -q --collect --unit hops -p StandardOutput=truncate:/run/hops python3 -I /root/hops.py $A"; done; sleep 3
        limactl stop -f "$(vm 5)" >/dev/null 2>&1; sleep 8
        on 2 '/root/router.sh untrace' > "$KEPT/$n.trace"; on 1 'cat /run/calls' > "$KEPT/$n.calls"
        on 2 "journalctl -u kerm-router-bgp -o short-unix --no-pager --since @$t" > "$KEPT/$n.journal"
        for i in 3 4; do on $i 'systemctl stop hops; cat /run/hops' > "$KEPT/$n.m$i"; done
        python3 -I "$HERE/line.py" "$KEPT/$n.trace" "$KEPT/$n.journal" "$KEPT/$n.calls" 10.77.0.5 $A "$what" "$KEPT/m5" "$KEPT/$n.m3" "$KEPT/$n.m4" || FAILED=$((FAILED + 1))
        [ $((n % 2)) = 1 ] || cores
        start 5
        until_ok 300 state m5 ready && until_ok 90 ways $A 3 && until_ok 30 ways $SIX 3 || { say "m5 does not come back"; exit 1; }
        sleep 5
    done
    say "the raw files are in $KEPT"; exit $FAILED
fi

# ---- a machine loses its power ----
measure "power cut of m5" 1500 12 limactl stop -f "$(vm 5)"
check "the router sends callers to the two others" ways $A 2
measure "m5 comes back" 500 5 start 5
check "m5 is ready" until_ok 300 state m5 ready
check "and announces the address again" until_ok 60 ways $A 3

# ---- the agent hangs: its proxy serves on, and the guard takes the routes away ----
measure "the agent of m4 hangs" 500 10 on 4 'systemctl kill -s STOP kermanich-node'
check "m4 announces nothing" ways $A 2
measure "the agent goes on" 500 15 on 4 'systemctl kill -s CONT kermanich-node'
check "m4 announces the address again" until_ok 30 ways $A 3
measure "the agent of m4 starts again" 500 15 on 4 'systemctl restart kermanich-node'
check "all three again" until_ok 60 ways $A 3

# ---- programs die ----
measure "GoBGP of m4 is killed" 500 15 on 4 'pkill -9 -x gobgpd'
check "it runs again" until_ok 60 ways $A 3
measure "the proxy of m4 dies" 2000 15 on 4 'pkill -9 -x envoy'
check "all three again" until_ok 60 ways $A 3

# ---- a drain ----
measure "drain of m4" 500 30 on 1 "kermanich node drain m4 --why 'the test' --for 1h"
check "m4 announces nothing" ways $A 2
on 1 "kermanich node undrain m4" >/dev/null
check "all three again" until_ok 60 ways $A 3

# ---- no core ----
measure "every core stops" 0 15 off
measure "power cut of m5, without a core" 1500 12 limactl stop -f "$(vm 5)"
measure "the agent of m4 starts again, without a core" 500 15 on 4 'systemctl restart kermanich-node'
check "m4 announces the address again" until_ok 60 ways $A 2
start 5; cores
check "all as before" until_ok 300 eval 'state m3 closed && state m4 ready && state m5 ready'
check "all three again" until_ok 60 ways $A 3
check "nobody is told of an address" no told True

# ---- the router speaks no more ----
on 2 '/root/router.sh silent'
check "somebody is told that nobody announces it" until_ok 180 told "a['name'] == 'address:$A'"
on 2 '/root/router.sh speak'
check "all three again" until_ok 60 ways $A 3
check "the alert is not seen any more" until_ok 60 no told "not a.get('away')"

on 1 'kermanich why Entry/public -n /shop; kermanich alert' || true
printf 'From the first to the last call that failed:\n%s' "$RESULTS"
say "failed steps: $FAILED"; exit $FAILED
