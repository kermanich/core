#!/bin/bash
# Volumes on Ceph (../../spec10-ceph.md) with a real cluster: a machine is cut off, and its volume goes on elsewhere.
# It needs the five machines of ../care/run.sh; see README.md. NAME is the beginning of their names, and
# REUSE=1 takes the Ceph cluster that an earlier run has left there.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) NAME=${NAME:-kerm-ceph} FAILED=0
on() { local i=$1; shift; limactl shell --workdir / "$NAME-$i" -- sudo bash -c "$*" 2> >(grep -v 'level=' >&2); }
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 2; done; }
no() { ! "$@"; }
quiet() { "$@" >/dev/null; }
is() { local want=$1; shift; [ "$("$@")" = "$want" ]; }
has() { local want=$1 got; shift; got=$("$@" 2>&1); grep -q -- "$want" <<<"$got"; }
k() { local i r; for i in 1 2 3; do r=$(on "$i" "kermanich $*" 2>/dev/null) && { printf '%s\n' "$r"; return 0; }; done; return 1; }
json() { python3 -Ic "import json,sys; d=json.load(sys.stdin); print($1)"; }
settled() { k status --json | grep -q '"settled": *true'; }
state() { k node list --json | json "next(n['state'] for n in d if n['name']=='m$1')"; }
alerts() { k alert --json | json '*sorted(a["name"] for a in d["alerts"] if not a["ended"])'; }
volume() { k get Volume/data -n /shop --json | json "d['status'].get('$1')"; }
# The same commit in the repository of every member. The file comes from stdin.
put() {
    local t i; t=$(base64 | tr -d '\n')
    COMMIT=$((${COMMIT:-0} + 1))
    for i in 1 2 3; do
        on $i "export GIT_AUTHOR_DATE='2026-12-22T00:00:0${COMMIT}Z' GIT_COMMITTER_DATE='2026-12-22T00:00:0${COMMIT}Z' GIT_AUTHOR_NAME=e2e GIT_COMMITTER_NAME=e2e GIT_AUTHOR_EMAIL=e2e@example.invalid GIT_COMMITTER_EMAIL=e2e@example.invalid
cd /root/shop && echo $t | base64 -d > targets/dev/$1 && git add -A && git commit --allow-empty -qm ceph-$COMMIT && git push -q origin main" || return 1
    done
    k sync >/dev/null
}
login() { printf 'kind: Secret\nname: ceph\nspec:\n  source: {import: {keys: [key]}}\n'; }
declare_all() {
    login; cat <<Y
---
kind: Volume
name: data
spec: {class: ceph, size: $1, ceph: {cluster: main}}
---
kind: Service
name: writer
spec:
  copies: 1
  ports: [{port: 80, to: http, protocol: http}]
  pod:
    containers:
      main:
        image: $(on 1 "kerm-e2e image")
        args: [serve]
        ports: {http: 8080}
        resources: {cpu: 20m, memory: 32Mi}
        checks: {ready: {http: /ready, every: 1s}}
  uses: [{ref: Volume/data, at: /data}]
Y
}
# Every question has an answer of its own when the machine does not answer, so that silence passes for nothing.
image() { on "$1" "cat /sys/bus/rbd/devices/*/name 2>/dev/null; true" || echo unreachable; }
ended() { on "$1" "test -e /root/write.end && echo yes || echo no" || echo unreachable; }
mounted() { on "$1" "mountpoint -q $D && echo yes || echo no" || echo unreachable; }
client() { on "$1" "cat /sys/bus/rbd/devices/*/client_addr"; }
mount_of() { on "$1" "ls -d /run/kermanich-node/volumes/vol-* | head -1"; }
runs_on() { [ "$(volume node)" = "m$1" ] && [ "$(volume state)" = Ready ] && on "$1" "mountpoint -q $D"; }
sum() { on "$1" "sha256sum $D/marker | cut -d' ' -f1"; }
mib() { on "$1" "df -BM --output=size $D | tail -1 | tr -dc 0-9"; }
cut_off() {
    on "$1" "nft -f - <<'N'
table inet e2e_cut {
    chain i { type filter hook input priority -400; ip saddr 10.77.0.0/24 drop; }
    chain o { type filter hook output priority -400; ip daddr 10.77.0.0/24 drop; }
}
N"
}
back_on() { on "$1" "nft delete table inet e2e_cut"; }
# How this client stands on the blocklist: no, short or years.
shut_out() {
    on 1 "ceph osd blocklist ls -f json" | python3 -Ic "
import json,sys,datetime
all=json.JSONDecoder().raw_decode(sys.stdin.read().lstrip())[0]
until=[e['until'] for e in all if e['addr']=='$1']
print('no' if not until else 'years' if int(until[0][:4]) >= datetime.date.today().year + 4 else 'short')"
}

begin() {
say "== a Ceph cluster on m1, m2 and m3"
for i in 1 2 3; do on $i "bash $HERE/cluster.sh packages" >/dev/null 2>&1 & done
for i in 4 5; do on $i "bash $HERE/cluster.sh packages client" >/dev/null 2>&1 & done; wait
for i in 4 5; do check "m$i has the programs and the kernel module" on $i "rbd --version >/dev/null && modprobe rbd"; done
check "a monitor" on 1 "bash $HERE/cluster.sh mon 10.77.0.1"
T=$(on 1 "tar -C /etc/ceph -c ceph.conf ceph.client.admin.keyring | base64 -w0")
for i in 2 3; do on $i "echo $T | base64 -d | tar -C /etc/ceph -x"; done
for i in 1 2 3; do check "an OSD on m$i" on $i "bash $HERE/cluster.sh osd"; done
check "three OSDs are up" until_ok 120 has '3 up' on 1 "ceph osd stat"
check "a pool with a namespace, and a login for it" on 1 "bash $HERE/cluster.sh pool kermanich e2e"
for i in 4 5; do on $i "systemctl restart kermanich-node"; done
login | put ceph.yaml; until_ok 60 k get Secret/ceph -n /shop
# The key goes from one program into the other, and is printed nowhere.
check "the login is given" on 1 "ceph auth print-key client.kermanich | kermanich secret set Secret/ceph -n /shop --key key >/dev/null"
FSID=$(on 1 "ceph fsid")
check "the cluster is known" until_ok 90 k storage ceph set main --monitors 10.77.0.1 --fsid "$FSID" --pool kermanich \
    --rados-namespace e2e --secret Secret/ceph -n /shop
k storage ceph list
}
[ -n "${REUSE:-}" ] || begin

say "== a volume"
declare_all 1Gi | put ceph.yaml
check "the program runs with it" until_ok 300 is Ready volume state
A=$(volume node); A=${A#m}; B=$((9 - A)); D=$(mount_of "$A")
check "mounted on m$A" until_ok 60 runs_on "$A"
check "the image is encrypted" on "$A" "blkid -p /dev/rbd0 | grep -q crypto_LUKS"
check "the other machine has nothing" is "" image "$B"
# What spec10 says about the login, asked from m1.
on 1 "umask 077; ceph auth get client.kermanich -o /etc/ceph/ceph.client.kermanich.keyring 2>/dev/null"
as() { on 1 "timeout 20 $1 -n client.kermanich ${*:2} 2>&1"; }
check "the login may shut out one client" quiet as ceph osd blocklist add 10.9.9.9:0/7 60
check "it can take nobody off the blocklist" has 'EACCES\|denied' as ceph osd blocklist rm 10.9.9.9:0/7
check "it sees its own images" has '^vol-' as rbd ls kermanich/e2e
check "and none outside its namespace" has 'not permitted' as rbd ls kermanich
on "$A" "head -c 20M /dev/urandom > $D/marker; sync -f $D"; M=$(sum "$A")

say "== m$A is cut off while it writes"
C=$(client "$A")
on "$A" "cat > /root/write.sh <<'W'
i=0; while i=\$((i+1)); echo \$i >> $D/log && sync $D/log; do :; done 2>/root/write.err; echo ended > /root/write.end
W
rm -f /root/write.end; nohup setsid bash /root/write.sh >/dev/null 2>&1 &"
sleep 5; cut_off "$A"; T0=$SECONDS
check "it is lost" until_ok 90 is lost state "$A"
sleep 15; check "and nobody is shut out before a minute has passed" is no shut_out "$C"
check "its volume goes on, on m$B" until_ok 300 runs_on "$B"
say "      after $((SECONDS - T0)) s"
check "its client is on the blocklist for years" is years shut_out "$C"
check "the content is there" is "$M" sum "$B"
LAST=$(on "$B" "tail -1 $D/log"); on "$B" "echo from-m$B >> $D/log; sync -f $D"
check "the program that was cut off still waits with its write" is no ended "$A"

say "== m$A is back"
back_on "$A"
check "its write fails" until_ok 180 is yes ended "$A"
check "it lets go of the image" until_ok 300 is "" image "$A"
check "it is a machine like the others" until_ok 120 is ready state "$A"
check "the old copy has stopped" is no mounted "$A"
check "its client is still shut out for years" is years shut_out "$C"
sleep 60
check "nothing of the old program has arrived" is "$LAST from-m$B" on "$B" "tail -2 $D/log | tr '\n' ' ' | sed 's/ \$//'"
check "the content is there" is "$M" sum "$B"
check "alerts can be read" quiet alerts
check "none is about hardware" no has 'hardware:' alerts
check "everything settles" until_ok 300 settled

say "== it can have the volume again, without a restart"
k node drain "m$B" --why e2e >/dev/null
check "the volume goes back to m$A" until_ok 300 runs_on "$A"
check "the content is there" is "$M" sum "$A"
check "m$B has given the image back" is "" image "$B"
k node undrain "m$B" >/dev/null

say "== m$A starts again without a warning"
C=$(client "$A") N=$(on "$A" cat /proc/sys/kernel/random/boot_id)
on "$A" "echo b > /proc/sysrq-trigger" 2>/dev/null &
rebooted() { local b; b=$(on "$A" cat /proc/sys/kernel/random/boot_id) && [ -n "$b" ] && [ "$b" != "$N" ]; }
check "it is there again" until_ok 180 rebooted
check "the volume is in use on one of them" until_ok 400 is Ready volume state
A=$(volume node); A=${A#m}; B=$((9 - A)); check "mounted on m$A" until_ok 200 runs_on "$A"
check "the content is there" is "$M" sum "$A"
check "and only there" until_ok 120 is "" image "$B"

say "== a larger size"
declare_all 2Gi | put ceph.yaml
check "it waits for the next start of the program, and says so" until_ok 120 has 'starts again' volume note
k node drain "m$A" --why e2e >/dev/null
check "on m$B it is larger" until_ok 300 runs_on "$B"
check "$(mib "$B") MiB" test "$(mib "$B")" -gt 1500
check "the content is there" is "$M" sum "$B"
k node undrain "m$A" >/dev/null
check "everything settles" until_ok 300 settled
check "a cluster in use cannot be forgotten" has 'volumes are in this pool' on 1 "kermanich storage ceph forget main"
for i in 4 5; do say "      kernel of m$i:"; on $i "dmesg | grep -iE 'rbd|BUG|Oops' | tail -8"; done
say "failed steps: $FAILED"
exit $FAILED
