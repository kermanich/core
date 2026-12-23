#!/bin/bash
# Volumes on Ceph (../../spec10-ceph.md) with a real cluster: a machine is cut off, and its volume goes on elsewhere.
# It needs the five machines of ../care/run.sh; see README.md. NAME is the beginning of their names, and
# REUSE=1 takes the Ceph cluster that an earlier run has left there.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) NAME=${NAME:-kerm-ceph} FAILED=0
on() { local i=$1; shift; limactl shell --workdir / "$NAME-$i" -- sudo bash -c "$*" 2> >(grep --line-buffered -v 'level=' >&2); }
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 2; done; }
no() { ! "$@"; }
# need <what> <value> <pattern>: an empty value would make a later check pass, or hit another path. So the run ends.
need() { [[ $2 =~ ^$3$ ]] || { say "FAIL  $1 is '$2', so nothing below would say anything"; exit 1; }; }
quiet() { "$@" >/dev/null; }
is() { local want=$1; shift; [ "$("$@")" = "$want" ]; }
has() { local want=$1 got; shift; got=$("$@" 2>&1); grep -q -- "$want" <<<"$got"; }
k() { local i r; for i in 1 2 3; do r=$(on "$i" "kermanich $*" 2>/dev/null) && { printf '%s\n' "$r"; return 0; }; done; return 1; }
json() { python3 -Ic "import json,sys; d=json.load(sys.stdin); print($1)"; }
settled() { k status --json | grep -q '"settled": *true'; }
state() { k node list --json | json "next(n['state'] for n in d if n['name']=='m$1')"; }
alerts() { k alert --json | json '*sorted(a["name"] for a in d["alerts"] if not a["ended"])'; }
volume() { k get "Volume/${2:-data}" -n /shop --json | json "d['status'].get('$1')"; }
id_of() { k get "Volume/$1" -n /shop --json | json "d['id']"; }
snaps() { k get "Volume/$1" -n /shop --json | json "len(d['status'].get('snapshots') or [])"; }
newest() { k get "Volume/$1" -n /shop --json | json "d['status']['snapshots'][0]"; }
snapshot() { local n; n=$(snaps "$1") && k operate "Volume/$1" snapshot -n /shop >/dev/null && until_ok 60 is $((n + 1)) snaps "$1"; }
# Signs whatever waits for a signature.
approve() { local o n=1; for o in $(k status | grep -o 'kermanich approve op-[a-z0-9]*' | awk '{print $3}' | sort -u); do on 1 "kermanich approve $o --yes --key /root/approver" >/dev/null && n=0; done; return $n; }
# The same commit in the repository of every member. The file comes from stdin, and an empty one is deleted.
put() {
    local t i; t=$(base64 | tr -d '\n')
    COMMIT=$((${COMMIT:-0} + 1))
    for i in 1 2 3; do
        on $i "export GIT_AUTHOR_DATE='2026-12-22T00:00:0${COMMIT}Z' GIT_COMMITTER_DATE='2026-12-22T00:00:0${COMMIT}Z' GIT_AUTHOR_NAME=e2e GIT_COMMITTER_NAME=e2e GIT_AUTHOR_EMAIL=e2e@example.invalid GIT_COMMITTER_EMAIL=e2e@example.invalid
cd /root/shop && echo $t | base64 -d > targets/dev/$1 && { [ -s targets/dev/$1 ] || rm targets/dev/$1; } && git add -A && git commit --allow-empty -qm ceph-$COMMIT && git push -q origin main" || return 1
    done
    k sync >/dev/null
}
login() { printf 'kind: Secret\nname: ceph\nspec:\n  source: {import: {keys: [key]}}\n'; }
declare_all() { login; echo ---; with_program data "size: $1"; }
# with_program <volume> <more of its spec>: a volume, and a program that uses it.
with_program() {
    cat <<Y
kind: Volume
name: $1
spec: {class: ceph, $2, ceph: {cluster: main}}
---
kind: Service
name: uses-$1
spec:
  copies: 1
  ports: [{port: 80, to: http, protocol: http}]
  pod:
$(containers)
  uses: [{ref: Volume/$1, at: /data}]
Y
}
containers() {
    cat <<Y
    containers:
      main:
        image: $(on 1 "kerm-e2e image")
        args: [serve]
        ports: {http: 8080}
        resources: {cpu: 20m, memory: 32Mi}
        checks: {ready: {http: /ready, every: 1s}}
Y
}
numbered() {
    cat <<Y
kind: StatefulService
name: db
spec:
  copies: 2
  ports: [{port: 80, to: http, protocol: http}]
  pod:
$(containers)
  volumes:
    data: {class: ceph, size: 256Mi, mount: /data}
Y
}
# Every question has an answer of its own when the machine does not answer, so that silence passes for nothing.
image() { on "$1" "grep -hx ${D##*/} /sys/bus/rbd/devices/*/name 2>/dev/null; true" || echo unreachable; }
ended() { on "$1" "test -e /root/write.end && echo yes || echo no" || echo unreachable; }
mounted() { on "$1" "mountpoint -q $D && echo yes || echo no" || echo unreachable; }
client() { on "$1" "cat \$(dirname \$(grep -lx ${D##*/} /sys/bus/rbd/devices/*/name))/client_addr"; }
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
check "it is made" until_ok 300 is Ready volume state
A=$(volume node); A=${A#m}; B=$((9 - A)); ID=$(id_of data)
need "the ID of the volume" "$ID" '[0-9a-z]{26}'; D=/run/kermanich-node/volumes/vol-$ID; readonly ID D
# A volume is ready some moments before its program has it.
check "the program runs with it, on m$A" until_ok 60 runs_on "$A"
on "$A" "mountpoint -q $D" || { say "FAIL  it is not mounted, so nothing below would say anything"; exit 1; }
check "the image is encrypted" on "$A" "blkid -p /dev/rbd0 | grep -q crypto_LUKS"
check "the other machine has nothing" is "" image "$B"
# What spec10 says about the login, asked from m1.
on 1 "umask 077; ceph auth get client.kermanich -o /etc/ceph/ceph.client.kermanich.keyring 2>/dev/null"
as() { on 1 "timeout 20 $1 -n client.kermanich ${*:2} 2>&1"; }
check "the login may shut out one client" quiet as ceph osd blocklist add 10.9.9.9:0/7 60
check "it can take nobody off the blocklist" has 'EACCES\|denied' as ceph osd blocklist rm 10.9.9.9:0/7
check "it sees its own images" has '^vol-' as rbd ls kermanich/e2e
check "and none outside its namespace" has 'not permitted' as rbd ls kermanich
on "$A" "head -c 20M /dev/urandom > $D/marker; sync -f $D"; M=$(sum "$A"); need "the sum of the marker" "$M" '[0-9a-f]{64}'

say "== m$A is cut off while it writes"
C=$(client "$A"); need "the address of the client" "$C" '[0-9a-f.:/]+'
on "$A" "cat > /root/write.sh <<'W'
i=0; while i=\$((i+1)); echo \$i >> $D/log && sync $D/log; do :; done 2>/root/write.err; echo ended > /root/write.end
W
rm -f /root/write.end; nohup setsid bash /root/write.sh >/dev/null 2>&1 &"
sleep 5; check "a snapshot while it writes" snapshot data; AT=$(newest data); need "the snapshot" "$AT" '20[0-9]{2}-[0-9]{2}-[0-9]{2}T[0-9:]{8}Z'
WROTE=$(on "$A" "tail -1 $D/log"); need "what it wrote" "$WROTE" '[0-9]+'; sleep 1
check "the program goes on writing" test "$(on "$A" "tail -1 $D/log")" -gt "$WROTE"
cut_off "$A"; T0=$SECONDS
check "it is lost" until_ok 90 is lost state "$A"
sleep 15; check "and nobody is shut out before a minute has passed" is no shut_out "$C"
check "its volume goes on, on m$B" until_ok 300 runs_on "$B"
say "      after $((SECONDS - T0)) s"
check "its client is on the blocklist for years" is years shut_out "$C"
check "the content is there" is "$M" sum "$B"
check "the snapshot went along" is "$AT" newest data
LAST=$(on "$B" "tail -1 $D/log"); need "the last line of the log" "$LAST" '[0-9]+'; on "$B" "echo from-m$B >> $D/log; sync -f $D"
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

say "== a new volume from the snapshot, which was made on the other machine"
with_program again "size: 2Gi, keepAfterDelete: 1m, from: \"Volume/data@$AT\"" | put again.yaml
check "it is there" until_ok 300 is Ready volume state again
I=$(id_of again); need "the ID of the new volume" "$I" '[0-9a-z]{26}'; E=/run/kermanich-node/volumes/vol-$I
check "on the machine that has the snapshot" is "m$B" volume node again
check "its program runs" until_ok 120 on "$B" "mountpoint -q $E"
check "it has the content" is "$M" on "$B" "sha256sum $E/marker | cut -d' ' -f1"
check "from before the cut, up to the snapshot" on "$B" "! grep -q from- $E/log && [ \$(tail -1 $E/log) -le $LAST ]"
check "it is larger" on "$B" "[ \$(df -BM --output=size $E | tail -1 | tr -dc 0-9) -gt 1500 ]"
check "the first one was not touched" is "$M" sum "$B"
check "each image has a pool of its own" is 2 on "$B" "dmsetup ls | grep -c '^kermanich--vol--.*-tpool'"
# `vgs` lists a group of another system while it is in use, on purpose. What counts is that nobody else changes it.
check "LVM of the machine switches nothing on in them" on "$B" \
    "all() { dmsetup ls | grep '^kermanich--vol--' | sort; }; was=\$(all); vgchange -ay >/dev/null 2>&1; vgchange -aay >/dev/null 2>&1; [ -n \"\$was\" ] && [ \"\$was\" = \"\$(all)\" ]"
check "and deletes nothing" no on "$B" "lvremove -y kermanich-${D##*/} >/dev/null 2>&1"
check "a second snapshot, on this machine" snapshot data

say "== it can have the volume again, without a restart"
k node drain "m$B" --why e2e >/dev/null
check "the volume goes back to m$A" until_ok 300 runs_on "$A"
check "the content is there" is "$M" sum "$A"
check "m$B has given the image back" is "" image "$B"
k node undrain "m$B" >/dev/null

say "== m$A starts again without a warning"
C=$(client "$A") N=$(on "$A" cat /proc/sys/kernel/random/boot_id); need "the address of the client" "$C" '[0-9a-f.:/]+'; need "the start of m$A" "$N" '[0-9a-f-]{36}'
on "$A" "echo b > /proc/sysrq-trigger" 2>/dev/null &
# Lima keeps one connection for all commands. After a cut it hangs for minutes, so each try makes a new one.
rebooted() {
    local b; rm -f "$(limactl list "$NAME-$A" --format '{{.Dir}}')/ssh.sock"
    b=$(timeout 15 limactl shell --workdir / "$NAME-$A" -- cat /proc/sys/kernel/random/boot_id) && [ -n "$b" ] && [ "$b" != "$N" ]
}
check "it is there again" until_ok 180 rebooted
check "the volume is in use on one of them" until_ok 400 is Ready volume state
A=$(volume node); A=${A#m}; B=$((9 - A)); check "mounted on m$A" until_ok 200 runs_on "$A"
check "the content is there" is "$M" sum "$A"
check "and only there" until_ok 120 is "" image "$B"

say "== an image is deleted"
on 1 "[ -e /root/approver ] || { ssh-keygen -q -t ed25519 -N '' -f /root/approver; kermanich approver add root /root/approver.pub --software; }" >/dev/null
check "its snapshots came through all of this" is 2 snaps data
there() { as rbd ls kermanich/e2e | grep -qx "vol-$I"; }
check "(control) it is in the pool" there
put again.yaml </dev/null
sleep 20; check "without a signature it stays in use" test "$(volume state again)" = Ready
check "a signature" until_ok 120 approve
sleep 40; check "it is kept for a minute" there
check "a second signature, and it is gone" until_ok 400 eval 'approve; no there'
check "the other one is there" is "$M" sum "$A"

say "== copies with a number"
numbered | put db.yaml
own() { on "$1" "for d in /run/kermanich-node/volumes/vol-*; do [ \$d = $D ] || ! mountpoint -q \$d || echo \$d; done"; }
own_are() { [ "$(own "$1" | wc -l)" -eq "$2" ]; }
check "one on each machine" until_ok 300 eval 'own_are 4 1 && own_are 5 1'
for i in 4 5; do P=$(own $i); need "the disk of the copy on m$i" "$P" '/run/[^[:space:]]+'; on $i "echo of-m$i > $P/number; sync -f $P"; done
k node drain "m$A" --why e2e >/dev/null
check "both are on m$B with their disks" until_ok 400 eval 'own_are $B 2 && own_are $A 0'
check "each with its content" is "of-m4 of-m5" on "$B" "cat $(own "$B" | sed 's|$|/number|' | tr '\n' ' ') | sort | xargs"
k node undrain "m$A" >/dev/null
check "everything settles" until_ok 300 settled
check "mounted on m$B" until_ok 200 runs_on "$B"
C=$A; A=$B; B=$C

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
for i in 4 5; do say "      kernel of m$i:"; on $i "dmesg | grep -iE 'rbd|thin|BUG|Oops|EXT4-fs error' | tail -8"; done
for i in 4 5; do check "m$i has no failed unit of LVM" on $i "! systemctl --failed --no-legend | grep -i lvm"; done
say "failed steps: $FAILED"
exit $FAILED
