#!/bin/bash
# The keys of nodes in a TPM, and what happens when the TPM is gone: one machine with the core and one that
# joined, each with a TPM in software (swtpm) and an encrypted disk.
# Usage: tpm-run.sh <folder with the Linux programs, kerm-e2e and shop>. KEEP=1 leaves both VMs.
# Clones the stopped VM `kerm-base` (Debian 13). Needs no person.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) OUT=$1 NAME=${VM:-kerm-tpm} FAILED=0
on() { local i=$1; shift; limactl shell --workdir / "$NAME-$i" -- sudo "$@"; }
part() { on "$1" env ADDRESS=10.77.0.1 bash /opt/e2e/inside.sh "${@:2}"; }
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 2; done; }
no() { ! "$@"; }
nodes() { on 1 kermanich node list --json; }
one() { nodes | python3 -Ic 'import json,sys; print(next((n.get(sys.argv[2]) or "" for n in json.load(sys.stdin) if n["name"] == sys.argv[1]), ""))' "$1" "$2"; }
is() { [ "$(one "$1" "$2")" = "$3" ]; }
id_of_node() { on 1 kermanich node list --json | python3 -Ic 'import json,sys; print(next((n.get("node") or n.get("id") for n in json.load(sys.stdin) if n["name"] == sys.argv[1]), ""))' "$1"; }
# As a person would, after looking at the fingerprint on both.
accept() {
    local f end=$((SECONDS + 240))
    while [ $SECONDS -lt $end ]; do
        f=$(nodes | python3 -Ic 'import json,sys; print(next((n["fingerprint"] for n in json.load(sys.stdin) if n["name"] == "m2" and n["state"] == "joining"), ""))' 2>/dev/null)
        [ -n "$f" ] && on 1 kermanich node accept m2 "$f" && return 0
        sleep 2
    done; return 1
}
token() { python3 -Ic 'import json,sys; print(json.load(sys.stdin)["token"])'; }

for i in 1 2; do
    limactl delete -f "$NAME-$i" 2>/dev/null
    limactl --tty=false clone kerm-base "$NAME-$i" --memory 3 --cpus 3 --network lima:user-v2 >/dev/null || exit 1
done
${KERM_VM_START:-limactl --tty=false start} "$NAME-1" "$NAME-2" >/dev/null || exit 1
for i in 1 2; do
    on $i bash -c "hostnamectl set-hostname m$i; echo '127.0.1.1 m$i' >> /etc/hosts
d=/etc/systemd/network/10-netplan-eth0.network.d; mkdir -p \$d; printf '[Network]\nAddress=10.77.0.$i/24\n' > \$d/address.conf
networkctl reload; networkctl reconfigure eth0
mkdir -p /opt/e2e/bin; cp $HERE/* /opt/e2e; cp $OUT/kermanich* $OUT/kerm-e2e $OUT/shop /opt/e2e/bin; cp -r $HERE/../../../node/dist /opt/e2e" || exit 1
    part $i tpm-machine a || exit 1
done

part 1 tpm-alone || FAILED=$((FAILED + $?))

t=$(on 1 kermanich node add m2 --json | token)
accept & a=$!
check "far: the second machine joins" on 2 bash -c "timeout 300 kermanich-node join $t >/root/join.log 2>&1 || { tail -5 /root/join.log; false; }"
wait $a
on 2 systemctl enable --now kermanich-node kermanich-copies 2>/dev/null
check "far: it is ready" until_ok 120 is m2 state ready
part 1 tpm-far || FAILED=$((FAILED + $?))
check "far: the program runs on it" until_ok 120 part 2 tpm-put far "written before"
check "far: no key is a plain file" until_ok 90 part 2 tpm-sealed
check "far: the tunnel to the first machine works" until_ok 60 part 2 tpm-tunnel
before=$(id_of_node m2) old=$(one m2 fingerprint)

say "The TPM of the second machine is another one now"
part 2 tpm-other b
check "far: the agent stays up and says why" until_ok 60 part 2 tpm-says "does not open with the TPM of this machine"
check "far: the core misses it" until_ok 120 no is m2 state ready
check "far: its program runs on, with its data" part 2 tpm-has far "written before"
check "far: the core offers nothing by itself" test "$(id_of_node m2)" = "$before"
check "far: without a token there are no new keys" part 2 tpm-needs-token
t=$(on 1 kermanich node replace-key m2 --json | token)
accept & a=$!
check "far: new keys with a token" on 2 bash -c "timeout 300 kermanich-node new-keys $t >/root/new.log 2>&1 || { tail -5 /root/new.log; false; }"
wait $a
check "far: ready again" until_ok 120 is m2 state ready
check "far: the same node" test "$(id_of_node m2)" = "$before"
check "far: with another key" no is m2 fingerprint "$old"
check "far: the new keys are sealed by the new TPM" until_ok 60 part 2 tpm-sealed
check "far: the tunnel works with its new key" until_ok 60 part 2 tpm-tunnel
part 1 tpm-far-copies 0
check "far: its disk is closed" until_ok 120 part 2 tpm-closed
part 1 tpm-far-copies 1
check "far: the disk opens again, and all is there" until_ok 150 part 2 tpm-has far "written before"

say "A planned change: tpm: off, another TPM, tpm: auto"
part 2 tpm-off
check "far: the keys are plain files" until_ok 30 part 2 tpm-plain
part 2 tpm-other c
check "far: ready with another TPM" until_ok 120 is m2 state ready
part 2 tpm-on
check "far: sealed by that one" until_ok 90 part 2 tpm-sealed
check "far: ready in the end" until_ok 120 is m2 state ready
check "far: everything settles" part 1 tpm-settles
check "far: the data is right" part 2 tpm-has far "written before"
[ -n "${KEEP:-}" ] || limactl delete -f "$NAME-1" "$NAME-2" >/dev/null 2>&1
echo "failed steps: $FAILED"
exit "$FAILED"
