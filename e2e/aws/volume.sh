#!/bin/bash
# A disk of EBS that moves, on three virtual machines: the steps of real/volume.sh with a simulated account.
#   volume.sh <folder with the Linux programs, aws.types and kermanich-aws-sim>
# What AWS does with a disk is played by the kernel of m1 (nvmet): it offers a file as an NVMe disk with the model and
# the serial number of EBS, and m2 or m3 has it as long as the simulated account says that it is attached there.
# So the agent, LUKS, file system and program are real, and everything that AWS says is simulated.
# NAME is the beginning of the names of the VMs, clones of `kerm-base`. KEEP=1 leaves them.
set -uo pipefail
OUT=$(cd "${1:?folder with the programs}" && pwd) NAME=${NAME:-kerm-aws} FAILED=0 ALL="1 2 3" ACCOUNT=123456789012 REGION=eu-central-1 RUN=e2e
SCHEMAS=${SCHEMAS:-$(cd "$(dirname "$0")/../../.." && pwd)/aws/schemas/CloudformationSchema.zip} HERE=$(cd "$(dirname "$0")/real" && pwd) WORK=$(mktemp -d)
[ -f "$SCHEMAS" ] || { echo "no schemas at $SCHEMAS: run aws/schemas/fetch.sh" >&2; exit 2; }
vm() { echo "$NAME-$1"; }
# As in real/volume.sh, `on <command>` is the member. The others are `at_vm <number> <command>`.
at_vm() { local i=$1; shift; limactl shell --workdir / "$(vm "$i")" -- sudo bash -c "$*" 2> >(grep --line-buffered -v 'level=' >&2); }
on() { at_vm 1 "$@"; }
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@" >"$WORK/last" 2>&1; then say "PASS  $what"; else say "FAIL  $what"; tail -8 "$WORK/last" | sed 's/^/      /'; FAILED=$((FAILED + 1)); return 1; fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@"; do [ $SECONDS -lt $end ] || return 1; sleep 3; done; }
no() { ! "$@"; }
none() { local x; x=$("$@") || return 1; [ -z "$x" ] || { echo "$x"; return 1; }; }
json() { python3 -Ic "import json,sys; d=json.load(sys.stdin); print($1)"; }
target() { on "kermanich id > /root/$1.id; mkdir -p /root/targets/$1; printf 'target: %s\ninstallation: $RUN\nnamespace: /$1\naws: {account: \"$ACCOUNT\", region: $REGION, manage: true}\n' \$(cat /root/$1.id) > /root/targets/$1/target.yaml"; }
apply() { on "kermanich apply /root/targets/$1"; }
approve() { on 'for o in $(kermanich status | grep -o "kermanich approve op-[a-z0-9]*" | cut -d" " -f3 | sort -u); do kermanich approve $o --yes --key /root/approver; done'; }
ready() { on "kermanich get -n $1 --json" | json "'yes' if (l := (d if isinstance(d, list) else d['objects'])) and all(o.get('ready') for o in l) else 'no'" | grep -qx yes; }

# ---- the account, and the disks in it ----
sim() { on "curl -q -fsS --data-binary @- http://127.0.0.1:7700/_sim/$1"; }
ebs() { sim objects </dev/null | json '"\n".join(o["id"] for o in d if o["kind"] == "AWS::EC2::Volume")'; }
edit() { printf '{"region":"%s","kind":"AWS::EC2::Instance","id":"%s","patch":[{"op":"replace","path":"/State","value":{"Code":"%s","Name":"%s"}}]}' "$REGION" "$1" "$2" "$3" | sim edit | grep -q true; }
connect() {
    shift; on "cd /root && kermanich cloud connect aws --account $ACCOUNT --region $REGION --yes $*" || return 1
    on "python3 -Ic 'import json; print(json.dumps({\"region\":\"$REGION\",\"name\":\"kermanich-$RUN-access\",\"file\":json.load(open(\"/root/kermanich-$RUN-access.json\"))}))'" | sim stack | grep -qx '{}'
}
power() { # As a person at the console: the machine is really without power before AWS says that it is stopped.
    local i=2; [ "$2" = "$I2" ] || i=3
    case $1 in
    off) touch "$WORK/off$i"; limactl stop -f "$(vm $i)" && edit "$2" 80 stopped ;;
    on) edit "$2" 16 running && limactl --tty=false start "$(vm $i)" && rm "$WORK/off$i" ;;
    esac
}
offer() { # <disk> <GiB>: m1 has it as a file. A larger size reaches the machine that uses it.
    on "set -e; p=/sys/kernel/config/nvmet s=\$p/subsystems/nqn.2026-12.com.example:$1
if [ ! -e \$s ]; then
    truncate -s ${2}G /srv/ebs/$1; mkdir \$s; echo 1 > \$s/attr_allow_any_host
    printf 'Amazon Elastic Block Store' > \$s/attr_model; printf '${1/-/}' > \$s/attr_serial
    mkdir \$s/namespaces/1; printf /srv/ebs/$1 > \$s/namespaces/1/device_path; echo 1 > \$s/namespaces/1/enable
    ln -s \$s \$p/ports/1/subsystems/
fi
[ \$(stat -c %s /srv/ebs/$1) = \$(($2 << 30)) ] || { truncate -s ${2}G /srv/ebs/$1; echo 1 > \$s/namespaces/1/revalidate_size; }"
}
put() { at_vm "$1" "modprobe nvme-tcp; grep -qs ':$2\$' /sys/class/nvme/*/subsysnqn || echo transport=tcp,traddr=10.77.0.1,trsvcid=4420,nqn=nqn.2026-12.com.example:$2 > /dev/nvme-fabrics"; }
take() { # AWS takes the disk away. Whoever still has it open would lose what it writes.
    at_vm "$1" "for c in /sys/class/nvme/nvme*; do grep -qs ':$2\$' \$c/subsysnqn || continue
    for b in /sys/block/nvme*n*; do [ \"\$(cat \$b/device/serial 2>/dev/null | tr -d ' ')\" = ${2/-/} ] && [ -n \"\$(ls \$b/holders)\" ] && echo '$2 was still in use on m$1'; done
    echo 1 > \$c/delete_controller; done; true" >> "$WORK/torn"
}
# Does every two seconds what the account says. One disk is never on two machines: it is taken before it is put.
# `ssh` would read the rest of the list, so nothing in these loops gets their input.
aws_moves() {
    local have="" want line
    while [ -e "$WORK" ]; do
        sleep 2
        want=$(sim objects </dev/null | python3 -Ic '
import json, sys
all = json.load(sys.stdin); where = {sys.argv[1]: 2, sys.argv[2]: 3}
for o in all:
    if o["kind"] == "AWS::EC2::Volume": print("disk", o["id"], o["model"]["Size"])
for o in all:
    if o["kind"] == "AWS::EC2::VolumeAttachment" and o["model"]["InstanceId"] in where: print("on", where[o["model"]["InstanceId"]], o["model"]["VolumeId"])' "$I2" "$I3") || continue
        while read -r line; do case $line in "on "*) grep -qxF "$line" <<<"$want" || { read -r _ i d <<<"$line"; [ -e "$WORK/off$i" ] || take "$i" "$d" </dev/null; } ;; esac; done <<<"$have"
        while read -r line; do case $line in "disk "*) read -r _ d s <<<"$line"; offer "$d" "$s" </dev/null ;; "on "*) read -r _ i d <<<"$line"; [ -e "$WORK/off$i" ] || put "$i" "$d" </dev/null ;; esac; done <<<"$want"
        have=$want
    done
}

# ---- the machines ----
for i in $ALL; do
    limactl delete -f "$(vm $i)" >/dev/null 2>&1
    limactl --tty=false clone kerm-base "$(vm $i)" --memory 2 --cpus 2 --network lima:user-v2 >/dev/null || exit 1
done
${KERM_VM_START:-limactl --tty=false start} $(for i in $ALL; do vm $i; done) >/dev/null || exit 1
for i in $ALL; do
    at_vm $i "set -e
hostnamectl set-hostname m$i; echo '127.0.1.1 m$i' >> /etc/hosts
d=/etc/systemd/network/10-netplan-eth0.network.d; mkdir -p \$d; printf '[Network]\nAddress=10.77.0.$i/24\n' > \$d/address.conf
networkctl reload; networkctl reconfigure eth0
mkdir -p /etc/kermanich /root/from; echo 'address: 10.77.0.$i' > /etc/kermanich/node.yaml" || exit 1
    tar -C "$OUT" -c $(cd "$OUT" && ls -d kermanich* aws.types) | limactl shell --workdir / "$(vm $i)" -- sudo tar -x --no-same-owner -C /root/from || exit 1
done
limactl shell --workdir / "$(vm 1)" -- sudo bash -c "cat > /root/schemas.zip" < "$SCHEMAS" || exit 1
on "set -e
modprobe nvmet-tcp; mkdir -p /srv/ebs /sys/kernel/config/nvmet/ports/1; cd /sys/kernel/config/nvmet/ports/1
echo ipv4 > addr_adrfam; echo tcp > addr_trtype; echo 10.77.0.1 > addr_traddr; echo 4420 > addr_trsvcid
printf '[Service]\nEnvironment=KERMANICH_CFN_SCHEMAS=/root/schemas.zip\nExecStart=/root/from/kermanich-aws-sim --listen 127.0.0.1:7700 --roles --seed 7\n' > /etc/systemd/system/test-aws.service
for u in broker engine; do d=/etc/systemd/system/kermanich-\$u-aws.service.d; mkdir -p \$d; printf '[Service]\nEnvironment=KERMANICH_AWS_SIMULATION=http://127.0.0.1:7700\n' > \$d/test.conf; done
systemctl daemon-reload; systemctl start test-aws" || exit 1
check "setup of the member" on "/root/from/kermanich setup --from /root/from --unsigned --installation $RUN --address 10.77.0.1 --no-programs >/root/setup.log 2>&1 || { tail -5 /root/setup.log; false; }" || exit 1
on "ssh-keygen -q -t ed25519 -N '' -f /root/approver; kermanich approver add root /root/approver.pub --software" >/dev/null
accept() {
    local f; f=$(on 'kermanich node list --json' | json "next((n['fingerprint'] for n in d if n['name'] == '$1' and n['state'] == 'joining'), '')")
    [ -n "$f" ] && on "kermanich node accept $1 '$f'"
}
# With the mark that a NodeGroup gives its machines. The role that writes may touch no others.
make() { printf '{"region":"%s","kind":"AWS::EC2::Instance","model":{"ImageId":"ami-0123456789abcdef0","InstanceType":"t4g.small","Tags":[{"Key":"kermanich:installation","Value":"%s"}]}}' "$REGION" "$RUN" | sim make | json 'd["id"]'; }
until_ok 30 on "curl -q -fsS -o /dev/null http://127.0.0.1:7700/_sim/now" || exit 1
I2=$(make) I3=$(make)
for i in 2 3; do
    token=$(on "kermanich node add m$i --json" | json 'd["token"]')
    until_ok 300 accept m$i >/dev/null 2>&1 & a=$!
    from="/root/from/kermanich setup --from /root/from --unsigned"
    # m3 is made as an image and joins with what is in it, as a machine of a NodeGroup does: without a folder.
    if [ $i = 3 ]; then
        check "m3 is made ready to be an image" at_vm 3 "$from --image >/root/setup.log 2>&1 || { tail -5 /root/setup.log; false; }"
        check "nothing runs there, and it has no keys" at_vm 3 "! systemctl is-active kermanich-node kermanich-copies && ! systemctl is-enabled kermanich-node && [ ! -e /var/lib/kermanich-node ] && mv /root/from /root/not-here"
        from="kermanich setup"
    fi
    check "machine $i joins" at_vm $i "$from --join $token >/root/setup.log 2>&1 || { tail -5 /root/setup.log; false; }"; wait $a
    n=I$i; check "a person says which instance of EC2 it is" on "kermanich node label m$i ec2-instance=${!n} zone=${REGION}a"
done
installed() { at_vm $1 "cd / && find usr/local/lib/kermanich usr/local/bin etc/systemd/system etc/kermanich ! -name node.yaml ! -name '*.wants' -printf '%p %m %U %l\n' | sort; dpkg-query -W -f '\${Package}\n' | grep -v '^tpm2-tools\|^libtss2\|^tpm-udev'; sha256sum /usr/local/lib/kermanich/* 2>/dev/null"; }
the_same() { diff <(installed 2) <(installed 3); }
check "from an image it has the same files as any other" the_same
check "it does not make an image of a machine with a name" at_vm 3 "! kermanich setup --image 2>&1 | grep -q 'Ready to be'"
check "connect, reading only" connect connect
aws_moves > "$WORK/moves" 2>&1 & MOVES=$!
. "$HERE/volume.sh"
say "== volume"
volume_moves
check "no disk was taken from a machine that still used it" none cat "$WORK/torn"
kill $MOVES
[ $FAILED = 0 ] || { on 'kermanich status; kermanich get -n /volume; journalctl -u kermanich-core -n 30 --no-pager'; tail -20 "$WORK/moves"; for i in 2 3; do at_vm $i 'lsblk; journalctl -u kermanich-node -n 20 --no-pager'; done; }
say "failed steps: $FAILED"
[ -n "${KEEP:-}" ] || for i in $ALL; do limactl delete -f "$(vm $i)" >/dev/null 2>&1; done
rm -r "$WORK"
exit $FAILED
