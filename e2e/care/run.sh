#!/bin/bash
# The machines looked after (node/spec9-care.md), with three members and two machines that only run programs. On the Mac:
#   run.sh <folder with the Linux programs and kerm-e2e>
# PARTS="hardware updates power" chooses, KEEP=1 leaves the VMs, REUSE=1 takes those that are there.
# VMs are clones of `kerm-base`, with 2 GiB each, or `MEMORY`. `NAME` is the beginning of their names.
set -uo pipefail
OUT=$1 HERE=$(cd "$(dirname "$0")" && pwd) NAME=${NAME:-kerm-care} FAILED=0
REPO=$HERE/../build4/repo ALL="1 2 3 4 5"
vm() { echo "$NAME-$1"; }
on() { local i=$1; shift; limactl shell --workdir / "$(vm "$i")" -- sudo bash -c "$*" 2> >(grep --line-buffered -v 'level=' >&2); }
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 2; done; }
no() { ! "$@"; }
# Asks any member that answers.
k() { local i r; for i in ${ASK:-1 2 3}; do r=$(on "$i" "kermanich $*" 2>/dev/null) && { printf '%s\n' "$r"; return 0; }; done; return 1; }
json() { python3 -Ic "import json,sys; d=json.load(sys.stdin); print($1)"; }
settled() { k status --json | grep -q '"settled": *true'; }
states() { k node list --json | json '*sorted(n["name"]+"="+n["state"] for n in d)' | tr -d "[]',"; }
state() { k node list --json | json "next(n['state'] for n in d if n['name']=='$1')"; }
why() { k node list --json | json "next(n['why'] for n in d if n['name']=='$1')"; }
is() { local want=$1; shift; [ "$("$@")" = "$want" ]; }
has() { local want=$1 got; shift; got=$("$@" 2>&1); grep -q -- "$want" <<<"$got"; }
leader() { k member list --json | json 'next(m["name"] for m in d if m["leads"])'; }
boot() { on "$1" cat /proc/sys/kernel/random/boot_id; }
rebooted() { local b; b=$(boot "$1") && [ -n "$b" ] && [ "$b" != "$2" ]; }
alerts() { k alert --json | json '*sorted(a["name"] for a in d["alerts"] if not a["ended"])'; }
accept() {
    local f end=$((SECONDS + 300))
    while [ $SECONDS -lt $end ]; do
        f=$(on 1 'kermanich node list --json' | python3 -Ic "import json,sys; print(next((n['fingerprint'] for n in json.load(sys.stdin) if n['name']=='$1' and n['state']=='joining'), ''))" 2>/dev/null)
        [ -n "$f" ] && on 1 "kermanich node accept $1 '$f'" && return 0
        sleep 2
    done; return 1
}
# Two numbered copies with a disk of their own, which no drain moves.
DISKS='---
kind: StatefulService
name: disks
spec:
  copies: 2
  ports: [{port: 80, to: http, protocol: http}]
  pod:
    containers:
      main:
        image: IMAGE
        args: [serve]
        env: {COPY: {self: name}, NODE: {self: node}}
        ports: {http: 8080}
        resources: {cpu: 20m, memory: 32Mi}
        checks: {ready: {http: /ready, every: 1s}}
  volumes:
    data: {size: 100Mi, mount: /data}'
# The same commit in the repository of every member, because each one reads its own. Standard input is the `Upkeep`.
upkeep() {
    local t i; t=$( (cat; echo "$DISKS") | base64 | tr -d '\n')
    COMMIT=$((${COMMIT:-0} + 1))
    for i in 1 2 3; do
        on $i "export GIT_AUTHOR_DATE='2026-12-21T00:00:0${COMMIT}Z' GIT_COMMITTER_DATE='2026-12-21T00:00:0${COMMIT}Z' GIT_AUTHOR_NAME=e2e GIT_COMMITTER_NAME=e2e GIT_AUTHOR_EMAIL=e2e@example.invalid GIT_COMMITTER_EMAIL=e2e@example.invalid
cd /root/shop && echo $t | base64 -d | sed \"s|IMAGE|\$(kerm-e2e image)|\" > targets/dev/upkeep.yaml && git add -A && git commit --allow-empty -qm care-$COMMIT && git push -q origin main" || return 1
    done
    k sync >/dev/null; until_ok 300 settled
}
shop() { on "$1" "curl -q -sS --fail --max-time 5 -o /dev/null -H 'Host: shop.test' http://10.77.0.$2/ready"; }
programs() { on "$1" "pgrep -fc ' serve\$'" || true; }

begin() {
    local i token kit a F
    for i in $ALL; do
        limactl delete -f "$(vm $i)" 2>/dev/null
        limactl --tty=false clone kerm-base "$(vm $i)" --memory ${MEMORY:-2} --cpus 2 --network lima:user-v2 >/dev/null || exit 1
    done
    ${KERM_VM_START:-limactl --tty=false start} $(for i in $ALL; do vm $i; done) >/dev/null || exit 1
    for i in $ALL; do
        on $i "set -e
hostnamectl set-hostname m$i; echo '127.0.1.1 m$i' >> /etc/hosts
systemctl disable --now apt-daily.timer apt-daily-upgrade.timer 2>/dev/null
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
    check "setup of the first member" on 1 "/root/from/kermanich setup $F --installation e2e --address 10.77.0.1 --no-programs >/root/setup.log 2>&1 || { tail -5 /root/setup.log; false; }"
    for i in 2 3; do
        token=$(on 1 "kermanich member add m$i --no-programs --json" | json 'd["token"]')
        kit=$(on 1 'kermanich member kit /root/kit >/dev/null && base64 -w0 /root/kit && rm /root/kit')
        accept m$i & a=$!
        check "setup of member $i" on $i "umask 077; echo $kit | base64 -d > /root/kit; /root/from/kermanich setup $F --address 10.77.0.$i --kit /root/kit --member $token >/root/setup.log 2>&1; r=\$?; rm -f /root/kit; [ \$r = 0 ] || tail -5 /root/setup.log; exit \$r"
        wait $a
    done
    for i in 4 5; do
        token=$(on 1 "kermanich node add m$i --json" | json 'd["token"]')
        on $i "apt-get -qq update; apt-get -o DPkg::Lock::Timeout=300 -qqy install --no-install-recommends crun cryptsetup-bin nftables conntrack iproute2 lvm2 thin-provisioning-tools e2fsprogs wireguard-tools smartmontools" >/dev/null 2>&1
        on $i "install -m 755 /root/from/kermanich-node /root/from/kermanich-hold /usr/local/bin/; install -m 644 $HERE/../../../node/dist/*.service $HERE/../../../node/dist/*.slice /etc/systemd/system/; systemctl daemon-reload"
        accept m$i & a=$!
        check "machine $i joins" on $i "timeout 300 kermanich-node join $token >/root/join.log 2>&1 || { tail -5 /root/join.log; false; }"
        wait $a
        on $i "systemctl enable --now kermanich-node kermanich-copies 2>/dev/null"
    done
    check "five machines" until_ok 180 is "m1=closed m2=closed m3=closed m4=ready m5=ready" states
    check "everything settles" until_ok 300 settled
    check "the shop answers" until_ok 60 shop 4 5
}

for f in hardware updates power; do [ -e "$HERE/$f.sh" ] && . "$HERE/$f.sh"; done
[ -n "${REUSE:-}" ] || begin
for p in ${PARTS:-hardware updates power}; do say "== $p"; "part_$p"; done
say "failed steps: $FAILED"
[ -n "${KEEP:-}" ] || for i in $ALL; do limactl delete -f "$(vm $i)" >/dev/null 2>&1; done
exit $FAILED
