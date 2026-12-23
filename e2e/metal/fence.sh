#!/bin/bash
# A machine is cut off, its power is taken through a management controller, and its numbered copy goes on
# elsewhere. Runs on the host of the virtual machines, after `e2e/protect/closed.sh` and with the same NAME:
#   BMC=<address of this host that the machines reach>:8443 fence.sh <folder with kerm-redfish>
# `limactl` makes, switches and enters the machines. On another host something with the same commands will do.
set -uo pipefail
OUT=$1 NAME=${NAME:-kerm-closed} BMC=${BMC:?} FAILED=0
D=$(mktemp -d); chmod 700 "$D"; server=''; watcher=''
trap 'kill $server $watcher 2>/dev/null; rm -rf "$D"' EXIT
vm() { echo "$NAME-$1"; }
on() { local i=$1; shift; limactl shell --workdir / "$(vm "$i")" -- sudo bash -c "$*" 2> >(grep --line-buffered -v 'level=' >&2); }
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 2; done; }
# field <list command> <name> <field>
field() { on 1 "kermanich $1 --json" | python3 -Ic "import json,sys; print(next((n['$3'] for n in json.load(sys.stdin) if n['name']=='$2'), ''))"; }
state() { [ "$(field 'node list' "$1" state)" = "$2" ]; }
power() { limactl list | awk -v n="$(vm "$1")" '$1==n {print (/ on( |$)|Running/) ? "On" : "Off"}'; }
powered() { [ "$(power "$1")" = "$2" ]; }
# Whether the program of the numbered copy runs on this machine, as its kernel says.
runs() { on "$1" "grep -lz '^COPY=only-0\$' /proc/[0-9]*/environ 2>/dev/null | grep -q ." 2>/dev/null; }
where() { local i; for i in 4 5; do runs $i && echo $i && return; done; return 1; }
cut_off() { on "$1" "nft 'add table inet cut; add chain inet cut i { type filter hook input priority -300; }; add chain inet cut o { type filter hook output priority -300; }; add rule inet cut i ip saddr 10.77.0.0/24 drop; add rule inet cut o ip daddr 10.77.0.0/24 drop'"; }
heal() { on "$1" "nft delete table inet cut"; }
approve() {
    local op; op=$(on 1 kermanich status | grep -o 'kermanich approve op-[a-z0-9]*' | awk '{print $3}' | sort -u | head -1)
    [ -n "$op" ] && on 1 "kermanich approve $op --yes --key /root/approver"
}
declare_power() { # machine, ask|automatic, more
    on 1 "kermanich node power set m$1 --address https://$BMC --system /redfish/v1/Systems/m$1 --secret Secret/bmc -n /shop --fence $2 ${3:-}"
}

# ---- the controllers ----
systems=''
for i in 4 5; do
    v=$(vm $i); uuid=$(on $i 'cat /sys/class/dmi/id/product_uuid 2>/dev/null' | tr -d '\r\n')
    systems+=${systems:+,}$(python3 -Ic 'import json,sys; n,v,u=sys.argv[1:]; print(json.dumps(n)+":"+json.dumps({"uuid":u,"off":"limactl stop -f "+v,"on":"limactl start "+v,"state":"limactl list | awk -v n="+v+" \x27$1==n {print (/ on( |$)|Running/) ? \"On\" : \"Off\"}\x27"}))' "m$i" "$v" "$uuid")
done
echo "{\"listen\":\"$BMC\",\"systems\":{$systems}}" > "$D/machines.json"
"$OUT/kerm-redfish" "$D" > "$D/log" 2>&1 & server=$!
sleep 1; kill -0 $server || { cat "$D/log"; exit 1; }
print=$(cat "$D/certificate")

# ---- what runs ----
on 1 "[ -e /root/approver ] || { ssh-keygen -q -t ed25519 -N '' -f /root/approver; kermanich approver add root /root/approver.pub --software; }" >/dev/null
on 1 'kermanich node close m1 --why "only m4 and m5 run programs"' >/dev/null
for i in 1 2 3; do
    on $i 'set -e; cd /root/shop
export GIT_AUTHOR_DATE=2026-12-22T00:00:00Z GIT_COMMITTER_DATE=2026-12-22T00:00:00Z GIT_AUTHOR_NAME=e2e GIT_COMMITTER_NAME=e2e GIT_AUTHOR_EMAIL=e2e@example.invalid GIT_COMMITTER_EMAIL=e2e@example.invalid
cat > targets/dev/only.yaml <<Y
kind: Secret
name: bmc
spec: {source: {import: {keys: [username, password]}}}
---
# One number, and no disk: it may go to another machine once the first one is proven to be off.
kind: StatefulService
name: only
spec:
  copies: 1
  ports: [{port: 80, to: http, protocol: http}]
  pod:
    containers:
      main:
        image: $(kerm-e2e image)
        args: [serve]
        env: {COPY: {self: name}, NODE: {self: node}}
        ports: {http: 8080}
        resources: {cpu: 20m, memory: 32Mi}
        checks: {ready: {http: /ready, every: 1s}}
Y
git add -A; git diff --cached --quiet || git commit -qm only; git push -q origin main' || exit 1
done
on 1 'kermanich sync' >/dev/null
check "the numbered copy runs" until_ok 240 where
on 1 "kermanich secret set Secret/bmc -n /shop --key username --key password" < "$D/login" >/dev/null
sleep 5

# ---- settings ----
t=$(declare_power 4 ask 2>&1) && no=1 || no=0
check "a certificate that nobody knows is refused and named" [ $no = 0 -a "${t/$print/}" != "$t" ]
check "nothing was asked with the login yet" [ "$(grep -c m4 "$D/log")" = 0 ]
for i in 4 5; do check "the controller of m$i works" declare_power $i automatic "--certificate $print"; done
same=$(field 'node power list' m4 same); say "the core can compare machine and controller: $same"

# ---- lost, off, elsewhere ----
i=$(where); o=$((9 - i)); how=automatic; [ "$same" = True ] || how=signed
# Asked once a second: never on both.
( while sleep 1; do runs 4 && runs 5 && date +%T; done ) > "$D/twice" 2>/dev/null & watcher=$!
say "the copy is on m$i, which is cut off now ($how)"; begin=$SECONDS
cut_off "$i"
check "m$i is lost" until_ok 120 state "m$i" lost
check "and still has power and runs the copy" eval 'powered $i On && runs $i'
if [ $how = signed ]; then check "a question, and a signature" until_ok 180 approve; fi
check "m$i is off, as its host says" until_ok 240 powered "$i" Off
check "the core has read it back" until_ok 60 state "m$i" off
check "the copy runs on m$o" until_ok 120 runs "$o"
say "$((SECONDS - begin)) s after the cut"
sleep 30; check "nobody switches it on by himself" powered "$i" Off

# ---- on again ----
check "a person switches it on" on 1 "kermanich node power on m$i --why 'the test goes on'"
check "m$i is ready" until_ok 300 state "m$i" ready
sleep 60
check "its old copy did not start again" eval '! runs $i && runs $o'
kill $watcher; watcher=''
check "at no moment on both" [ ! -s "$D/twice" ]

# ---- a controller that lies ----
declare_power "$o" ask "--certificate $print" >/dev/null
echo liar > "$D/mode"; cut_off "$o"
check "m$o is lost" until_ok 120 state "m$o" lost
check "a signature for m$o" until_ok 180 approve
check "the core believes the controller" until_ok 120 state "m$o" off
check "but the machine runs" powered "$o" On
heal "$o"
check "it comes back in the same boot and is barred" until_ok 90 state "m$o" barred
alerted() { on 1 "kermanich alert" | grep -q "m$1 still runs"; }
check "the alert says so" until_ok 40 alerted "$o"
rm "$D/mode"
limactl stop -f "$(vm "$o")" >/dev/null 2>&1; ${KERM_VM_START:-limactl --tty=false start} "$(vm "$o")" >/dev/null
check "a new boot ends that" until_ok 300 state "m$o" ready
check "one copy, on m$i" until_ok 120 eval 'runs $i && ! runs $o'

# ---- the login ----
password=$(sed -n 2p "$D/login")
leaks() { local j; for j in 1 2 3; do printf '%s' "$password" | on $j 'read -r p; journalctl -o cat | grep -cF -- "$p"; { kermanich history Secret/bmc -n /shop; kermanich node power list --json; kermanich alert; } 2>/dev/null | grep -cF -- "$p"; grep -rlF -- "$p" /var/lib/kermanich* 2>/dev/null'; done | grep -v '^0$'; }
check "the login is in no log, history or store" eval '[ -z "$(leaks)" ]'
on 1 'kermanich node power list; kermanich doctor' || true
cat "$D/log"; say "failed steps: $FAILED"; exit $FAILED
