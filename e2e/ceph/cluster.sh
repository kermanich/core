#!/bin/bash
# A small Ceph cluster for tests, by hand: one monitor, and an OSD in a file on each of three machines. In the
# machine: cluster.sh packages [client] | mon <address> | osd | pool <pool> <namespace>
# COPIES=1 for `mon`: one OSD is enough, and each piece lies there once.
# It has no manager and one monitor. Nobody should keep data in it.
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
uuid() { cat /proc/sys/kernel/random/uuid; }
case $1 in
packages)
    apt-get -qq update
    what="ceph-common"; [ "${2:-}" = client ] || what="ceph-common ceph-mon ceph-osd"
    apt-get -o DPkg::Lock::Timeout=300 -qqy install --no-install-recommends $what
    ;;
mon)
    me=$(hostname) id=$(uuid) t=$(mktemp -d)
    cat > /etc/ceph/ceph.conf <<C
[global]
fsid = $id
mon_host = $2
mon_initial_members = $me
public_network = ${2%.*}.0/24
osd_pool_default_size = ${COPIES:-3}
osd_pool_default_min_size = $((${COPIES:-3} > 1 ? 2 : 1))
mon_allow_pool_size_one = true
osd_memory_target = 939524096
bluestore_block_size = 8589934592
auth_allow_insecure_global_id_reclaim = false
C
    admin=/etc/ceph/ceph.client.admin.keyring
    ceph-authtool -C "$t/mon" --gen-key -n mon. --cap mon 'allow *' >/dev/null
    ceph-authtool -C $admin --gen-key -n client.admin --cap mon 'allow *' --cap osd 'allow *' >/dev/null
    ceph-authtool "$t/mon" --import-keyring $admin >/dev/null
    monmaptool --create --addv "$me" "[v2:$2:3300,v1:$2:6789]" --fsid "$id" "$t/map" >/dev/null
    chown -R ceph: "$t"; install -d -o ceph -g ceph "/var/lib/ceph/mon/ceph-$me"
    runuser -u ceph -- ceph-mon --mkfs -i "$me" --monmap "$t/map" --keyring "$t/mon"
    rm -r "$t"
    systemctl enable --now "ceph-mon@$me" 2>/dev/null
    timeout 60 ceph --connect-timeout 60 fsid >/dev/null
    ;;
osd)
    u=$(uuid) s=$(ceph-authtool --gen-print-key)
    n=$(printf '{"cephx_secret": "%s"}' "$s" | ceph osd new "$u" -i -)
    d=/var/lib/ceph/osd/ceph-$n; mkdir -p "$d"
    ceph-authtool -C "$d/keyring" --name "osd.$n" --add-key "$s" >/dev/null
    ceph-osd -i "$n" --mkfs --osd-uuid "$u" 2>/dev/null
    chown -R ceph: "$d"
    systemctl enable --now "ceph-osd@$n" 2>/dev/null
    ;;
pool)
    ceph osd pool create "$2" 32 >/dev/null
    ceph osd pool application enable "$2" rbd >/dev/null
    timeout 120 rbd pool init "$2"
    rbd namespace create "$2/$3"
    # What the README tells people to give, and nothing more.
    ceph auth get-or-create client.kermanich mon 'profile rbd' osd "profile rbd pool=$2 namespace=$3" >/dev/null
    ;;
*) echo "unknown: $1" >&2; exit 2 ;;
esac
