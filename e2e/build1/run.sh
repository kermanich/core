#!/bin/bash
# The end-to-end test of build 1, from an empty Debian 13 VM. Needs Lima, Docker and Rust.
set -euo pipefail
cd "$(dirname "$0")"
VM=${VM:-kerm-e2e} ROOT=$(cd ../../.. && pwd)
docker inspect kerm-e2e-registry >/dev/null 2>&1 || docker run -d --name kerm-e2e-registry -p 5555:5000 registry:2 >/dev/null
docker start kerm-e2e-registry >/dev/null
docker build -q -t localhost:5555/shop:1 shop >/dev/null
docker push -q localhost:5555/shop:1 >/dev/null
DIGEST=$(docker inspect --format '{{index .RepoDigests 0}}' localhost:5555/shop:1 | sed 's/.*@//')
IMAGE="host.lima.internal:5555/shop@$DIGEST"
in_vm() { limactl shell --workdir / "$VM" -- sudo E2E_PAUSE="${E2E_PAUSE:-600}" "$@"; }
limactl delete -f "$VM" 2>/dev/null || true
limactl create --name="$VM" --tty=false --vm-type=vz --cpus=6 --memory=8 --disk=60 --mount-type=virtiofs \
    --set ".mounts=[{\"location\":\"$ROOT\",\"writable\":false}]" template:debian-13
limactl start "$VM"
in_vm mkdir -p /opt/e2e
in_vm cp -r "$ROOT/core/e2e/build1/." /opt/e2e
# Programs are built in another VM and left in this folder: see build.sh.
in_vm cp -r "$ROOT/core/e2e/out" /opt/e2e/bin
failed=0
in_vm bash /opt/e2e/inside.sh /opt/e2e/bin "$IMAGE" first || failed=$?
# The power is cut, not switched off.
limactl stop -f "$VM"
limactl start "$VM"
in_vm bash /opt/e2e/inside.sh /opt/e2e/bin "$IMAGE" second || failed=$((failed + $?))
echo "failed steps: $failed"
exit "$failed"
