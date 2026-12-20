#!/bin/bash
# The same test without Docker: the image comes from a small registry inside the VM.
# Usage: run-lima.sh <folder with the Linux programs, kerm-e2e and shop> [minutes without the core]
# Build `shop` and `kerm-e2e` with ../build4/build.sh. A stopped VM `kerm-base` (Debian 13) is cloned.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) OUT=$1 VM=${VM:-kerm-cluster-9}
in_vm() { limactl shell --workdir / "$VM" -- sudo E2E_PAUSE=$((${PAUSE:-10} * 60)) "$@"; }
PAUSE=${2:-10}
limactl delete -f "$VM" 2>/dev/null || true
limactl --tty=false clone kerm-base "$VM" --memory 3 --cpus 4 >/dev/null
${KERM_VM_START:-limactl --tty=false start} "$VM" >/dev/null
in_vm mkdir -p /opt/e2e/bin
in_vm bash -c "cp -r $HERE/. /opt/e2e; cp $OUT/kermanich* $OUT/shop $OUT/kerm-e2e /opt/e2e/bin
printf '[Service]\nExecStart=/opt/e2e/bin/kerm-e2e registry /opt/e2e/bin/shop\nRestart=always\n[Install]\nWantedBy=multi-user.target\n' > /etc/systemd/system/test-registry.service
systemctl enable --now test-registry 2>/dev/null"
IMAGE=$(in_vm /opt/e2e/bin/kerm-e2e image /opt/e2e/bin/shop)
failed=0
in_vm bash /opt/e2e/inside.sh /opt/e2e/bin "$IMAGE" first || failed=$?
# The power is cut, not switched off.
limactl stop -f "$VM"
${KERM_VM_START:-limactl --tty=false start} "$VM" >/dev/null
in_vm bash /opt/e2e/inside.sh /opt/e2e/bin "$IMAGE" second || failed=$((failed + $?))
echo "failed steps: $failed"
exit "$failed"
