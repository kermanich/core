#!/bin/bash
# The core is lost, and its machines run on (../../docs/operate/restore.md). It comes back from a backup that is older than the
# last orders for the disks: sizes, snapshots, moves, deletions that were signed, and deletions that were taken back. Afterwards nothing may
# wait for ever, a signature from before counts no more, and every disk holds what it held, also what was written after the backup.
#   run.sh <folder with the Linux programs and kerm-e2e>
# Five machines, clones of `kerm-base`: m1 is the core and gets lost. m2 and m3 run programs, m4 too, but it does not answer from before the
# backup until after the restore. m5 is a small Ceph cluster. PARTS="begin before lost after" chooses, KEEP=1 leaves the machines.
# NAME is the beginning of their names. WORK keeps what lies outside of the machines, and what they held.
set -uo pipefail
OUT=$1 HERE=$(cd "$(dirname "$0")" && pwd) NAME=${NAME:-kerm-restore} FAILED=0 ALL="1 2 3 4 5" NS=/shop
WORK=${WORK:-${TMPDIR:-/tmp}/$NAME}; mkdir -p "$WORK"; chmod 700 "$WORK"
V=/run/kermanich-node/volumes
vm() { echo "$NAME-$1"; }
on() { local i=$1; shift; limactl shell --workdir / "$(vm "$i")" -- sudo bash -c "$*" 2> >(grep --line-buffered -v 'level=\|leaked on' >&2); }
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); return 1; fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 2; done; }
no() { ! "$@"; }
is() { local want=$1; shift; [ "$("$@")" = "$want" ]; }
has() { local want=$1 got; shift; got=$("$@" 2>&1); grep -q -- "$want" <<<"$got"; }
json() { python3 -Ic "import json,sys; d=json.load(sys.stdin); print($1)"; }
# need <what> <value> <pattern>: an empty value would make a later check pass, or hit another path. So the run ends.
need() { [[ $2 =~ ^$3$ ]] || { say "FAIL  $1 is '$2', so nothing below would say anything"; exit 1; }; }
k() { on 1 "kermanich $*"; }
settled() { k status --json | grep -q '"settled": *true'; }
state() { k node list --json | json "next((n['state'] for n in d if n['name']=='$1'), '')"; }
object() { k get "Volume/$1" -n $NS --json 2>/dev/null; }
volume() { object "$1" | json "d['status'].get('$2')"; }
there() { [ -n "$(object "$1")" ]; }
# The core has to say it. No answer is no proof.
gone() { has "there is no Volume/$1 " k get "Volume/$1" -n $NS; }
id_of() { object "$1" | json "d['id']"; }
# The status names the machine, or its ID.
at() { local n; n=$(volume "$1" node); k node list --json | json "next((n['name'][1:] for n in d if '$n' in (n['name'], n.get('id'), n.get('node'))), '')"; }
snaps() { object "$1" | json "len(d['status'].get('snapshots') or [])"; }
newest() { object "$1" | json "d['status']['snapshots'][0]"; }
snapshot() { local n; n=$(snaps "$1") && k operate "Volume/$1" snapshot -n $NS >/dev/null && until_ok 90 is $((n + 1)) snaps "$1"; }
why() { k why "Volume/$1" -n $NS 2>&1; }
# waits <object>: what waits for a signature there.
waits() { k operations --json | json "next((o['id'] for o in d if o['object']=='$1' and o['state']=='Waiting'), '')"; }
asks() { [ -n "$(waits "Volume/$1")" ]; }
# The answer to a question about a volume.
question() { why "$1" | grep -o 'kermanich answer op-[a-z0-9-]*' | head -1 | cut -d' ' -f3; }
approve() { local o; o=$(waits "$1"); [ -n "$o" ] && on 1 "kermanich approve $o --yes --key /root/approver" >/dev/null; }
# So many deletions at once ask for the program too, not only for its volume.
let_go() { approve "Service/uses-$1"; approve "Volume/$1"; }
# signs <volume> <seconds> <command...>: signs for this volume and its program until that is so.
signs() {
    local v=$1 end=$((SECONDS + $2)); shift 2
    until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; let_go "$v" >/dev/null 2>&1; sleep 2; done
}
# The numbers of the volumes stay the same, so what is noted here counts after the restore too.
note() { echo "$2" > "$WORK/$1"; }
noted() { cat "$WORK/$1"; }
folder() { echo "$V/vol-$(noted "$1.id")"; }
sum() { on "$1" "mountpoint -q $(folder "$2") && cat $(folder "$2")/before $(folder "$2")/later 2>/dev/null | sha256sum | cut -d' ' -f1"; }
mib() { on "$1" "df -BM --output=size $(folder "$2") | tail -1 | tr -dc 0-9"; }
mounted() { local m; [ -s "$WORK/$1.id" ] || note "$1.id" "$(id_of "$1")"; m=$(at "$1"); [ -n "$m" ] && on "$m" "mountpoint -q $(folder "$1")"; }
# write <volume> <file>: something that nobody else has, on the machine that uses it.
write() { local m; m=$(at "$1"); on "$m" "mountpoint -q $(folder "$1") && head -c 5M /dev/urandom > $(folder "$1")/$2 && sync -f $(folder "$1")"; }
holds() { local m; m=$(at "$1"); [ -n "$m" ] && is "$(noted "$1.sum")" sum "$m" "$1"; }
fine() { [ "$(volume "$1" state)" = Ready ] && mounted "$1"; }
remember() { note "$1.sum" "$(sum "$(at "$1")" "$1")"; need "the sum of $1" "$(noted "$1.sum")" '[0-9a-f]{64}'; }
waiting() { k status | grep -o 'kermanich \(approve\|answer\) op-[a-z0-9-]*' | sort -u; }
accept() {
    local f end=$((SECONDS + 300))
    while [ $SECONDS -lt $end ]; do
        f=$(k node list --json | json "next((n['fingerprint'] for n in d if n['name']=='$1' and n['state']=='joining'), '')" 2>/dev/null)
        [ -n "$f" ] && k "node accept $1 '$f'" && return 0
        sleep 2
    done; return 1
}
# put <name>: a commit with this file, from standard input. An empty one is deleted.
put() {
    local t; t=$(base64 | tr -d '\n')
    on 1 "cd /root/shop && echo $t | base64 -d > targets/dev/$1.yaml && { [ -s targets/dev/$1.yaml ] || rm targets/dev/$1.yaml; } && git add -A && git commit --allow-empty -qm '$1' && git push -q origin main && kermanich sync >/dev/null"
}
# with_program <volume> <its spec>: a volume and a program that uses it.
with_program() {
    cat <<Y
kind: Volume
name: $1
spec: {$2}
---
kind: Service
name: uses-$1
spec:
  copies: 1
  ports: [{port: 80, to: http, protocol: http}]
  pod:
    containers:
      main:
        image: $(noted image)
        args: [serve]
        ports: {http: 8080}
        resources: {cpu: 20m, memory: 32Mi}
        checks: {ready: {http: /ready, every: 1s}}
  uses: [{ref: Volume/$1, at: /data}]
Y
}
CEPH="class: ceph, ceph: {cluster: main}" SHORT="keepAfterDelete: 1m"
made() { local v; for v in "$@"; do fine "$v" || return 1; done; }

machine() {
    limactl delete -f "$(vm "$1")" 2>/dev/null
    limactl --tty=false clone kerm-base "$(vm "$1")" --memory 3 --cpus 2 --network lima:user-v2 >/dev/null || exit 1
    ${KERM_VM_START:-limactl --tty=false start} "$(vm "$1")" >/dev/null || exit 1
    on "$1" "set -e
hostnamectl set-hostname m$1; echo '127.0.1.1 m$1' >> /etc/hosts
systemctl disable --now apt-daily.timer apt-daily-upgrade.timer 2>/dev/null
d=/etc/systemd/network/10-netplan-eth0.network.d; mkdir -p \$d; printf '[Network]\nAddress=10.77.0.$1/24\n' > \$d/address.conf
networkctl reload; networkctl reconfigure eth0
mkdir -p /etc/kermanich /root/from" || exit 1
    # Through the shell, so that no folder has to be mounted in the machines.
    (cd "$OUT" && tar -c kermanich* kerm-e2e) | on "$1" 'tar -x --no-same-owner -C /root/from && install -m 755 /root/from/kerm-e2e /usr/local/bin/' || exit 1
    on "$1" "printf '[Service]\nExecStart=/usr/local/bin/kerm-e2e registry\nRestart=always\n[Install]\nWantedBy=multi-user.target\n' > /etc/systemd/system/test-registry.service
systemctl daemon-reload; systemctl enable --now test-registry 2>/dev/null
printf 'plainHttpRegistries: [\"127.0.0.1:5555\"]\naddress: 10.77.0.$1\n' > /etc/kermanich/node.yaml
command -v git >/dev/null || { apt-get -qq update; apt-get -qqy install git; } >/dev/null 2>&1; command -v git >/dev/null" || exit 1
}
# Its disk is a file, which is as good as a disk for what is looked at here.
disk() {
    on "$1" "truncate -s 8G /var/lib/disk.img; vgcreate -q disks \$(losetup --find --show --direct-io=on /var/lib/disk.img) >/dev/null && echo 'volumeGroup: disks' >> /etc/kermanich/node.yaml"
}
joins() {
    local i=$1 token a; token=$(k node add "m$i" --json | json 'd["token"]')
    accept "m$i" & a=$!
    on "$i" "timeout 300 kermanich-node join $token >/root/join.log 2>&1 || { tail -5 /root/join.log; false; }" || return 1
    wait $a; on "$i" "systemctl enable --now kermanich-node kermanich-copies 2>/dev/null"
}
packages() {
    on "$1" "export DEBIAN_FRONTEND=noninteractive; apt-get -qq update; apt-get -o DPkg::Lock::Timeout=300 -qqy install --no-install-recommends crun cryptsetup-bin nftables conntrack iproute2 lvm2 thin-provisioning-tools e2fsprogs wireguard-tools ceph-common" >/dev/null 2>&1
    (cd "$HERE/../../../node/dist" && tar -c ./*.service ./*.slice) | on "$1" "tar -x --no-same-owner -C /etc/systemd/system && install -m 755 /root/from/kermanich-node /root/from/kermanich-hold /usr/local/bin/; systemctl daemon-reload; modprobe rbd"
}

part_begin() {
    local i
    rm -f "$WORK"/*
    for i in $ALL; do machine $i & done; wait
    for i in $ALL; do on $i true || { say "FAIL  m$i is not there"; exit 1; }; done
    for i in 2 3 4; do { packages $i; disk $i; } & done
    on 5 "cat > /root/cluster.sh" < "$HERE/../ceph/cluster.sh"
    on 5 "bash /root/cluster.sh packages" >/dev/null 2>&1 & wait
    for i in 2 3 4; do check "m$i has a volume group, and rbd" on $i "vgs disks >/dev/null && rbd --version >/dev/null"; done
    check "a Ceph cluster on m5 alone" on 5 "export COPIES=1; bash /root/cluster.sh mon 10.77.0.5 && bash /root/cluster.sh osd && bash /root/cluster.sh pool kermanich e2e"
    note image "$(on 1 "kerm-e2e image")"
    on 1 "set -e; git init -q --bare -b main /srv/shop.git; git clone -q /srv/shop.git /root/shop 2>/dev/null; cd /root/shop; git checkout -qB main
git config user.email e2e@example.invalid; git config user.name e2e; mkdir -p targets/dev
printf 'target: 01k9x3m7q2v8r4t6w0y1z5abce\ninstallation: e2e\nnamespace: $NS\n' > targets/dev/target.yaml; git add -A; git commit -qm first; git push -q origin main"
    check "setup of the core" on 1 "/root/from/kermanich setup --from /root/from --source file:///srv/shop.git --installation e2e --address 10.77.0.1 --no-programs >/root/setup.log 2>&1 || { tail -5 /root/setup.log; false; }" || exit 1
    on 1 "ssh-keygen -q -t ed25519 -N '' -f /root/approver && kermanich approver add root /root/approver.pub --software" >/dev/null
    check "a backup is set up" on 1 "mkdir -p /srv/backups; kermanich backup setup --to /srv/backups --same-disk --key-file /root/recovery >/dev/null"
    # m4 alone at first, so that its volume is on it.
    check "m4 joins" joins 4 && check "m4 is ready" until_ok 180 is ready state m4
}

part_before() {
    local v m a
    say "== volumes"
    with_program asked "size: 256Mi, $SHORT" | put asked
    check "a volume on m4" until_ok 300 made asked
    need "the number of asked" "$(noted asked.id)" '[0-9a-z]{26}'
    k "node close m4 --why e2e" >/dev/null
    for m in 2 3; do check "m$m joins" joins $m; done
    check "both are ready" until_ok 180 eval 'is ready state m2 && is ready state m3'
    printf 'kind: Secret\nname: ceph\nspec:\n  source: {import: {keys: [key]}}\n' | put ceph; until_ok 180 k get Secret/ceph -n $NS
    on 5 "ceph auth print-key client.kermanich" | on 1 "kermanich secret set Secret/ceph -n $NS --key key" >/dev/null
    check "the Ceph cluster is known" until_ok 90 k storage ceph set main --monitors 10.77.0.5 --fsid "$(on 5 "ceph fsid")" --pool kermanich --rados-namespace e2e --secret Secret/ceph -n $NS
    # On the disk of the machine, and then on Ceph.
    for v in grow shot back kept gone late; do with_program $v "size: 256Mi, $SHORT" | put $v; done
    for v in moved wide loose image; do with_program $v "size: 256Mi, $SHORT, $CEPH" | put $v; done
    for v in grow shot back kept gone late moved wide loose image; do
        check "$v is there" until_ok 300 made $v || why $v
        need "the number of $v" "$(noted $v.id)" '[0-9a-z]{26}'
    done
    for v in asked grow shot back kept gone late moved wide loose image; do check "$v: written" write $v before; done
    remember kept
    check "shot has a snapshot" snapshot shot; note shot.at "$(newest shot)"

    say "== what is on its way when the backup is made"
    remember asked; note asked.at "$(at asked)"
    for v in asked back kept gone loose; do put $v </dev/null; done
    for v in asked back kept gone; do check "$v is in the trash" signs $v 180 is Trashed volume $v state; done
    check "loose has left its machine" signs loose 180 is Moving volume loose state
    # Its deletion is asked for, and nobody has signed.
    put late </dev/null; check "late: it asks for a signature" until_ok 180 asks late
    check "asked: it asks again before the disk goes" until_ok 240 asks asked
    on 4 "systemctl stop kermanich-node"; check "m4 does not answer any more" until_ok 240 is lost state m4
    check "asked: a signature for the end of its disk, which m4 does not hear" approve Volume/asked
    check "the disk is still there" on 4 "lvs --noheadings -o lv_name disks | grep -q trash-$(noted asked.id)-"
    sleep 5; check "the backup" on 1 "kermanich backup now >/dev/null && ls /srv/backups | grep -q ."
    note backup "$(on 1 "kermanich backup list" | tee "$WORK/backups" | grep -oE '[0-9]{4}[^ ]*' | tail -1)"; cat "$WORK/backups"
    # What comes after it is not in it: nothing more is written there.
    on 1 "rm -rf /srv/kept; cp -a /srv/backups /srv/kept"

    say "== later orders, which the backup does not know"
    for a in 512 768 1024; do with_program grow "size: ${a}Mi, $SHORT" | put grow; check "grow: $a MiB" until_ok 240 eval "[ \$(mib \$(at grow) grow) -gt $((a * 8 / 10)) ]"; done
    for a in 1 2; do sleep 1; check "shot: one more snapshot" snapshot shot; done
    with_program copy "size: 256Mi, $SHORT, from: \"Volume/shot@$(noted shot.at)\"" | put copy
    check "copy: a new volume from the snapshot" until_ok 300 made copy; need "the number of copy" "$(noted copy.id)" '[0-9a-z]{26}'
    # Taken back, once by the files and once by the command alone.
    with_program back "size: 256Mi, $SHORT" | put back; check "back is in use again" until_ok 300 made back
    check "kept: taken back by the command" k undelete Volume/kept -n $NS
    check "kept is a disk again" until_ok 240 is Ready volume kept state
    with_program loose "size: 256Mi, $SHORT, $CEPH" | put loose; check "loose is in use again" until_ok 300 made loose
    check "gone is gone" signs gone 300 gone gone
    check "late is gone" signs late 420 gone late
    put image </dev/null; check "image is gone" signs image 420 gone image
    with_program wide "size: 1Gi, $SHORT, $CEPH" | put wide; until_ok 180 has 'starts again' volume wide note
    a=$(at moved); note moved.from "$a"; k "node drain m$a --why e2e" >/dev/null
    check "moved has left m$a" until_ok 300 eval "[ \$(at moved) = $((5 - a)) ] && fine moved"
    check "wide is in use, and larger" until_ok 300 eval 'fine wide && [ $(mib $(at wide) wide) -gt 700 ]'
    k "node undrain m$a" >/dev/null
    check "all are in use" until_ok 300 made grow shot copy back loose moved wide
    for v in grow shot copy back loose moved wide; do check "$v: written after the backup" write $v later; remember $v; done
    for i in 2 3; do on $i "sync"; done
}

# Those that would count as dead now. Without a list the command changes nothing.
silent() { k "backup release --why gone" 2>&1 | sed -n 's/.*--dead \([^ ]*\).*/\1/p' | head -1; }
programs_run() { local i; for i in 2 3; do [ "$(on $i "pgrep -fc ' serve\$'")" = "$(cat "$WORK/programs.$i")" ] || return 1; done; }
# The restored core has another key. A machine that ran on listens to it on the word of its administrator.
# new_core <machine> <node of the token> [--old-core-is-gone]
new_core() {
    local t; t=$(k node replace-key "m$2" --json | json "d['token']")
    [ -n "$t" ] && on "$1" "timeout 60 kermanich-node new-core $t ${3:-}"
}
part_lost() {
    say "== the core is lost with its machine"
    # What lies outside of it in real life: the backups, the files in Git, the key on paper and the key of the approver.
    on 1 "rm -rf /srv/backups; mv /srv/kept /srv/backups; tar -C / -cf - srv/backups srv/shop.git root/recovery root/approver root/approver.pub root/shop" > "$WORK/outside.tar"
    check "the backup is outside" test -s "$WORK/outside.tar" || exit 1
    for i in 2 3; do on $i "pgrep -fc ' serve\$'" > "$WORK/programs.$i"; done
    machine 1; on 1 "tar -C / -xf -" < "$WORK/outside.tar"
    check "the programs ran on" programs_run
    check "setup --restore" on 1 "/root/from/kermanich setup --from /root/from --installation e2e --address 10.77.0.1 --no-programs --restore /srv/backups < /root/recovery >/root/setup.log 2>&1 || { tail -5 /root/setup.log; false; }" || exit 1
    check "it holds back" until_ok 180 has 'backup release' k status
    on 4 "systemctl start kermanich-node"
    until_ok 240 on 4 "systemctl is-active -q kermanich-node"; sleep 20
    check "nobody listens to the restored core by itself" is m1,m2,m3,m4 silent
    check "the token of another machine changes nothing" has "this token is for .m2." new_core 3 2 --old-core-is-gone
    check "new-keys is not the way, and says what is" has "kermanich-node new-core" on 2 "timeout 60 kermanich-node new-keys $(k node replace-key m2 --json | json "d['token']")"
    check "without a word about the old core it only looks" has "does not answer at 10.77.0.1:14610" new_core 2 2
    check "it changed nothing" on 2 "test ! -e /var/lib/kermanich-node/new-keys"
    check "still nobody listens" is m1,m2,m3,m4 silent
    for i in 2 3 4; do check "m$i takes the restored core" new_core $i $i --old-core-is-gone; done
    check "only the lost core counts as dead" until_ok 240 is m1 silent
    check "the programs still run" programs_run
    check "a machine that has its core keeps it" has "knows that core already" new_core 2 2 --old-core-is-gone
    k node list
    say "      it was looked at, and nothing has changed:"; sleep 30
    check "asked is still in the trash of m4" on 4 "lvs --noheadings -o lv_name disks | grep -q trash-$(noted asked.id)-"
    for v in grow shot back loose moved wide; do local m; for m in 2 3; do ! on $m "mountpoint -q $(folder $v)" || check "$v holds what it held, on m$m" is "$(noted $v.sum)" sum $m $v; done; done
    check "released" on 1 "kermanich backup release --why 'its machine is gone' --dead m1"
}

# "<machine> <copy>" for copies that the core does not know, at most five of each machine.
strays() { k status --json | json "'\\n'.join(n.split()[0]+' '+i for n in d['notes'] if 'that the core does not know' in n for i in n.split('disks: ')[1].split('. ')[0].split(', ') if i != '…')"; }
part_after() {
    local v m c round
    say "== afterwards"
    say "      what runs where, and what the core knows:"
    for m in 2 3; do on $m "kermanich-node copies"; done
    check "status names the programs from after the backup" until_ok 180 no is "" strays
    strays | sort > "$WORK/strays"; sleep 150
    check "nobody has stopped them" is "$(cat "$WORK/strays")" eval 'strays | sort'
    # A local disk is in use there, and an image has gone there. Both say what a person can do.
    for v in back loose; do check "$v: the new program names the one that has the disk" has "kermanich-node stop-copy" k why "Service/uses-$v" -n $NS; done
    for v in wide moved; do check "$v: it asks before it takes the image" eval '[ -n "$(question $v)" ]'; done
    # Somebody has looked, and needs none of them.
    for round in 1 2 3 4 5 6; do
        strays > "$WORK/strays"; grep -q . "$WORK/strays" || break
        while read -r m c; do on "${m#m}" "kermanich-node stop-copy $c" < /dev/null || check "$m stops $c, round $round" false; done < "$WORK/strays"
        sleep 20
    done
    check "none is left" until_ok 240 is "" strays
    for v in wide moved; do check "$v: a person says who gets the image" k "answer $(question $v) take-it"; done
    for v in grow shot back wide; do
        check "$v is in use" until_ok 420 made $v || why $v
        check "$v holds what it held" holds $v
    done
    check "grow has its last size" eval '[ $(mib $(at grow) grow) -gt 800 ]'
    with_program grow "size: 1500Mi, $SHORT" | put grow
    check "grow: a new size comes" until_ok 180 eval '[ $(mib $(at grow) grow) -gt 1200 ]' || why grow
    check "shot: its snapshots are known" until_ok 180 is 3 snaps shot
    check "shot: another one comes" snapshot shot || why shot
    check "loose is in use" until_ok 420 made loose || why loose
    check "loose holds what it held" holds loose
    # The core does not know the first one. It makes another, and leaves the disk of the first one alone.
    check "copy is made again from the snapshot" until_ok 420 eval 'local q; q=$(id_of copy) && [ -n "$q" ] && [ "$q" != "$(noted copy.id)" ] && [ "$(volume copy state)" = Ready ]' || why copy
    check "the disk of the first copy is still there" eval 'for i in 2 3; do on $i "lvs --noheadings -o lv_name disks" ; done | grep -q "vol-$(noted copy.id)"'

    check "moved is in use" until_ok 420 made moved || why moved
    check "moved holds what it held" holds moved
    check "on one machine alone" is 1 eval "for i in 2 3; do on \$i \"mountpoint -q $(folder moved) && echo yes\"; done | grep -c yes"

    say "== deletions"
    check "asked: the signature from before does not count" until_ok 300 asks asked || why asked
    check "asked: its disk is there" on 4 "lvs --noheadings -o lv_name disks | grep -q trash-$(noted asked.id)-"
    check "asked is gone after a new one" signs asked 240 gone asked || why asked
    check "asked: its disk too" on 4 "! lvs --noheadings -o lv_name disks | grep -q $(noted asked.id)"
    check "gone goes without another signature" until_ok 300 gone gone || why gone
    check "kept: the later order counts, and it says so" until_ok 240 has 'kermanich undelete' why kept || why kept
    check "kept: nothing was deleted" eval 'for i in 2 3; do on $i "lvs --noheadings -o lv_name disks"; done | grep -q "vol-$(noted kept.id)"'
    check "kept: undelete" k undelete Volume/kept -n $NS
    check "kept is a disk again" until_ok 180 is Ready volume kept state || why kept
    for v in late image; do
        until_ok 180 eval "gone $v || asks $v || [ -n \"\$(question $v)\" ]"; why $v | head -8
        check "$v goes in the end" signs $v 420 gone $v || why $v
    done

    say "== what is left"
    # As the command has said: without a file of its own, kept would be deleted with the next change.
    with_program kept "size: 256Mi, $SHORT" | put kept
    check "kept is in use" until_ok 300 made kept || why kept
    check "kept holds what it held" holds kept
    k "node open m4" >/dev/null
    check "everything settles" until_ok 420 settled
    check "nothing waits for a person" is "" waiting
    for v in grow shot back loose moved wide; do check "$v holds what it held" holds $v; done
    k status
}

for p in ${PARTS:-begin before lost after}; do "part_$p"; done
say "failed steps: $FAILED"
[ -n "${KEEP:-}" ] || { for i in $ALL; do limactl delete -f "$(vm $i)" >/dev/null 2>&1; done; rm -rf "$WORK"; }
exit $((FAILED > 0))
