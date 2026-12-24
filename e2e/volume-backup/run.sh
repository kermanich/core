#!/bin/bash
# Backups of volumes with the real restic, a real S3 server and a real LVM, on a fresh Debian 13 in a VM.
#   run.sh <folder with the Linux programs, kerm-e2e and shop> <folder with the downloads>
# The downloads: debian-13-genericcloud-amd64-*.tar.xz, restic_0.20.0_linux_amd64.bz2,
# versitygw_v1.12.0_Linux_x86_64.tar.gz. This script downloads nothing. The VM gets packages of Debian.
# Needs qemu-system-x86, genisoimage, bzip2, /dev/kvm, 4 GiB of memory and about 15 GiB below WORK.
# STEPS="base bring" chooses the steps in inside.sh. `newdisk` comes last: the VM goes off and gets an empty disk.
# `early` comes after that, never first: another VM gets the whole installation back from its backups.
# KEEP=1 leaves the VM running and says how to get in.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) OUT=$(cd "${1:?folder with the programs}" && pwd) FROM=$(cd "${2:?folder with the downloads}" && pwd)
WORK=${WORK:-$HOME/kerm-volume-backup} PORT=${PORT:-17122} VM=
mkdir -p "$WORK" && WORK=$(cd "$WORK" && pwd)/vm; mkdir "$WORK" || { echo "$WORK exists: another run, or KEEP=1 left it"; exit 2; }
end() {
    [ -n "${KEEP:-}" ] && { echo "left: ssh -i $WORK/key -p $PORT root@127.0.0.1, process $VM, folder $WORK"; return; }
    [ -z "$VM" ] || { kill "$VM"; wait "$VM"; } 2>/dev/null; rm -rf "$WORK"
}
trap end EXIT; trap 'exit 130' INT TERM HUP
get() { local f; f=$(find "$FROM" -name "$1" -type f | sort | tail -1); [ -n "$f" ] || { echo "missing below $FROM: $1" >&2; exit 2; }; echo "$f"; }
debian=$(get 'debian-13-genericcloud-amd64-*.tar.xz') && restic=$(get restic_0.20.0_linux_amd64.bz2) &&
    gateway=$(get versitygw_v1.12.0_Linux_x86_64.tar.gz) || exit 2
ss -Hltn "sport = :$PORT" | grep -q . && { echo "port $PORT is in use, choose another with PORT="; exit 2; }

mkdir "$WORK/image" "$WORK/seed" "$WORK/files"
empty() {
    rm -f "$WORK/system.raw" "$WORK/data.raw"
    tar -C "$WORK/image" -xSf "$debian" && mv "$WORK/image/"*.raw "$WORK/system.raw" || exit 1
    truncate -s 20G "$WORK/system.raw"; truncate -s "${DISK:-40G}" "$WORK/data.raw"
}
empty
ssh-keygen -q -t ed25519 -N '' -C test -f "$WORK/key"
printf 'instance-id: volume-backup\nlocal-hostname: one\n' > "$WORK/seed/meta-data"
printf '#cloud-config\ndisable_root: false\nssh_pwauth: false\nusers:\n  - {name: root, ssh_authorized_keys: ["%s"]}\n' \
    "$(cat "$WORK/key.pub")" > "$WORK/seed/user-data"
genisoimage -quiet -output "$WORK/seed.iso" -volid cidata -joliet -rock "$WORK/seed/user-data" "$WORK/seed/meta-data" || exit 1
start() {
    ok=
    qemu-system-x86_64 -name kerm-volume-backup -machine q35,accel=kvm -cpu host -smp 4 -m 4096 -display none -device VGA \
        -serial "file:$WORK/console" -monitor none \
        -drive "file=$WORK/system.raw,format=raw,if=virtio,discard=unmap" -drive "file=$WORK/data.raw,format=raw,if=virtio,discard=unmap" \
        -drive "file=$WORK/seed.iso,format=raw,if=virtio,readonly=on" \
        -netdev "user,id=n,hostfwd=tcp:127.0.0.1:$PORT-:22" -device virtio-net-pci,netdev=n & VM=$!
    for _ in $(seq 60); do on true 2>/dev/null && ok=1 && break; kill -0 $VM 2>/dev/null || break; sleep 2; done
    [ -n "${ok:-}" ] || { echo "the VM does not answer:"; tail -20 "$WORK/console"; exit 1; }
}
on() { ssh -i "$WORK/key" -p "$PORT" -o BatchMode=yes -o ConnectTimeout=5 -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR root@127.0.0.1 "$@"; }
start

bzip2 -dc "$restic" > "$WORK/files/restic"; tar -xzf "$gateway" -C "$WORK/image"
find "$WORK/image" -name versitygw -type f -exec cp {} "$WORK/files/" \;
for p in kermanich kermanich-core kermanich-courier kermanich-node kermanich-hold kermanich-engine-postgres kermanich-ui kerm-e2e shop; do
    cp "$OUT/$p" "$WORK/files/" || exit 1
done
chmod 755 "$WORK/files/"*; cp "$HERE/inside.sh" "$WORK/files/"
programs() { tar -C "$WORK/files" -cf - . | on 'mkdir -p /opt/e2e && tar -C /opt/e2e -xf -' || exit 1; }
programs
STEPS=${STEPS:-base bring trouble upgrade newdisk early}
case " $STEPS " in *" early "*) early=1 ;; *) early= ;; esac
STEPS=${STEPS/ early/}; first=${STEPS/newdisk/lastwords}
[ -z "$early" ] || [ "$first" != "$STEPS" ] || { STEPS="$STEPS lastwords"; first=$STEPS; }
on "STEPS='$first' bash /opt/e2e/inside.sh"; r=$?
# What another machine gets later: the backups as they are now, and what a person has. The server keeps things in xattrs.
[ -z "$early" ] || [ $r != 0 ] || on "tar -C / --xattrs --xattrs-include='*' -cf - srv/s3 root" > "$WORK/kept.tar" || r=9
if [ "$first" != "$STEPS" ] && [ $r = 0 ]; then
    on poweroff 2>/dev/null; wait "$VM"
    rm "$WORK/data.raw"; truncate -s "${DISK:-40G}" "$WORK/data.raw"
    start; on "AGAIN=1 STEPS=newdisk bash /opt/e2e/inside.sh"; r=$?
fi
# The machine is gone. A new one gets the installation back, from the last moment before the first backup of the volume.
if [ -n "$early" ] && [ $r = 0 ]; then
    on poweroff 2>/dev/null; wait "$VM"
    empty; start; programs
    on "tar -C / --xattrs --xattrs-include='*' --exclude root/.ssh -xf -" < "$WORK/kept.tar" || exit 1
    on "NEW=1 STEPS=early bash /opt/e2e/inside.sh"; r=$?
fi
[ $r = 0 ] && echo "all right" || echo "failed steps: $r"
exit $r
