#!/bin/bash
# Alerts and sign-in on one real machine. Usage: run-lima.sh <folder with the Linux programs and `provider`>
# `provider` is the example of crates/github, built for Linux. A stopped VM `kerm-base` (Debian 13) is cloned.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) OUT=$1 VM=${VM:-kerm-people}
in_vm() { limactl shell --workdir / "$VM" -- sudo "$@"; }
limactl --tty=false clone kerm-base "$VM" --memory 3 --cpus 4 >/dev/null
${KERM_VM_START:-limactl --tty=false start} "$VM" >/dev/null
in_vm mkdir -p /opt/e2e/bin
in_vm bash -c "cp -r $HERE/. /opt/e2e; cp $OUT/kermanich* $OUT/provider /opt/e2e/bin"
in_vm bash /opt/e2e/inside.sh
