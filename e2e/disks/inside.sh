#!/bin/bash
# Runs in the test VM as root, before and after a power cut. The exit code is the number of failed steps.
set -uo pipefail
BIN=/opt/e2e/bin REPO=/srv/repo.git WORK=/root/repo FAILED=0
export PATH=$PATH:/usr/local/bin
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
k() { kermanich "$@"; }
until_ok() {
    local end=$((SECONDS + $1)); shift
    until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 1; done
}
commit() { git -C $WORK add -A && git -C $WORK commit -qm "$1" && git -C $WORK push -q origin main; k sync; }
settled() { k status --json | grep -q '"settled": *true'; }
all_settled() { until_ok "${1:-120}" settled; }
no() { ! "$@"; }
why() { k why "$1" -n /t 2>&1; }
says() { why "$1" | grep -q -- "$2"; }
field() { k get "$1" -n /t --json | python3 -c 'import json,sys
v = json.load(sys.stdin)
v = v[0] if isinstance(v, list) else v
for p in sys.argv[1].split("."): v = v.get(p) if isinstance(v, dict) else None
print(json.dumps(v))' "$2"; }
# The program of the only running copy of a service, and a request from inside of its network.
pid() { local c p; for p in $(pgrep -x shop); do grep -qz "NAME=$1" "/proc/$p/environ" && echo "$p" && return; done; return 1; }
ask() { local p; p=$(pid "$1") && nsenter -t "$p" -n curl -q -sS --fail --max-time 5 "http://127.0.0.1:8080$2" "${@:3}"; }
is() { [ "$(ask "$1" /uploads 2>/dev/null)" = "$2" ]; }
# service <name> <image> <more lines of the spec>
service() {
    cat <<Y
kind: Service
name: $1
spec:
  copies: 1
  oneVersionOnly: true
  pod:
${3:-}
    containers:
      main:
        image: $2
        args: [serve]
        env: {NAME: $1}
        ports: {http: 8080}
        resources: {cpu: 50m, memory: 32Mi}
        checks: {ready: {http: /ready, every: 1s}}
${4:-}
Y
}
random() { head -c 24 /dev/urandom | od -An -tx1 | tr -d ' \n'; }
# A search proves something only if it can find something, so a control goes first.
nowhere() {
    find_it() { grep -rqsF "$1" /var/lib/kermanich /var/lib/kermanich-node /var/lib/kermanich-courier /var/lib/openbao /var/log /etc/kermanich \
        $REPO $WORK || journalctl --no-pager | grep -F "$1" >/dev/null; }
    local c; c=control-$(random); logger "$c"; sleep 1
    find_it "$c" && ! find_it "$1"
}
. /opt/e2e/login.sh
for f in /opt/e2e/disk.sh /opt/e2e/snapshots.sh; do [ -e $f ] && . $f; done

setup() {
    truncate -s 3G /var/lib/disk.img
    cat > /etc/systemd/system/disk.service <<'U'
[Unit]
DefaultDependencies=no
After=systemd-remount-fs.service
Before=kermanich-node.service
[Service]
Type=oneshot
RemainAfterExit=yes
# Early in a start the kernel may not have its loop devices yet.
ExecStart=/bin/sh -c 'for i in $(seq 100); do losetup --associated /var/lib/disk.img | grep -q . && exit 0; losetup --find --direct-io=on /var/lib/disk.img; sleep 0.2; done; exit 1'
[Install]
WantedBy=multi-user.target
U
    systemctl enable --now disk 2>/dev/null
    { apt-get -qq update; apt-get -qqy install git lvm2; } >/dev/null 2>&1
    vgcreate -q disks "$(losetup --associated /var/lib/disk.img --noheadings --output NAME | tr -d ' ')" >/dev/null
    mkdir -p /etc/kermanich
    printf 'plainHttpRegistries: ["127.0.0.1:5555", "127.0.0.1:5556"]\nvolumeGroup: disks\n' > /etc/kermanich/node.yaml
    setup_repo
}
setup_repo() {
    git init -q --bare -b main $REPO
    "$BIN/kermanich" setup --from "$BIN" --installation e2e --source "file://$REPO" ${ADDRESS:+--address "$ADDRESS"} | tail -3
    check "setup" until_ok 60 k status
    git clone -q $REPO $WORK 2>/dev/null
    git -C $WORK config user.email e2e@example.invalid; git -C $WORK config user.name e2e
    git -C $WORK checkout -qb main 2>/dev/null; mkdir -p $WORK/targets/t
    printf 'target: %s\ninstallation: e2e\nnamespace: /t\n' "$(k id)" > $WORK/targets/t/target.yaml
}
case $1 in
    first) setup; login; for s in disk snapshots; do declare -F $s >/dev/null && $s; done; sync ;;
    second) for s in login disk snapshots; do declare -F ${s}_after >/dev/null && ${s}_after; done ;;
    # With a second machine that is an NFS server: nfs-run.sh.
    nfs) setup; login; . /opt/e2e/nfs.sh; nfs ;;
    nfs-*) . /opt/e2e/nfs.sh; "${1/-/_}" ;;
    # With TPMs in software, on two machines: tpm-run.sh. The last command says whether it worked.
    tpm-*) . /opt/e2e/tpm.sh; "${1//-/_}" "${@:2}" || FAILED=$((FAILED + 1)) ;;
esac
exit $FAILED
