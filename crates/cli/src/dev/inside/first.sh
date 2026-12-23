#!/bin/bash
# The first start of the VM of `kermanich dev`. Can be repeated: every step looks first.
set -euo pipefail
D=/usr/local/lib/kermanich-dev S=/var/lib/kermanich-dev C=/var/cache/kermanich-dev
DISK=/dev/disk/by-id/virtio-cache NODE=/var/lib/kermanich-node/images
mkdir -p $S $C; rm -f $S/failed
exec >> $S/log 2>&1
trap 'echo "stopped in line $LINENO"; touch $S/failed' ERR
. /etc/kermanich-dev/settings
echo "Preparing the disks"
[ "$(blkid -s TYPE -o value $DISK || true)" = ext4 ] || mkfs.ext4 -q -L cache $DISK
grep -q " $C " /etc/fstab || echo "$DISK $C ext4 defaults,discard,nofail 0 2" >> /etc/fstab
mountpoint -q $C || mount $C
mkdir -p $C/node $C/built
# Images of programs outlive a reset, so that it works without the internet.
# They are mounted when the agent starts and not before: `setup` refuses a machine that has a folder of an agent and
# no installation, because its copies would be forgotten.
grep -q " $NODE " /etc/fstab || echo "$C/node $NODE none bind,noauto,x-systemd.requires-mounts-for=$C 0 0" >> /etc/fstab
MOUNT=$(systemd-escape -p --suffix=mount $NODE) UNIT=/etc/systemd/system/kermanich-node.service.d
mkdir -p $UNIT; printf '[Unit]\nWants=%s\nAfter=%s\n' "$MOUNT" "$MOUNT" > $UNIT/dev.conf
# A person may have trusted the certificates of this VM. So they stay the same after a reset.
cat >> $UNIT/dev.conf <<'END'
[Service]
ExecStartPre=+/bin/bash /usr/local/lib/kermanich-dev/authority.sh
END
cat > $D/authority.sh <<'END'
FROM=/var/cache/kermanich-dev/authority TO=/var/lib/kermanich-node
if [ -s $FROM/ca.key ] && [ -s $FROM/ca.pem ] && [ ! -e $TO/edge/ca.key ]; then
    install -d -m 700 $TO/edge && install -m 600 $FROM/ca.key $TO/edge/ && install -m 644 $FROM/ca.pem $TO/edge-ca.pem
fi
exit 0
END
systemctl daemon-reload
systemctl enable --now -q kermanich-images.service
echo "Unpacking the programs"
rm -rf $D/programs; mkdir -p $D/programs
tar -xf /dev/disk/by-id/virtio-parcel -C $D/programs --no-same-owner
# The laptop has checked the signature before it packed them.
$D/programs/kermanich setup --from $D/programs --installation "$INSTALLATION" --test --unsigned
mountpoint -q $NODE || { echo "the images are not mounted"; false; }
[ -e $S/approver ] || { kermanich approver add laptop /etc/kermanich-dev/approver.pub --software; touch $S/approver; }
rm -rf $D/programs
touch $S/done
echo "Done"
