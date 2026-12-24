# shellcheck shell=bash
# Sourced by inside.sh: the keys of a node in a TPM. tpm-run.sh calls these, on both machines.
D=/var/lib/kermanich-node
. /opt/e2e/disk.sh
tpm_named() {
    [ -c /dev/tpmrm0 ] && [ ! -L /dev/tpmrm0 ] && return
    local d; d=$(ls /dev/tpmrm[1-9]* 2>/dev/null | head -1); [ -n "$d" ] && ln -sf "$d" /dev/tpmrm0
}
# tpm_up <state>: a TPM in software as /dev/tpmrm0. Another state is another TPM.
tpm_up() {
    local d=/var/lib/swtpm-$1
    pkill -x swtpm; sleep 1; modprobe tpm_vtpm_proxy; [ ! -L /dev/tpmrm0 ] || rm /dev/tpmrm0
    # A machine with a TPM of its own gives that up, or it would stay /dev/tpmrm0 and nothing would change.
    local own; for own in /sys/bus/acpi/drivers/tpm_*/MSFT*; do [ ! -e "$own" ] || echo "${own##*/}" > "${own%/*}/unbind"; done
    [ -d "$d" ] || { mkdir -p "$d"; swtpm_setup --tpm2 --tpmstate "$d" --create-ek-cert --overwrite >/dev/null 2>&1; }
    systemd-run -q --collect swtpm chardev --vtpm-proxy --tpm2 --tpmstate dir="$d" --flags startup-clear
    # The kernel may keep the first number for the TPM that has gone.
    until_ok 10 tpm_named
}
tpm_machine() {
    export DEBIAN_FRONTEND=noninteractive
    { apt-get -qq update; apt-get -qqy install git crun cryptsetup-bin nftables conntrack iproute2 lvm2 thin-provisioning-tools \
        e2fsprogs wireguard-tools tpm2-tools swtpm swtpm-tools; } >/dev/null 2>&1
    truncate -s 2G /var/lib/disk.img
    vgcreate -q disks "$(losetup --find --show --direct-io=on /var/lib/disk.img)" >/dev/null
    mkdir -p /etc/kermanich
    printf 'plainHttpRegistries: ["127.0.0.1:5555"]\nvolumeGroup: disks\naddress: %s\n' "$(ip -4 -o addr show | grep -o '10\.77\.0\.[0-9]*' | head -1)" > /etc/kermanich/node.yaml
    printf '[Service]\nExecStart=%s registry %s\nRestart=always\n[Install]\nWantedBy=multi-user.target\n' \
        $BIN/kerm-e2e $BIN/shop > /etc/systemd/system/registry.service
    systemctl enable --now registry 2>/dev/null
    install -m 755 $BIN/kermanich-node $BIN/kermanich-hold /usr/local/bin/
    install -m 644 /opt/e2e/dist/*.service /opt/e2e/dist/*.slice /etc/systemd/system/; systemctl daemon-reload
    check "$(hostname): a TPM is there" tpm_up "$1"
}
forms() { local k; for k in tls node tunnel; do [ ! -e $D/$k.key ] || echo plain; [ ! -e $D/$k.key.cred ] || echo sealed; done | sort | uniq -c | tr -s ' '; }
tpm_sealed() { [ "$(forms)" = " 3 sealed" ]; }
tpm_plain() { [ "$(forms)" = " 3 plain" ]; }
# The agent keeps running while the TPM changes under it, and only a new start asks it.
tpm_other() { tpm_up "$1"; systemctl restart kermanich-node; }
tpm_says() { systemctl is-active -q kermanich-node && journalctl -u kermanich-node -b --since -5min --no-pager | grep -q -- "$1"; }
tpm_put() { put "$1" "$2" && is "$1" "$2"; }
tpm_has() { is "$1" "$2"; }
tpm_needs_token() { local o; o=$(kermanich-node new-keys 2>&1) && return 1; grep -q "kermanich node replace-key m2" <<< "$o"; }
tpm_off() { echo 'tpm: off' >> /etc/kermanich/node.yaml; systemctl restart kermanich-node; }
tpm_on() { sed -i '/^tpm:/d' /etc/kermanich/node.yaml; systemctl restart kermanich-node; }
app() { { volume "$1" 200Mi; echo ---; service "$1" "$(image)" "" "$(with_disk "$1")"; } > "$WORK/targets/t/$1.yaml"; }
copies() { sed -i "s/copies: [01]/copies: $2/" "$WORK/targets/t/$1.yaml"; commit "$1: $2 copies"; }

tpm_alone() {
    rm -f /etc/systemd/system/disk.service; setup_repo
    app near; commit "A disk here"
    check "near: the program runs" until_ok 120 ask near /ready
    put near "written first"
    check "near: the disk is encrypted" encrypted near
    check "near: no key is a plain file" until_ok 90 eval '[ -e $D/tls.key.cred ] && [ -e $D/node.key.cred ] && [ ! -e $D/tls.key ] && [ ! -e $D/node.key ]'
    local p sums; p=$(pid near); sums=$(sha256sum $D/*.cred)
    tpm_other b
    check "near: with another TPM the agent stays up and says why" until_ok 60 tpm_says "does not open with the TPM of this machine"
    check "near: no key was replaced" test "$sums" = "$(sha256sum $D/*.cred)"
    check "near: the program runs on" test "$(pid near)" = "$p"
    check "near: the core on this machine still hears the node" until_ok 60 k status
    # Now the disk is closed, and only the keys can open it.
    copies near 0; check "near: closed" until_ok 90 no ls "/dev/mapper/kermanich-vol-$(id_of near)"
    copies near 1; sleep 20
    check "near: without its keys the program does not start" no pid near
    local raw; raw=$(sum "$(lv near)")
    check "near: and it says so" tpm_why near
    check "near: new keys" kermanich-node new-keys
    check "near: the disk opens again" until_ok 150 is near "written first"
    check "near: (control) the sum was of a disk" test -n "$raw"
    check "near: the new keys are sealed" until_ok 60 eval '[ -e $D/tls.key.cred ] && [ -e $D/node.key.cred ] && [ ! -e $D/node.key ]'
    check "near: the old ones are kept" eval 'ls $D/old-keys/*/node.key.cred >/dev/null'
    check "near: settles" all_settled 180
}
tpm_why() { why Service/near; why Volume/near; k why Volume/near -n /t 2>&1 | grep -qi "key\|TPM"; }
tpm_far() {
    k node close m1 --why "the next one shall run elsewhere" >/dev/null
    app far; commit "A disk there"
}
tpm_far_copies() { copies far "$1"; }
tpm_closed() { ! ls /dev/mapper | grep -q kermanich-vol; }
tpm_settles() { all_settled 240; }
# The first node answers through WireGuard. Its firewall refuses the ping, and that is an answer too.
tpm_tunnel() {
    local o; o=$(ip route get 100.64.0.1); grep -q kermw <<< "$o" || return 1
    o=$(ping -c 1 -W 2 100.64.0.1); grep -qi "from 100.64.0.1" <<< "$o"
}
