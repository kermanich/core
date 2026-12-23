# shellcheck shell=bash
# Sourced by inside.sh: snapshots, and new volumes from them.
snaps() { field "Volume/$1" status.snapshots; }
count() { snaps "$1" | python3 -c 'import json,sys; print(len(json.load(sys.stdin) or []))'; }
has() { [ "$(count "$1")" = "$2" ]; }
newest() { snaps "$1" | python3 -c 'import json,sys; print(json.load(sys.stdin)[0])'; }
snapshot() { local n; n=$(count "$1"); k operate "Volume/$1" snapshot -n /t >/dev/null; until_ok 60 has "$1" $((n + 1)); }
used() { lvs --noheadings -o data_percent disks/pool | awk 'NF{print int($1)}'; }
restored() {
    volume "$1" "$2" "  from: Volume/$3@$4" > "$WORK/targets/t/$1.yaml"
    { echo ---; service "$1" "$(image)" "" "$(with_disk "$1")"; } >> "$WORK/targets/t/$1.yaml"
}
snapshots() {
    local at before
    ask files /uploads -X POST --data "before the mistake" >/dev/null
    check "snapshots: one by hand" snapshot files
    at=$(newest files)
    ask files /uploads -X POST --data "a mistake" >/dev/null

    # Into a new volume, larger than the old one.
    restored again 500Mi files "$at"; commit "From a snapshot"
    check "snapshots: the new volume has the content from before" until_ok 120 is again "before the mistake"
    check "snapshots: the old volume was not touched" is files "a mistake"
    check "snapshots: the new one is encrypted too" encrypted again
    check "snapshots: it is larger" until_ok 30 at_least again 430
    k get Volume/again -n /t --json > /root/again.json
    check "snapshots: settles" all_settled
    before=$(k plan $WORK/targets/t 2>&1)
    check "snapshots: the line may stay in the file" no grep -q "spec.from" <<< "$before"
    volume over 500Mi "  from: Volume/files@2020-01-01T00:00:00Z" > $WORK/targets/t/over.yaml
    k plan $WORK/targets/t > /root/plan.txt 2>&1
    check "snapshots: one that is not there is refused, and named" grep -q "has no snapshot of 2020" /root/plan.txt
    rm $WORK/targets/t/over.yaml

    # The key of the old volume does not open the new one: each has its own.
    check "snapshots: the envelope for the new one holds one key" until_ok 400 alone again files

    # A program that writes at full speed. The snapshots go, and never the data.
    volume busy 900Mi > $WORK/targets/t/busy.yaml
    { echo ---; service busy "$(image)" "" "$(with_disk busy)"; } >> $WORK/targets/t/busy.yaml
    commit "Writes a lot"; until_ok 120 ask busy /ready
    # Through the mount of the machine: in that of the copy, root is nobody.
    local n most=0 d; d=/run/kermanich-node/volumes/vol-$(id_of busy)
    ask busy /uploads -X POST --data "stays" >/dev/null
    write() { dd if=/dev/urandom of="$d/big" bs=1M count=600 conv=notrunc,fsync status=none; }
    write; for n in 1 2; do snapshot busy; write; done
    check "snapshots: (control) they need room: $(used) % in use" test "$(used)" -ge 60
    (while sleep 0.2; do used; done > /root/used) & local watcher=$!
    local failed=0
    for n in 1 2 3; do write || failed=1; k operate Volume/busy snapshot -n /t >/dev/null 2>&1; done
    sleep 15; kill $watcher; most=$(sort -n /root/used | tail -1)
    say "      the pool was at most $most % full, is at $(used) %, and busy has $(count busy) snapshots"
    check "snapshots: no write failed" test $failed = 0
    check "snapshots: the pool never ran full" test "$most" -lt 100
    check "snapshots: old ones went by themselves" test "$(used)" -lt 80
    check "snapshots: the content is right" is busy "stays"
    check "snapshots: the other volumes are right" is files "a mistake"
    check "snapshots: the kernel saw no error on a disk" no sh -c "dmesg | grep -iE 'I/O error|out of data space|EXT4-fs error|Remounting'"
    # Room that a program gives back goes back to the pool, through LUKS as well.
    rm "$d/big"; for n in $(lvs --noheadings -o lv_name disks | grep "snap-$(id_of busy)"); do lvremove -q --yes "disks/$n" >/dev/null; done
    fstrim "$d"; sleep 2
    check "snapshots: freed room goes back to the pool ($(used) %)" test "$(used)" -lt 25

    ask files /uploads -X POST --data "$(cat /root/marker)" >/dev/null # for the check after the power cut
    # By rule, taken by the node.
    sed -i 's/size: 400Mi/&\n  snapshots: {every: 5m, keep: 1h}/' $WORK/targets/t/files.yaml
    commit "By rule"
    RULED=$(count files); echo "$RULED" > /root/ruled
}
# A second key would make the envelope about 100 bytes longer. Times in it differ by a few.
size() { stat -c %s "/var/lib/kermanich-node/volume-keys/$(id_of "$1")"; }
alone() { local d; d=$(($(size "$1") - $(size "$2"))); [ ${d#-} -lt 40 ]; }
more() { [ "$(count files)" -gt "$(cat /root/ruled)" ]; }
snapshots_after() {
    check "snapshots: the new volume opens after a power cut" until_ok 180 is again "before the mistake"
    check "snapshots: the rule goes on" until_ok 400 more
    check "snapshots: settled" all_settled 240
}
