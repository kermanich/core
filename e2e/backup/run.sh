#!/bin/bash
# The whole loss: an installation with a shop is backed up, its machine and disk are deleted, and it rises
# again on an empty machine. Usage: run.sh <folder with the Linux programs, kerm-e2e and shop>
# A stopped VM `kerm-base` (Debian 13) is cloned twice.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) OUT=$1 OLD=kerm-backup-1 NEW=kerm-backup-2
KEEP=$(mktemp -d) FAILED=0
trap 'rm -rf "$KEEP"' EXIT
on() { local vm=$1; shift; limactl shell --workdir / "$vm" -- sudo "$@"; }
check() { local what=$1; shift; if "$@"; then echo "$(date +%T)  PASS  $what"; else echo "$(date +%T)  FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
machine() {
    limactl delete -f "$1" 2>/dev/null
    limactl --tty=false clone kerm-base "$1" --memory 3 --cpus 4 >/dev/null || exit 1
    ${KERM_VM_START:-limactl --tty=false start} "$1" >/dev/null || exit 1
    on "$1" bash -c "mkdir -p /opt/e2e/bin; cp -r $HERE/../build1/. /opt/e2e; cp $HERE/inside.sh /opt/e2e/backup.sh
        cp $OUT/kermanich* $OUT/shop $OUT/kerm-e2e /opt/e2e/bin
        printf '[Service]\nExecStart=/opt/e2e/bin/kerm-e2e registry /opt/e2e/bin/shop\nRestart=always\n[Install]\nWantedBy=multi-user.target\n' > /etc/systemd/system/test-registry.service
        systemctl enable --now test-registry 2>/dev/null"
}
inside() { on "$1" bash /opt/e2e/backup.sh "${@:2}"; }

machine $OLD
IMAGE=$(on $OLD /opt/e2e/bin/kerm-e2e image /opt/e2e/bin/shop)
inside $OLD before "$IMAGE"; FAILED=$((FAILED + $?))
# What lies outside of the machine in real life: the backups, the Git server, and the paper with the key.
on $OLD tar -C / -cf - srv/backups srv/shop.git root/recovery root/facts > "$KEEP/outside.tar"
check "the backup is outside" test -s "$KEEP/outside.tar"
limactl delete -f $OLD
machine $NEW
on $NEW tar -C / -xf - < "$KEEP/outside.tar"
inside $NEW after "$IMAGE"; FAILED=$((FAILED + $?))
echo "failed steps: $FAILED"
exit "$FAILED"
