#!/bin/bash
# Files on an NFS server: one machine with kermanich, and one that is only the server.
# Usage: nfs-run.sh <folder with the Linux programs, kerm-e2e and shop>. KEEP=1 leaves both VMs.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) OUT=$1 APP=${VM:-kerm-nfs-app} SRV=${VM:-kerm-nfs}-server
on() { local vm=$1; shift; limactl shell --workdir / "$vm" -- sudo "$@"; }
start() { ${KERM_VM_START:-limactl --tty=false start} "$@" >/dev/null; }
for v in "$APP" "$SRV"; do
    limactl delete -f "$v" 2>/dev/null || true
    limactl --tty=false clone kerm-base "$v" --memory $([ "$v" = "$APP" ] && echo 3 || echo 1) --cpus 3 --network=lima:user-v2 >/dev/null
done
start "$APP" "$SRV"
on "$SRV" bash -c 'export DEBIAN_FRONTEND=noninteractive; { apt-get -qq update; apt-get -qqy install nfs-kernel-server; } >/dev/null 2>&1
    mkdir -p /srv/photos /srv/apart; chown 2000:2000 /srv/photos; chmod 755 /srv/photos; chmod 777 /srv/apart
    echo "a file of the owner" > /srv/photos/before
    echo "/srv/photos *(rw,sync,no_subtree_check,all_squash,anonuid=2000,anongid=2000)" > /etc/exports
    echo "/srv/apart *(rw,sync,no_subtree_check)" >> /etc/exports; systemctl restart nfs-server; exportfs -v; sync'
# Lima's network between VMs, or else the first address that is not of the machine alone.
address=$(on "$SRV" bash -c "ip -4 -o addr show scope global | awk '{split(\$4, a, \"/\"); print a[1]}' | sort -t. -k1,1 | { mapfile -t all; printf '%s\n' \"\${all[@]}\" | grep -m1 '^192[.]168[.]104[.]' || echo \"\${all[0]}\"; }")
[ -n "$address" ] || { echo "the server has no address"; exit 1; }
on "$APP" bash -c "mkdir -p /opt/e2e/bin; cp $HERE/* /opt/e2e; echo $address > /opt/e2e/server; cp $OUT/* /opt/e2e/bin"
failed=0
part() { on "$APP" bash /opt/e2e/inside.sh "$1" || failed=$((failed + $?)); }
part nfs
[ "$(on "$SRV" stat -c %u /srv/photos/upload)" = 2000 ] && echo "PASS  nfs: the files belong to the user of the export" || { echo "FAIL  owner"; failed=$((failed + 1)); }
limactl stop -f "$SRV"
part nfs-down
start "$SRV"
part nfs-up
left=$(on "$SRV" bash -c 'cat /srv/photos/before /srv/photos/upload; ls -A /srv/photos | wc -l')
[ "$left" = "$(printf 'a file of the owner\nthrough the outage2')" ] && echo "PASS  nfs: every file is still there, and no other" \
    || { echo "FAIL  what is left: $left"; failed=$((failed + 1)); }
[ -n "${KEEP:-}" ] || limactl delete -f "$APP" "$SRV"
echo "failed steps: $failed"
exit "$failed"
