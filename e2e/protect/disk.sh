#!/bin/bash
# An installation of an older version gets this one, and then a disk of its own for the store. On the Mac:
#   disk.sh <folder with the Linux programs, kerm-e2e and shop> <folder with the older programs>
# One VM, a clone of `kerm-base`, with a second disk of 5 GiB that is deleted at the end.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) OUT=$1 OLD=$2 VM=${VM:-kerm-protect-1} FAILED=0 DISK=$VM-store
vm() { limactl shell --workdir / "$VM" -- sudo bash -c "$*" 2> >(grep --line-buffered -v 'level=' >&2); }
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 2; done; }
refused() { local want=$1 t; shift; if t=$(vm "$*" 2>&1); then return 1; fi; echo "  ${t:0:200}"; [[ $t == *"$want"* ]]; }
limactl delete -f "$VM" 2>/dev/null; limactl disk delete "$DISK" 2>/dev/null
limactl --tty=false disk create "$DISK" --size 5GiB --format raw >/dev/null || exit 1
limactl --tty=false clone kerm-base "$VM" --memory 3 --cpus 4 --set ".additionalDisks=[{\"name\":\"$DISK\",\"format\":false}]" >/dev/null || exit 1
${KERM_VM_START:-limactl --tty=false start} "$VM" >/dev/null || exit 1
D=$(vm "lsblk -dbnro NAME,SIZE | awk '\$2==5368709120{print \"/dev/\"\$1}'"); say "second disk: $D"
[ -n "$D" ] || exit 1
vm "mkdir -p /opt/e2e/old /opt/e2e/new /etc/kermanich; cp $OLD/kermanich* /opt/e2e/old; cp $OUT/kermanich* /opt/e2e/new; cp $OUT/shop $OUT/kerm-e2e /opt/e2e
printf '[Service]\nExecStart=/opt/e2e/kerm-e2e registry /opt/e2e/shop\nRestart=always\n[Install]\nWantedBy=multi-user.target\n' > /etc/systemd/system/test-registry.service
systemctl enable --now test-registry 2>/dev/null
command -v git >/dev/null || { apt-get -qq update; apt-get -qqy install git; } >/dev/null 2>&1
git init -q --bare -b main /srv/r.git"
IMAGE=$(vm /opt/e2e/kerm-e2e image /opt/e2e/shop)
vm "echo 'plainHttpRegistries: [\"${IMAGE%%/*}\"]' > /etc/kermanich/node.yaml
git clone -q /srv/r.git /root/r 2>/dev/null; cd /root/r; git config user.email e2e@example.invalid; git config user.name e2e; git checkout -qb main 2>/dev/null
cp -r $HERE/repo/. .; sed -i 's|IMAGE|$IMAGE|; s|HOGS|1|' targets/dev/*.yaml; git add -A; git commit -qm one; git push -q origin main"
setup() { echo "/opt/e2e/$1/kermanich setup --from /opt/e2e/$1 --installation e2e --source file:///srv/r.git"; }
check "setup with the older programs" vm "$(setup old) >/root/old.log 2>&1 || { tail -5 /root/old.log; false; }"
vm "kermanich sync >/dev/null"
hog() { vm "pgrep -xf '/shop hog.*' | head -1"; }
check "a program runs" until_ok 120 vm "pgrep -f '^/shop hog'"
vm "echo before | kermanich secret set Secret/probe -n /hogs --key k"
# The program must live through all that follows, up to the restart of the machine. It eats memory beyond its
# limit, so its process starts again and again: what counts is its holder, which lives as long as the copy.
hold() { vm "cat /sys/fs/cgroup/kermanich/*/hold/cgroup.procs 2>/dev/null | sort | paste -sd' '"; }
PID=$(hog) HOLD=$(hold)
same() { [ -n "$HOLD" ] && [ "$(hold)" = "$HOLD" ]; }
check "setup with the new programs" vm "$(setup new) >/root/new.log 2>&1 || { tail -5 /root/new.log; false; }"
check "the core answers" until_ok 60 vm "kermanich status"
check "the program was not started again" same
in_slice() { vm "for u in kermanich-core kermanich-node kermanich-courier openbao; do systemctl show -p ControlGroup --value \$u | grep -q '^/kermanich.slice/' || { echo \$u; exit 1; }; done"; }
check "all of kermanich is in its slice" in_slice
check "memory is kept for it" vm "[ \$(cat /sys/fs/cgroup/kermanich.slice/memory.min) -gt 0 ] && [ \$(cat /sys/fs/cgroup/kermanich/memory.max) != max ]"
check "doctor says that the disk is shared" vm "kermanich doctor | grep -qi 'disk'"
vm "$(setup new) >/root/again.log 2>&1"; check "a second setup changes nothing" same
# Refusals, from a file system to a few bytes that nobody knows.
MORE="$(setup new) --store-disk $D"
vm "mkfs.ext4 -q $D";                              check "refuses a file system" refused "already holds" "$MORE"
vm "wipefs -qa $D";                                check "refuses what is left of one" refused "not empty" "$MORE"
vm "blkdiscard -f --zeroout $D; printf 'label: gpt\n,\n' | sfdisk -q $D"; check "refuses partitions" refused "Nothing was changed" "$MORE"
vm "blkdiscard -f --zeroout $D; pvcreate -qq $D";  check "refuses a volume group's disk" refused "Nothing was changed" "$MORE"
vm "pvremove -qq $D; blkdiscard -f --zeroout $D; echo hello | dd of=$D bs=1 seek=3000000 conv=notrunc status=none"; check "refuses unknown bytes" refused "not empty" "$MORE"
vm "blkdiscard -f --zeroout $D"
entries() { vm "kermanich history --json Secret/probe -n /hogs | tr '{' '\n' | wc -l"; }
before=$(entries); check "history has entries ($before)" [ "$before" -gt 2 ]
# Cut off at several places, as if somebody had lost the connection.
for ms in 300 900 1600 2500 4000; do
    vm "setsid $MORE >/root/disk.log 2>&1 & sleep $(python3 -c "print($ms/1000)"); pkill -9 -xf '/opt/e2e/new/kermanich setup.*'; ls /etc/kermanich/store-disk.ready 2>&1 | tail -1"
done
check "the move ends after five kills" vm "$MORE >/root/disk.log 2>&1 || { tail -5 /root/disk.log; false; }"
check "the core answers from the new disk" until_ok 90 vm "kermanich status"
moved() { vm "for p in /var/lib/kermanich /var/lib/openbao /var/log/openbao; do [ \$(findmnt -nro SOURCE -T \$p | cut -d[ -f1) = $D ] || { echo \$p; exit 1; }; done"; }
check "store, OpenBao and its audit files are there" moved
check "a secret can be written" vm "echo after | kermanich secret set Secret/probe -n /hogs --key k"
check "the program lived through it" same
check "no history was lost" [ "$(entries)" -ge "$before" ]
check "another setup without the option keeps it" vm "$(setup new) >/root/again.log 2>&1"; check "still there" moved
vm "systemctl reboot" 2>/dev/null; sleep 15
check "after a restart the core answers" until_ok 240 vm "kermanich status"
check "and the store is on its disk" moved
check "and the program runs" until_ok 120 vm "pgrep -f '^/shop hog'"
# A disk that is gone must not look like a new installation.
vm "systemctl stop kermanich-core kermanich-courier openbao kermanich-ui; umount /var/lib/kermanich /var/lib/openbao /var/log/openbao /var/lib/kermanich.disk; wipefs -qa $D; udevadm settle; systemctl start kermanich-core" 2>/dev/null
check "without the disk the core does not start empty" vm "! timeout 10 kermanich status >/dev/null 2>&1 && [ ! -e /var/lib/kermanich/store ]"
check "and setup does not format another one" refused "" "$MORE"
vm "kermanich doctor" | head -30
limactl delete -f "$VM" 2>/dev/null; limactl disk delete "$DISK" 2>/dev/null
say "failed steps: $FAILED"; exit "$FAILED"
