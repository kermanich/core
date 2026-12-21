#!/bin/bash
# Runs in the test VM as root. Arguments: folder with programs, image, on|off, minutes.
set -uo pipefail
BIN=$1 IMAGE=$2 MODE=$3 MINUTES=$4 HERE=$(cd "$(dirname "$0")" && pwd)
REPO=/srv/hogs.git WORK=/root/hogs FAILED=0
# The promise, in milliseconds: 99 of 100 answers, and the slowest.
MOST=2000 SLOWEST=5000
export PATH=$PATH:/usr/local/bin
say() { printf '%s  %s\n' "$(date +%T)" "$*"; }
check() { local what=$1; shift; if "$@"; then say "PASS  $what"; else say "FAIL  $what"; FAILED=$((FAILED + 1)); fi; }
until_ok() { local end=$((SECONDS + $1)); shift; until "$@" >/dev/null 2>&1; do [ $SECONDS -lt $end ] || return 1; sleep 1; done; }

mkdir -p /etc/kermanich
{ echo "plainHttpRegistries: [\"${IMAGE%%/*}\"]"
  [ "$MODE" = off ] && printf 'reserve: {cpu: 0, memory: 0}\nscratch: 0\n'; } > /etc/kermanich/node.yaml
if [ "$MODE" = off ]; then
    for u in kermanich.slice kermanich-core.service kermanich-node.service kermanich-courier.service openbao.service; do
        mkdir -p /etc/systemd/system/$u.d
        s=Service; [ "${u##*.}" = slice ] && s=Slice
        { printf '[%s]\nMemoryMin=0\nCPUWeight=100\nIOWeight=100\n' $s; [ $s = Service ] && echo OOMScoreAdjust=0; } > /etc/systemd/system/$u.d/off.conf
    done
fi
command -v git >/dev/null || { apt-get -qq update; apt-get -qqy install git; } >/dev/null 2>&1
git init -q --bare -b main $REPO
"$BIN/kermanich" setup --from "$BIN" --installation e2e --source "file://$REPO" >/root/setup.log 2>&1 || { tail -20 /root/setup.log; exit 1; }
check "the core answers" until_ok 60 kermanich status
git clone -q $REPO $WORK 2>/dev/null
git -C $WORK config user.email e2e@example.invalid; git -C $WORK config user.name e2e
git -C $WORK checkout -qb main 2>/dev/null
cp -r "$HERE/repo/." $WORK
sed -i "s|IMAGE|$IMAGE|; s|HOGS|40|" $WORK/targets/dev/*.yaml
git -C $WORK add -A; git -C $WORK commit -qm hogs; git -C $WORK push -q origin main; kermanich sync >/dev/null
check "programs run" until_ok 120 pgrep -f '^/shop hog'
sleep 30
restarts() { systemctl show -p NRestarts --value kermanich-core kermanich-courier openbao kermanich-node | paste -sd' '; }
before=$(restarts) ooms=$(dmesg | grep -c 'Out of memory')
# probe FILE COMMAND…: milliseconds of each call, 30000 for one that failed.
probe() {
    local f=$1 t; shift; : > "$f"
    while [ $SECONDS -lt $END ]; do
        t=$(date +%s%3N)
        if timeout 30 "$@" >/dev/null 2>"$f.err"; then echo $(($(date +%s%3N) - t)); else echo 30000; cp "$f.err" "$f.failed"; fi >> "$f"
        sleep 0.5
    done
}
END=$((SECONDS + MINUTES * 60))
probe /root/status.ms kermanich status & probe /root/secret.ms bash -c 'echo "v$RANDOM" | kermanich secret set Secret/probe -n /hogs --key k' &
wait
say "$(pgrep -fc '^/shop hog') hogs, $(free -m | awk '/Mem/{print $7}') MiB available, $(df -h --output=pcent / | tail -1) of the disk used, load $(cut -d' ' -f1 /proc/loadavg)"
for w in status secret; do
    sort -n /root/$w.ms > /root/s; n=$(wc -l < /root/s)
    at() { sed -n "$(((n * $1 + 99) / 100))p" /root/s; }
    say "$w: $n answers, half within $(at 50) ms, 99 of 100 within $(at 99) ms, slowest $(at 100) ms; last error: $(head -c 300 /root/$w.ms.failed 2>/dev/null)"
    check "$w: at least 20 answers" [ "$n" -ge 20 ]
    check "$w: 99 of 100 within $MOST ms" [ "$(at 99)" -le $MOST ]
    check "$w: none over $SLOWEST ms" [ "$(at 100)" -le $SLOWEST ]
done
check "no program of kermanich was started again ($before, $(restarts))" [ "$before" = "$(restarts)" ]
check "the kernel never ran out of memory as a whole" [ "$(dmesg | grep -c 'Out of memory')" = "$ooms" ]
check "the disk has room for the store" [ "$(df --output=pcent / | tail -1 | tr -dc 0-9)" -lt 90 ]
kermanich doctor; journalctl -u kermanich-node -u kermanich-core -p 0..6 --no-pager | tail -15
say "failed steps: $FAILED"; exit "$FAILED"
