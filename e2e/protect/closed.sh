#!/bin/bash
# Three members without programs and two machines that only run programs. Runs on the Mac:
#   closed.sh <folder with the Linux programs and kerm-e2e>
# VMs are clones of `kerm-base`, with 2 GiB each. `NAME` is the beginning of their names.
set -uo pipefail
OUT=$1 HERE=$(cd "$(dirname "$0")" && pwd) NAME=${NAME:-kerm-closed} FAILED=0
REPO=$HERE/../build4/repo
vm() { echo "$NAME-$1"; }
on() { local i=$1; shift; limactl shell --workdir / "$(vm "$i")" -- sudo bash -c "$*" 2> >(grep --line-buffered -v 'level=' >&2); }
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 2; done; }
settled() { on "$1" 'kermanich status --json' | grep -q '"settled": *true'; }
# states: name=state of all machines in one line
states() { on "$1" 'kermanich node list --json' | python3 -Ic 'import json,sys; print(*sorted(n["name"]+"="+n["state"] for n in json.load(sys.stdin)))'; }
is() { local want=$1; shift; [ "$("$@")" = "$want" ]; }
# Accepts the machine as a person would, after looking at the fingerprint on both.
accept() {
    local f end=$((SECONDS + 300))
    while [ $SECONDS -lt $end ]; do
        f=$(on 1 'kermanich node list --json' | python3 -Ic "import json,sys; print(next((n['fingerprint'] for n in json.load(sys.stdin) if n['name']=='$1' and n['state']=='joining'), ''))" 2>/dev/null)
        [ -n "$f" ] && on 1 "kermanich node accept $1 '$f'" && return 0
        sleep 2
    done; return 1
}
# programs I: how many containers of the test run on this machine
programs() { on "$1" "pgrep -fc ' serve\$'" || true; }
none() { for i in 1 2 3; do [ "$(programs $i)" = 0 ] || return 1; done; }

for i in 1 2 3 4 5; do
    limactl delete -f "$(vm $i)" 2>/dev/null
    limactl --tty=false clone kerm-base "$(vm $i)" --memory 2 --cpus 2 --network lima:user-v2 >/dev/null || exit 1
done
${KERM_VM_START:-limactl --tty=false start} $(for i in 1 2 3 4 5; do vm $i; done) >/dev/null || exit 1
for i in 1 2 3 4 5; do
    on $i "set -e
hostnamectl set-hostname m$i; echo '127.0.1.1 m$i' >> /etc/hosts
install -m 755 $OUT/kerm-e2e /usr/local/bin/kerm-e2e
d=/etc/systemd/network/10-netplan-eth0.network.d; mkdir -p \$d; printf '[Network]\nAddress=10.77.0.$i/24\n' > \$d/address.conf
networkctl reload; networkctl reconfigure eth0
printf '[Service]\nExecStart=/usr/local/bin/kerm-e2e registry\nRestart=always\n[Install]\nWantedBy=multi-user.target\n' > /etc/systemd/system/test-registry.service
systemctl daemon-reload; systemctl enable --now test-registry 2>/dev/null
mkdir -p /etc/kermanich /root/from; cp $OUT/kermanich* /root/from/
printf 'plainHttpRegistries: [\"127.0.0.1:5555\"]\naddress: 10.77.0.$i\n' > /etc/kermanich/node.yaml
command -v git >/dev/null || { apt-get -qq update; apt-get -qqy install git; } >/dev/null 2>&1
[ -d /srv/shop.git ] || git init -q --bare -b main /srv/shop.git
export GIT_AUTHOR_DATE=2026-12-20T00:00:00Z GIT_COMMITTER_DATE=2026-12-20T00:00:00Z GIT_AUTHOR_NAME=e2e GIT_COMMITTER_NAME=e2e GIT_AUTHOR_EMAIL=e2e@example.invalid GIT_COMMITTER_EMAIL=e2e@example.invalid
git clone -q /srv/shop.git /root/shop 2>/dev/null; cd /root/shop; git checkout -qB main
cp -r $REPO/. .; sed -i \"s|IMAGE|\$(kerm-e2e image)|\" targets/dev/*.yaml; git add -A; git commit -qm first; git push -q origin main" || exit 1
done
F="--from /root/from --source file:///srv/shop.git"
check "setup of the first member, without programs" on 1 "/root/from/kermanich setup $F --installation e2e --address 10.77.0.1 --no-programs >/root/setup.log 2>&1 || { tail -5 /root/setup.log; false; }"
check "it is closed" until_ok 60 is "m1=closed" states 1
for i in 2 3; do
    token=$(on 1 "kermanich member add m$i --no-programs --json" | python3 -Ic 'import json,sys; print(json.load(sys.stdin)["token"])')
    kit=$(on 1 'kermanich member kit /root/kit >/dev/null && base64 -w0 /root/kit && rm /root/kit')
    accept m$i & a=$!
    check "setup of member $i" on $i "umask 077; echo $kit | base64 -d > /root/kit; /root/from/kermanich setup $F --address 10.77.0.$i --kit /root/kit --member $token >/root/setup.log 2>&1; r=\$?; rm -f /root/kit; [ \$r = 0 ] || tail -5 /root/setup.log; exit \$r"
    wait $a
done
check "three members, all closed" until_ok 120 is "m1=closed m2=closed m3=closed" states 1
sleep 20
check "nothing runs there, and the shop waits" none
for i in 4 5; do
    token=$(on 1 "kermanich node add m$i --json" | python3 -Ic 'import json,sys; print(json.load(sys.stdin)["token"])')
    on $i "apt-get -qq update; apt-get -o DPkg::Lock::Timeout=300 -qqy install crun cryptsetup-bin nftables conntrack iproute2 lvm2 thin-provisioning-tools e2fsprogs wireguard-tools" >/dev/null 2>&1
    on $i "install -m 755 /root/from/kermanich-node /root/from/kermanich-hold /usr/local/bin/; install -m 644 $HERE/../../../node/dist/*.service $HERE/../../../node/dist/*.slice /etc/systemd/system/; systemctl daemon-reload"
    accept m$i & a=$!
    check "machine $i joins" on $i "timeout 300 kermanich-node join $token >/root/join.log 2>&1 || { tail -5 /root/join.log; false; }"
    wait $a
    check "machine $i starts" on $i "systemctl enable --now kermanich-node kermanich-copies 2>/dev/null"
done
check "two more machines, ready" until_ok 120 is "m1=closed m2=closed m3=closed m4=ready m5=ready" states 1
check "everything settles" until_ok 300 settled 1
shop() { on "$1" "curl -q -sS --fail --max-time 5 -o /dev/null -H 'Host: shop.test' http://10.77.0.$2/ready"; }
check "the shop answers on the new machines" until_ok 60 shop 4 5
check "and through a member, whose edge sends it on" until_ok 60 shop 5 1
check "no program runs on a member" none
for i in 4 5; do say "machine $i runs $(programs $i) programs"; done
# The order is in the store, not in the memory of one leader.
leader() { on "$1" 'kermanich member list --json' | python3 -Ic 'import json,sys; print(next(m["name"] for m in json.load(sys.stdin) if m["leads"]))'; }
l=$(leader 1); n=${l#m}; o=$((n % 3 + 1))
limactl stop -f "$(vm "$n")" >/dev/null 2>&1
check "another member leads ($l was killed)" until_ok 60 eval '[ "$(leader $o)" != "$l" ] && [ -n "$(leader $o)" ]'
check "the shop still answers" shop 4 5
${KERM_VM_START:-limactl --tty=false start} "$(vm "$n")" >/dev/null
check "all as before" until_ok 180 is "m1=closed m2=closed m3=closed m4=ready m5=ready" states $o
check "still no program on a member" none
# One of them opens, and takes part.
check "m1 opens" on $o "kermanich node open m1"
check "its own copy of the NodeService comes" until_ok 120 eval '[ "$(programs 1)" -gt 0 ]'
on $o "kermanich history NodeService/agent -n /shop | tail -5; kermanich node list; kermanich doctor" || true
say "failed steps: $FAILED"; exit $FAILED
