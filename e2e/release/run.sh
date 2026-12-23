#!/bin/bash
# The way of a release from the build to a server and off it again, on two virtual machines with Debian 13:
#   run.sh <work folder>
# It makes keys for the test and puts them with this tree into six repositories in the work folder, with a commit and a tag
# for this version and for one repair later. From there it goes the way of a real release: build.sh, assemble.sh,
# check-keys.py, signatures, a list. Then it installs, upgrades and uninstalls as a person would.
# Built files stay in the work folder, so a second run begins with the machines. BUILT=<folder>: take them from the work
# folder of an earlier run, with its keys. Then nothing is built, whatever has changed in the tree since.
# On amd64 it builds in the container of the releases. `ALONE=--here`: with the Rust of this machine, for its own
# processor, which has to be the one of core/release/toolchain. Needs git, rsync, python3, ssh-keygen and what core/release/build.sh needs. OTHERS: folder with the archives of
# OpenBao and GoBGP. Without it they are downloaded (core/release/others.sh).
# TYPES: the file of core/release/schemas.sh, with its full path. Without it the parts for AWS are not in the archives.
# ONLY_BUILD=1: build the releases and end before the machines. BUILT=<the same folder> goes on from there.
# TRY=1: a quick build, to see whether a repair helps: for amd64 alone, with what an earlier build has left. No proof for a release.
# KEEP=1: the machines stay. KEEP=bad: only those where something was BAD, and switched off, so that others can have the addresses.
# One BAD does not end the test. What the machine said then lies in <work folder>/failed.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd) NAME=${NAME:-kerm-release}; R=$HERE/../../release; ROOT=$(cd "$HERE/../../.." && pwd)
mkdir -p "$1"; W=$(cd "$1" && pwd)
vm() { echo "$NAME-$1"; }
on() { local m=$1; shift; limactl shell --workdir / "$(vm "$m")" -- sudo bash -c "$*" 2> >(grep --line-buffered -v 'level=' >&2); }

one=$(sed -n '/^macro_rules! name /,/^}/s/^ *"\(.*\)"$/\1/p' "$ROOT/sdk/crates/proto/src/version.rs"); two=${one%.*}.$((${one##*.} + 1))
if [ -n "${BUILT:-}" ]; then
    for f in keys/main keys/spare keys/thief keys/keys "www/v$one/release.txt.sig" "www/v$two/release.txt.sig"; do
        [ -s "$BUILT/$f" ] || { echo "$BUILT has no $f, so nothing was built there for $one and $two" >&2; exit 1; }
    done
    BUILT=$(cd "$BUILT" && pwd)
    if [ "$BUILT" != "$W" ]; then
        rm -rf "$W/keys" "$W/www"; mkdir "$W/www"; cp -Rp "$BUILT/keys" "$W/"; cp -Rp "$BUILT/www/v$one" "$BUILT/www/v$two" "$W/www/"
    fi
    echo "programs built before, at $(date -r "$W/www/v$one/release.txt" '+%Y-%m-%d %H:%M'): $(grep '^commit core ' "$W/www/v$one/release.txt")"
fi
mkdir -p "$W/keys"; cd "$W/keys"
for k in main spare thief; do [ -f $k ] || ssh-keygen -q -t ed25519 -N '' -C '' -f $k; done
for k in main spare; do echo "$k $(cut -d' ' -f1-2 $k.pub)"; done > keys; cd "$W"
sign() { rm -f "$1.sig"; ssh-keygen -q -Y sign -f "$W/keys/$2" -n "$3" "$1" 2>/dev/null; }
# In repositories of this test alone, and without the settings of whoever runs it.
git_() {
    local r=$1; shift
    GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 GIT_AUTHOR_DATE="$day 12:00 +0000" GIT_COMMITTER_DATE="$day 12:00 +0000" \
        git -C "$W/src/$r" -c user.name=test -c user.email=test@example.com "$@"
}
tag() { # version
    local r; for r in sdk core node postgres ui aws; do
        git_ $r add -A -f; git_ $r commit -q --allow-empty -m "$1, for a test"; git_ $r tag "v$1"
    done
}
if [ ! -s "$W/www/v$one/release.txt.sig" ] || [ ! -s "$W/www/v$two/release.txt.sig" ]; then
    [ -n "${OTHERS:-}" ] || { OTHERS=$W/others; [ -d "$OTHERS" ] || "$R/others.sh" "$OTHERS"; }
    [ -n "${TYPES:-}" ] || export WITHOUT_AWS=1
    rm -rf "$W/src" "$W/www"; mkdir "$W/www"; "$R/sources.sh" tree "$W/src"; day=$(cat "$W/src/day")
    for r in sdk core node postgres ui aws; do git_ $r init -q; done
    # A release takes its keys from this file. So the programs of the test know these, and those of the project never do.
    cat "$W/keys/keys" >> "$W/src/core/release/keys"; tag "$one"
    V=$two perl -0pi -e 's/(macro_rules! name .*?")[0-9.]+"/$1$ENV{V}"/s' "$W/src/sdk/crates/proto/src/version.rs"; tag "$two"
    for v in "$one" "$two"; do
        rm -rf "$W/built-$v"
        "$W/src/core/release/build.sh" ${ALONE:-} "$v" "$W/built-$v"
        "$W/src/core/release/assemble.sh" ${ALONE:-} "$v" "$W/built-$v" "$OTHERS" "$W/www/v$v"
        python3 -I "$W/src/core/release/check-keys.py" "$W/www/v$v"
        sign "$W/www/v$v/release.txt" main release@kermanich
    done
fi
[ -z "${ONLY_BUILD:-}" ] || { echo "built: $one and $two in $W"; exit 0; }
rm -rf "$W/lists"; mkdir "$W/lists"
list() { # name, key, options of index.py…
    local d=$W/lists/$1 k=$2; shift 2; mkdir "$d"; [ ! -f "$W/lists/first/index.txt" ] || cp "$W/lists/first/index.txt" "$d/"
    python3 -I "$R/index.py" "$d/index.txt" "$@"; sign "$d/index.txt" "$k" index@kermanich
}
list first main --add "$one"
list second main --add "$two"
list forged thief --add "$two"
"$R/installer.sh" "$W/keys/keys" > "$W/www/install.sh"

for m in m1 m2; do limactl delete -f "$(vm $m)" >/dev/null 2>&1 || true
    limactl --tty=false clone kerm-base "$(vm $m)" --memory 2 --cpus 2 --network lima:user-v2 >/dev/null; done
${KERM_VM_START:-limactl --tty=false start} "$(vm m1)" "$(vm m2)" >/dev/null
for m in m1 m2; do
    on $m "set -e; hostnamectl set-hostname $m; echo '127.0.1.1 $m' >> /etc/hosts
d=/etc/systemd/network/10-netplan-eth0.network.d; mkdir -p \$d; printf '[Network]\nAddress=10.77.0.${m#m}/24\n' > \$d/address.conf
networkctl reload; networkctl reconfigure eth0; mkdir -p /opt/release"
    tar -C "$W" -c www lists keys/keys -C "$HERE" inside.sh -C "$R/.." release | limactl shell --workdir / "$(vm $m)" -- sudo tar -C /opt/release -x
done
in_() { local m=$1; shift; on "$m" "/opt/release/inside.sh $* $one $two"; }
failed=0 broken=" "; rm -rf "$W/failed"
# One more fault, on this machine. What the machine says about itself is kept at once, because later steps change it.
bad() {
    failed=$((failed + 1)); [[ "$broken" == *" $1 "* ]] || broken="$broken$1 "
    mkdir -p "$W/failed"; echo "      see $W/failed/$failed-$1.txt"
    on "$1" 'for c in "tail -200 /root/release.log" "kermanich --version" "kermanich status --json" "kermanich member list --json" "kermanich node list --json" \
        "systemctl list-units --all --no-pager kermanich* openbao*" "journalctl --no-pager -o short-precise -n 1500" "tail -60 /var/log/kermanich-uninstall.log" "ls -la /var/lib /run /etc/kermanich"; do
        echo "== $c"; timeout 30 $c 2>&1; done' > "$W/failed/$failed-$1.txt" 2>&1 </dev/null || true
}
# One BAD does not end the test: what does not need it goes on. A step fails here only if it had to end early.
step() {
    local is=0; echo "== $*"; in_ "$@" || is=$?
    [ $is = 0 ] || bad "$1"
    [ $is != 9 ] || { echo "      \`$*\` ends here, because the rest of it needs this"; return 1; }
}
out() { echo "== left out: $*"; failed=$((failed + 1)); }
no() { echo "BAD   $2"; bad "$1"; return 1; }
installed() { on "$1" 'test -x /usr/local/lib/kermanich/kermanich'; }
# A second machine joins, is known from then on, and leaves.
pair() {
    local token code='' joins
    on m1 'kermanich setup --address 10.77.0.1' > /dev/null || { no m1 "an address for the first machine"; return 1; }
    token=$(on m1 'kermanich member add m2 --json' | python3 -Ic 'import json,sys; print(json.load(sys.stdin)["token"])') || { no m1 "a token for the second machine"; return 1; }
    on m2 "set -o pipefail; KERMANICH_MIRROR=http://127.0.0.1:8000 /opt/release/inside.sh join '$token' 2>&1 | tee /root/setup.log" & joins=$!
    for _ in $(seq 120); do code=$(on m2 "sed -n 's/.*The code of this machine: \([0-9A-Z-]*\).*/\1/p' /root/setup.log 2>/dev/null | tail -1") || true
        [ -z "$code" ] && kill -0 $joins 2>/dev/null || break; sleep 5; done
    [ -n "$code" ] || { kill $joins 2>/dev/null || true; no m2 "the second machine never said its code"; return 1; }
    on m1 "kermanich member accept m2 $code" || { kill $joins 2>/dev/null || true; no m1 "the first machine accepts the second one"; return 1; }
    wait $joins || { no m2 "the second machine joins"; return 1; }
    step m2 known || true
    step m1 known || true
    on m1 'kermanich node drain m2 --why "it goes away" && kermanich member retire m2 && kermanich node remove m2' || { no m1 "the first machine lets the second one go"; return 1; }
    step m2 leaves || true
}
step m2 installer || true
if step m1 install; then
    alone=1
    if step m1 upgrade; then step m1 refuses || true; pair || alone=
    else step m1 refuses || true; out "a second machine, because the upgrade ended early"; fi
    if installed m2; then out "m2 addressed, because m2 is not empty"; else step m2 addressed || true; fi
    if [ -z "$alone" ]; then out "m1 leaves, m1 everything, because m1 may still have m2"
    else
        step m1 leaves || true
        if installed m1; then step m1 everything || true; else out "m1 everything, because nothing is installed there"; fi
    fi
else
    out "everything that needs m1"; step m2 addressed || true
fi
echo; if [ $failed = 0 ]; then echo "all steps are good"; else echo "$failed faults, on:$broken"; fi
for m in m1 m2; do
    case ${KEEP:-} in
        "") ;;
        bad) if [[ "$broken" == *" $m "* ]]; then limactl stop "$(vm $m)" >/dev/null 2>&1 || true; echo "$(vm $m) stays, switched off"; continue; fi;;
        *) echo "$(vm $m) stays"; continue;;
    esac
    limactl delete -f "$(vm $m)" >/dev/null 2>&1 || true
done
[ $failed = 0 ]
