#!/bin/bash
# Private images, encrypted disks and snapshots on one fresh machine.
# Usage: run.sh <folder with the Linux programs, kerm-e2e and shop>. VM=<name>, KEEP=1 leaves the VM.
# A stopped VM `kerm-base` (Debian 13) is cloned. Needs no person.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) OUT=$1 VM=${VM:-kerm-disks}
in_vm() { limactl shell --workdir / "$VM" -- sudo "$@"; }
if [ -z "${AGAIN:-}" ]; then
    limactl delete -f "$VM" 2>/dev/null || true
    limactl --tty=false clone kerm-base "$VM" --memory 3 --cpus 4 >/dev/null
fi
${KERM_VM_START:-limactl --tty=false start} "$VM" >/dev/null
in_vm bash -c "mkdir -p /opt/e2e/bin; cp $HERE/* /opt/e2e; for p in kermanich kermanich-core kermanich-courier kermanich-node \
    kermanich-hold kermanich-engine-postgres kermanich-ui kerm-e2e shop; do cp $OUT/\$p /opt/e2e/bin/\$p.new; mv /opt/e2e/bin/\$p.new /opt/e2e/bin/\$p; done"
failed=0
in_vm bash /opt/e2e/inside.sh first || failed=$?
# The power is cut, not switched off.
limactl stop -f "$VM"
${KERM_VM_START:-limactl --tty=false start} "$VM" >/dev/null
in_vm bash /opt/e2e/inside.sh second || failed=$((failed + $?))
[ -n "${KEEP:-}" ] || limactl delete -f "$VM"
echo "failed steps: $failed"
exit "$failed"
