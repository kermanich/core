#!/bin/bash
# Programs that eat all CPUs, all memory and the disk, beside the core on one machine. `kermanich status` and
# a change that OpenBao and the store both write have to answer in time. Usage:
#   run.sh <folder with the Linux programs, kerm-e2e and shop> on|off [minutes]
# `off` switches every protection off. The test must fail then, otherwise it proves nothing.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) OUT=$1 MODE=$2 VM=${VM:-kerm-protect-1}
in_vm() { limactl shell --workdir / "$VM" -- sudo "$@"; }
limactl delete -f "$VM" 2>/dev/null || true
limactl --tty=false clone kerm-base "$VM" --memory 3 --cpus 4 >/dev/null
${KERM_VM_START:-limactl --tty=false start} "$VM" >/dev/null
in_vm mkdir -p /opt/e2e/bin
in_vm bash -c "cp -r $HERE/. /opt/e2e; cp $OUT/kermanich* $OUT/shop $OUT/kerm-e2e /opt/e2e/bin
printf '[Service]\nExecStart=/opt/e2e/bin/kerm-e2e registry /opt/e2e/bin/shop\nRestart=always\n[Install]\nWantedBy=multi-user.target\n' > /etc/systemd/system/test-registry.service
systemctl enable --now test-registry 2>/dev/null"
IMAGE=$(in_vm /opt/e2e/bin/kerm-e2e image /opt/e2e/bin/shop)
in_vm bash /opt/e2e/inside.sh /opt/e2e/bin "$IMAGE" "$MODE" "${3:-5}"
