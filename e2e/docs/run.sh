#!/bin/bash
# Carries the guides of `core/docs` out on virtual machines, as a reader would, and compares what is printed:
#   run.sh <folder with the Linux programs> [page of docs/]...
# The pages build on each other, so they run in the order below, all on the same machines. After a fault the next page
# gets machines of its own, in the state that it begins with, so one run shows all faults. The same when only some
# pages run: name them, or list them in `PAGES`. What went well is noted in `docs/runs.json`, and the page then says so.
# VMs are clones of `kerm-base`; `NAME` is the beginning of their names.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) NAME=${NAME:-kerm-docs}
vm() { echo "$NAME-$1"; }
on() { local m=$1; shift; limactl shell --workdir / "$(vm "$m")" -- sudo bash -c "$*" 2> >(grep --line-buffered -v 'level=' >&2); }
if [ "${1:-}" = copy ]; then # copy <machine> <file> <to machine>...
    from=$2 file=$3; shift 3
    for m in "$@"; do on "$from" "base64 -w0 '$file'" | on "$m" "umask 077; base64 -d > '$file'; [ -s '$file' ]" || exit 1; done
    exit
fi
fresh() { # an empty server with the programs in /root/kermanich, instead of what had this name
    local m=$1
    limactl delete -f "$(vm "$m")" >/dev/null 2>&1
    limactl --tty=false clone kerm-base "$(vm "$m")" --memory 2 --cpus 2 --network lima:user-v2 >/dev/null || return 1
    ${KERM_VM_START:-limactl --tty=false start} "$(vm "$m")" >/dev/null || return 1
    on "$m" "set -e
hostnamectl set-hostname $m; echo '127.0.1.1 $m' >> /etc/hosts
d=/etc/systemd/network/10-netplan-eth0.network.d; mkdir -p \$d; printf '[Network]\nAddress=10.77.0.${m#m}/24\n' > \$d/address.conf
networkctl reload; networkctl reconfigure eth0
mkdir -p /root/kermanich/units" || return 1
    tar -C "$OUT" -c $(cd "$OUT" && ls -d kermanich* images.tar 2>/dev/null) | limactl shell --workdir / "$(vm "$m")" -- sudo tar -C /root/kermanich -x || return 1
    tar -C "$HERE/../../../node/dist" -c . | limactl shell --workdir / "$(vm "$m")" -- sudo tar -C /root/kermanich/units -x
}
if [ "${1:-}" = fresh ]; then OUT=${OUT:?folder with the programs}; fresh "$2"; exit; fi
OUT=$(cd "${1:?folder with the programs}" && pwd); shift
export OUT NAME KERM_DOCS_FOLDER="$HERE/../../docs"
ALL="try/first-service.md develop/check.md develop/look-inside.md develop/web.md develop/database.md develop/settings.md develop/volumes.md develop/jobs.md develop/change.md develop/health.md develop/packages.md aws/from-empty.md try/lose-a-server.md operate/approvals.md operate/add-machine.md \
    alerts/volumes-full.md operate/dead-disk.md alerts/disk-full.md operate/dead-machine.md operate/backup.md \
    operate/lost-members.md operate/restore.md reference/known-faults.md"
[ $# -gt 0 ] || set -- ${PAGES:-$ALL}
MACHINES="m1 m2 m3 m4 m5"
names=(host=); for m in $MACHINES; do names+=("$m=$(vm $m)" "a${m#m}=10.77.0.${m#m}"); done
page() { # carries one page out
    (cd "$HERE/../.." && ${DOCS:-cargo run --quiet --locked -p kermanich-docs --example docs --} run "$1" \
        --via 'limactl shell --workdir / {} -- sudo bash -s' "${names[@]}" \
        "stop=limactl stop -f $NAME" "start=limactl start $NAME" "copy=NAME=$NAME bash $HERE/run.sh copy" \
        "fresh=bash $HERE/run.sh fresh")
}
new() { for m in "$@"; do fresh "$m" || { echo "no machine $m"; return 1; }; done; }
SETUP='/root/kermanich/kermanich setup --from /root/kermanich'
cluster() { # an installation of these machines, the first of them m1, without the words of a guide
    new "$@" || return 1
    on m1 "$SETUP --installation home --address 10.77.0.1" >/dev/null || return 1
    [ -n "${NOBODY:-}" ] || on m1 "ssh-keygen -q -t ed25519 -N '' -f /root/approver; kermanich approver add root /root/approver.pub --software" >/dev/null
    shift
    for m in "$@"; do
        local token code log=/tmp/$NAME-$m.log
        token=$(on m1 "kermanich member add $m --json" | sed -n 's/.*"token": *"\([^"]*\)".*/\1/p')
        on "$m" "$SETUP --join $token" >"$log" 2>&1 &
        code=
        for _ in $(seq 200); do
            code=$(sed -n 's/.*The code of this machine: \([0-9A-Z-]*\).*/\1/p' "$log" | tail -1)
            [ -z "$code" ] && kill -0 $! 2>/dev/null || break
            sleep 3
        done
        [ -n "$code" ] && on m1 "kermanich member accept $m $code" >/dev/null || { tail -20 "$log"; return 1; }
        wait $! || { tail -20 "$log"; return 1; }
    done
}
prepare() { # the state in which a page begins, on new machines
    echo "== new machines for $1"
    case $1 in
        try/first-service.md) new m1 ;;
        try/lose-a-server.md) new m1 m2 m3 && page try/first-service.md ;;
        operate/add-machine.md) cluster m1 && new m5 ;;
        operate/dead-disk.md) cluster m1 m2 m3 && page alerts/volumes-full.md ;;
        operate/dead-machine.md) cluster m1 m2 m3 && new m4 ;;
        operate/lost-members.md) cluster m1 m3 m4 ;;
        operate/restore.md) cluster m1 m2 m3 && page operate/backup.md ;;
        develop/*.md | aws/from-empty.md) cluster m1 ;;
        operate/approvals.md) NOBODY=1 cluster m1 ;; # the page itself makes the key of the first one
        *) cluster m1 m2 m3 ;;
    esac
}
look() { # what helps to find a fault. One machine may be switched off, and another may know nothing
    # The test host has a `limactl` of its own, which says `on` for running.
    [ "$(limactl list 2>/dev/null | grep -cE "^$(vm "$1") .*(Running|on)( |$)")" = 1 ] || return 0
    echo "-- $1"
    on "$1" 'for c in status "node list" "member list" "get" alert; do timeout 10 kermanich $c; done
lvs -a -o lv_name,lv_size,data_percent,pool_lv 2>/dev/null; df -h / | tail -1; cat /etc/kermanich/node.yaml
journalctl -u kermanich-core -u kermanich-node -n 30 --no-pager | cut -c1-240' 2>&1 | sed 's/^/   /'
}
result=() whole=0 left=" $(echo $ALL) "
[ "$1" = try/first-service.md ] && [ $# -gt 3 ] && { new $MACHINES || exit 1; whole=1; }
for p in "$@"; do
    # The machines of the page before are right only when every page of the order ran on them, and went well.
    [[ $left = " $p "* ]] || whole=0
    left=${left#*" $p"}
    case $p in reference/*) whole=0 ;; esac # it breaks a disk of its own
    if [ $whole = 0 ] && ! prepare "$p"; then result+=("not begun  $p"); continue; fi
    echo "== $p"
    if page "$p"; then result+=("good       $p"); else
        result+=("FAULT      $p") whole=0
        for m in $MACHINES; do look "$m"; done
    fi
done
printf '%s\n' "== all pages" "${result[@]}"
! printf '%s\n' "${result[@]}" | grep -qv ^good
