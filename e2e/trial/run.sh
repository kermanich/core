#!/bin/bash
# Environments for tests, on real disks: a shop with a database is captured, and many tests at once take, spoil, kill and
# give back copies of it. In between the power is cut. Then a second machine for production, where all of that is refused.
# Usage: run.sh <folder with the Linux programs, kerm-e2e and shop>. VM=<name>, TESTS=200, TAKERS=10, KEEP=1 leaves the VMs.
# PART=hand: only what people type by hand, on one VM: `env run --patch`, `take`, `reset`, `give` and `keep`.
# A stopped VM `kerm-base` (Debian 13) is cloned. Needs no person.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) OUT=$(cd "${1:?folder with the programs}" && pwd) VM=${VM:-kerm-trial}
start() { ${KERM_VM_START:-limactl --tty=false start} "$1" >/dev/null; }
in_vm() { local n=$1; shift; limactl shell --workdir / "$n" -- sudo TESTS="${TESTS:-200}" TAKERS="${TAKERS:-10}" bash "$@"; }
into() { limactl shell --workdir / "$1" -- sudo sh -c "mkdir -p $2 && tar -C $2 --no-same-owner -xf -"; }
prepare() { # name, GiB of memory
    limactl delete -f "$1" 2>/dev/null || true
    limactl --tty=false clone kerm-base "$1" --memory "$2" --cpus 4 >/dev/null
    start "$1"
    # The machine does not see the folders of this one.
    tar -C "$HERE" -cf - inside.sh trial.py -C ../build1 repo | into "$1" /opt/e2e
    (cd "$OUT" && tar -cf - kermanich* images.tar shop kerm-e2e) | into "$1" /opt/e2e/bin
}
failed=0
prepare "$VM" 8
if [ -n "${PART:-}" ]; then
    in_vm "$VM" /opt/e2e/inside.sh "$PART" || failed=$?
    [ -n "${KEEP:-}" ] || limactl delete -f "$VM"
    echo "failed steps: $failed"
    exit "$failed"
fi
in_vm "$VM" /opt/e2e/inside.sh first || failed=$?
if [ "$failed" = 0 ]; then
    # The power is cut in the middle of resets.
    in_vm "$VM" /opt/e2e/inside.sh busy || failed=$?
    limactl stop -f "$VM"
    start "$VM"
    in_vm "$VM" /opt/e2e/inside.sh second || failed=$((failed + $?))
fi
[ -n "${KEEP:-}" ] || limactl delete -f "$VM"
prepare "$VM-prod" 3
in_vm "$VM-prod" /opt/e2e/inside.sh production || failed=$((failed + $?))
[ -n "${KEEP:-}" ] || limactl delete -f "$VM-prod"
echo "failed steps: $failed"
exit "$failed"
