# shellcheck shell=bash
# Sourced by inside.sh: encrypted volumes.
volume() { printf 'kind: Volume\nname: %s\nspec:\n  size: %s\n%s\n' "$1" "$2" "${3:-}"; }
with_disk() { printf '  uses: [{ref: Volume/%s, at: /data}]\n' "$1"; }
id_of() { field "Volume/$1" id | tr -d '"'; }
lv() { echo "disks/vol-$(id_of "$1")"; }
encrypted() { [ "$(blkid -p -o value -s TYPE "/dev/$(lv "$1")")" = crypto_LUKS ]; }
data() { echo "/proc/$(pid "$1")/root/data"; }
megabytes() { df -Pm "$(data "$1")" | awk 'END{print $2}'; }
at_least() { [ "$(megabytes "$1")" -ge "$2" ]; }
put() { ask "$1" /uploads -X POST --data "$2" >/dev/null; }
image() { $BIN/kerm-e2e image $BIN/shop; }
# Looks at the raw disk below LVM and LUKS. How often the marker is there, with "control-" before it or without.
found() {
    sync
    python3 - "$MARKER" <<'P'
import mmap, re, sys
with open("/var/lib/disk.img", "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as m:
    all = [m[max(0, x.start() - 8):x.start()] == b"control-" for x in re.finditer(sys.argv[1].encode(), m)]
print(sum(all), len(all) - sum(all))
P
}
sum() { lvchange -ay -K "$1" && dd if="/dev/$1" bs=1M iflag=direct status=none | sha256sum; }

disk() {
    volume files 200Mi > $WORK/targets/t/files.yaml
    service files "$(image)" "" "$(with_disk files)" >> $WORK/targets/t/files.yaml
    sed -i 's/^kind: Service/---\n&/' $WORK/targets/t/files.yaml
    commit "A disk"
    check "disk: the copy runs" until_ok 120 ask files /ready
    check "disk: LUKS is on the logical volume" encrypted files
    check "disk: the status says so" test "$(field Volume/files status.encrypted)" = true
    # What the program sees is what was asked for, less the notes of ext4.
    check "disk: as large as asked" at_least files 165
    MARKER=marker-$(random); echo "$MARKER" > /root/marker
    put files "$MARKER"
    lvcreate -q --yes -V 100m --thinpool disks/pool -n control >/dev/null
    echo "control-$MARKER" | dd of=/dev/disks/control conv=fsync status=none
    check "disk: the content is not on the raw disk, and a control beside it is found" test "$(found)" = "1 0"
    lvremove -q --yes disks/control >/dev/null

    # Grows while it is used, and while it is closed.
    sed -i 's/200Mi/300Mi/' $WORK/targets/t/files.yaml; commit "Larger"
    check "disk: grows while it is used" until_ok 90 at_least files 255
    check "disk: the content is still there" is files "$MARKER"
    sed -i 's/copies: 1/copies: 0/' $WORK/targets/t/files.yaml; commit "None"
    check "disk: closed when nobody uses it" until_ok 60 no ls "/dev/mapper/kermanich-vol-$(id_of files)"
    sed -i 's/300Mi/400Mi/' $WORK/targets/t/files.yaml; commit "Larger again"
    check "disk: settles" all_settled
    sed -i 's/copies: 0/copies: 1/' $WORK/targets/t/files.yaml; commit "One"
    check "disk: grew while it was closed" until_ok 90 at_least files 345
    check "disk: the content is there again" is files "$MARKER"

    # Without the key nothing happens to the disk. Only then does the core come back with it.
    local before after key; key=/var/lib/kermanich-node/volume-keys/$(id_of files)
    sed -i 's/copies: 1/copies: 0/' $WORK/targets/t/files.yaml; commit "None"
    until_ok 60 no pid files; all_settled
    systemctl stop kermanich-node kermanich-courier
    mv "$key" /root/key; before=$(sum "$(lv files)")
    systemctl start kermanich-node
    sed -i 's/copies: 0/copies: 1/' $WORK/targets/t/files.yaml; commit "One"
    check "disk: without its key it waits and says so" until_ok 90 says Volume/files "its key is not on this machine"
    check "disk: the program does not start" no pid files
    sleep 15; after=$(sum "$(lv files)")
    check "disk: not one byte of it changed" test "$before" = "$after"
    systemctl start kermanich-courier
    check "disk: the core delivers the key again" until_ok 120 is files "$MARKER"
    check "disk: the key is on the node, sealed" test -s "$key"
    check "disk: settles in the end" all_settled 180

    # Next: the power is cut, and the machine starts without a core.
    systemctl disable -q kermanich-core kermanich-courier openbao
}
disk_after() {
    check "disk: (control) no core and no secret store run" no systemctl is-active -q kermanich-core kermanich-courier openbao
    check "disk: opens after a power cut without the core" until_ok 180 is files "$(cat /root/marker)"
    systemctl enable -q openbao kermanich-courier kermanich-core
    systemctl start openbao kermanich-courier kermanich-core
    check "disk: the core is back" until_ok 180 k status
    check "disk: all is settled" all_settled 240
}
